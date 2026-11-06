//! 外部程式一律經過這裡啟動：GUI 可以隱藏它們的主控台，也可以在關閉時統一中止。

use std::collections::HashSet;
use std::ffi::OsStr;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

static HIDE_CONSOLES: AtomicBool = AtomicBool::new(false);
static RUNNING: Mutex<Option<HashSet<u32>>> = Mutex::new(None);

/// GUI 啟動時呼叫一次。之後 Windows 上的子行程帶 CREATE_NO_WINDOW（0x08000000）。
///
/// 只能是 opt-in，不得改成預設開啟：子行程不掛主控台時，CLI 按 Ctrl+C 不會傳到 rustic
/// （Rust std `CommandExt::creation_flags` 文件、Win32 Process Creation Flags）。
pub fn hide_child_consoles() {
    HIDE_CONSOLES.store(true, Ordering::SeqCst);
}

/// 所有呼叫外部程式的地方都改用它建立 Command。
pub fn command(program: impl AsRef<OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        if HIDE_CONSOLES.load(Ordering::SeqCst) {
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
    }
    cmd
}

/// 登記中的子行程；drop 時解除登記。
pub struct ChildGuard {
    pid: u32,
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(set) = lock().as_mut() {
            set.remove(&self.pid);
        }
    }
}

fn lock() -> std::sync::MutexGuard<'static, Option<HashSet<u32>>> {
    RUNNING.lock().unwrap_or_else(|e| e.into_inner())
}

/// spawn 後立刻登記，wait 結束後解除；回傳的 guard drop 時解除。
pub fn register(child: &Child) -> ChildGuard {
    let pid = child.id();
    lock().get_or_insert_with(HashSet::new).insert(pid);
    ChildGuard { pid }
}

/// 結束所有登記中的子行程。Windows 用 `taskkill /T /F /PID`，連子孫（rustic 啟動的
/// rclone）一起結束；Unix 只對登記的行程送 SIGTERM。
///
/// 只送出中止要求，不等子行程結束；呼叫端仍在各自的 `wait` 上收尾。
pub fn kill_all() {
    let pids: Vec<u32> = lock().as_ref().map(|s| s.iter().copied().collect()).unwrap_or_default();
    for pid in pids {
        let mut cmd = kill_command(pid);
        cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        let _ = cmd.status();
    }
}

#[cfg(windows)]
fn kill_command(pid: u32) -> Command {
    let mut cmd = command("taskkill");
    cmd.args(["/T", "/F", "/PID"]).arg(pid.to_string());
    cmd
}

#[cfg(not(windows))]
fn kill_command(pid: u32) -> Command {
    let mut cmd = command("kill");
    cmd.arg("-TERM").arg(pid.to_string());
    cmd
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    /// 失敗代表關閉 GUI 時備份子行程會留在背景跑。
    #[test]
    fn kill_all_terminates_registered_child() {
        #[cfg(windows)]
        let mut child = command("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        #[cfg(not(windows))]
        let mut child = command("sleep").arg("30").spawn().unwrap();
        let _guard = register(&child);

        kill_all();

        let deadline = Instant::now() + Duration::from_secs(5);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break Some(status);
            }
            if Instant::now() >= deadline {
                break None;
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        let Some(status) = status else {
            let _ = child.kill();
            let _ = child.wait();
            panic!("kill_all 之後子行程 5 秒內沒有結束");
        };
        assert!(!status.success());
    }
}
