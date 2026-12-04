//! 單一實體：同一個資料目錄只允許一個 GUI（設計 §3.1）。第一個取得 `gui.lock` 的是
//! [`Primary`]，在本機的一個 port 等候「叫出視窗」的要求；之後啟動的是 [`Instance::Secondary`]，
//! 經 [`wake_primary`] 叫出 Primary 的視窗後結束。

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, BufRead as _, BufReader, Write as _};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::Path;
use std::time::Duration;

use crate::applog;

const LOCK_FILE: &str = "gui.lock";
const PORT_FILE: &str = "gui.port";
const WAKE_LINE: &str = "show";

/// 一個連線送來的內容讀不完時，不讓它佔住 listener 執行緒。
const READ_TIMEOUT: Duration = Duration::from_secs(2);

/// Primary 與 Secondary 幾乎同時啟動時，Secondary 可能讀到上一次留下的 port，
/// 或 Primary 還沒寫好 `gui.port`，所以連線失敗時重試一段時間。
const WAKE_ATTEMPTS: u32 = 20;
const WAKE_RETRY_EVERY: Duration = Duration::from_millis(100);

pub enum Instance {
    Primary(Primary),
    Secondary,
}

/// 持有 `gui.lock` 的鎖；drop 時（或行程結束時由作業系統）釋放。
pub struct Primary {
    _lock: File,
    wake: smol::channel::Receiver<()>,
}

impl Primary {
    /// 每收到一個 [`wake_primary`] 送出一個 `()`。
    pub fn wake_requests(&self) -> smol::channel::Receiver<()> {
        self.wake.clone()
    }
}

/// 對 `root/gui.lock` 取鎖。成功時開始在 `127.0.0.1` 等候叫出視窗的要求，並把 port 寫入
/// `root/gui.port`；鎖在別的行程手上時回傳 [`Instance::Secondary`]。
pub fn acquire(root: &Path) -> io::Result<Instance> {
    std::fs::create_dir_all(root)?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join(LOCK_FILE))?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Ok(Instance::Secondary),
        Err(TryLockError::Error(e)) => return Err(e),
    }
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let port = listener.local_addr()?.port();
    let tmp = root.join(format!("{PORT_FILE}.tmp"));
    std::fs::write(&tmp, port.to_string())?;
    std::fs::rename(&tmp, root.join(PORT_FILE))?;

    let (tx, rx) = smol::channel::unbounded();
    std::thread::Builder::new()
        .name("gui-wake".into())
        .spawn(move || listen(listener, tx))?;
    Ok(Instance::Primary(Primary {
        _lock: lock,
        wake: rx,
    }))
}

/// 更新後重啟用：舊版可能還沒結束、仍持有鎖，重試到取得 Primary 為止；
/// 用完次數仍取不到時回傳 [`Instance::Secondary`]，照一般流程處理。
pub fn acquire_waiting(root: &Path, attempts: u32, every: Duration) -> io::Result<Instance> {
    for attempt in 0..attempts {
        if attempt > 0 {
            std::thread::sleep(every);
        }
        if let Instance::Primary(p) = acquire(root)? {
            return Ok(Instance::Primary(p));
        }
    }
    Ok(Instance::Secondary)
}

fn listen(listener: TcpListener, tx: smol::channel::Sender<()>) {
    for conn in listener.incoming() {
        let stream = match conn {
            Ok(s) => s,
            Err(e) => {
                applog::line(&format!("單一實體：接受連線失敗：{e}"));
                continue;
            }
        };
        if let Err(e) = stream.set_read_timeout(Some(READ_TIMEOUT)) {
            applog::line(&format!("單一實體：無法設定連線逾時：{e}"));
            continue;
        }
        for line in BufReader::new(stream).lines() {
            match line {
                Ok(l) if l.trim() == WAKE_LINE => {
                    if tx.try_send(()).is_err() {
                        return;
                    }
                }
                Ok(l) => applog::line(&format!("單一實體：忽略不明的要求：{l}")),
                Err(e) => {
                    applog::line(&format!("單一實體：讀取要求失敗：{e}"));
                    break;
                }
            }
        }
    }
}

/// 讀 `root/gui.port`，請該 port 上的 Primary 叫出視窗。
pub fn wake_primary(root: &Path) -> io::Result<()> {
    let mut last = None;
    for attempt in 0..WAKE_ATTEMPTS {
        if attempt > 0 {
            std::thread::sleep(WAKE_RETRY_EVERY);
        }
        match try_wake(root) {
            Ok(()) => return Ok(()),
            Err(e) => last = Some(e),
        }
    }
    Err(last.expect("WAKE_ATTEMPTS > 0"))
}

fn try_wake(root: &Path) -> io::Result<()> {
    let text = std::fs::read_to_string(root.join(PORT_FILE))?;
    let port: u16 = text
        .trim()
        .parse()
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("{PORT_FILE}：{e}")))?;
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))?;
    stream.write_all(format!("{WAKE_LINE}\n").as_bytes())?;
    stream.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 失敗代表同時開兩個 GUI 都會排程（同一 job 備份兩次），或第二個叫不出第一個的視窗。
    #[::core::prelude::v1::test]
    fn second_acquire_is_secondary_and_can_wake_primary() {
        let dir = tempfile::tempdir().unwrap();
        let Instance::Primary(a) = acquire(dir.path()).unwrap() else {
            panic!("第一個應為 Primary");
        };
        assert!(matches!(acquire(dir.path()).unwrap(), Instance::Secondary));

        let rx = a.wake_requests();
        wake_primary(dir.path()).unwrap();
        let got = smol::block_on(async {
            smol::future::or(async { rx.recv().await.ok() }, async {
                smol::Timer::after(Duration::from_secs(2)).await;
                None
            })
            .await
        });
        assert_eq!(got, Some(()));

        drop(a);
        assert!(matches!(acquire(dir.path()).unwrap(), Instance::Primary(_)));
    }

    /// 失敗代表更新後重啟的新版在舊版結束前就放棄等鎖，叫出舊視窗後自行結束，結果沒有任何一版在跑。
    #[::core::prelude::v1::test]
    fn acquire_waiting_gets_lock_released_later() {
        let dir = tempfile::tempdir().unwrap();
        let Instance::Primary(old) = acquire(dir.path()).unwrap() else {
            panic!("第一個應為 Primary");
        };
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(old);
        });
        let got = acquire_waiting(dir.path(), 20, Duration::from_millis(50)).unwrap();
        assert!(matches!(got, Instance::Primary(_)));
        release.join().unwrap();
    }

    /// 失敗代表鎖一直沒有釋放時新版無限等待，而不是照一般流程當作 Secondary。
    #[::core::prelude::v1::test]
    fn acquire_waiting_gives_up_as_secondary() {
        let dir = tempfile::tempdir().unwrap();
        let _held = acquire(dir.path()).unwrap();
        let got = acquire_waiting(dir.path(), 3, Duration::from_millis(10)).unwrap();
        assert!(matches!(got, Instance::Secondary));
    }
}
