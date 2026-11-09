//! 外部程式一律經過這裡啟動：GUI 可以隱藏它們的主控台，也可以在關閉時統一中止。

use std::ffi::OsStr;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Result, bail};

static HIDE_CONSOLES: AtomicBool = AtomicBool::new(false);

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

/// 子行程登記表。全域只有 [`GLOBAL`] 一份；獨立成型別是為了讓測試能用自己的實例，
/// 不必觸發全域那個不可復原的 [`kill_all`]（測試在同一個行程裡平行執行）。
pub struct Registry {
    running: Mutex<Vec<u32>>,
    closed: AtomicBool,
}

static GLOBAL: Registry = Registry::new();

/// 登記中的子行程；drop 時解除登記。
pub struct ChildGuard<'a> {
    registry: &'a Registry,
    pid: u32,
}

impl Drop for ChildGuard<'_> {
    fn drop(&mut self) {
        let mut running = self.registry.lock();
        if let Some(i) = running.iter().position(|&p| p == self.pid) {
            running.swap_remove(i);
        }
    }
}

impl Registry {
    pub const fn new() -> Self {
        Self {
            running: Mutex::new(Vec::new()),
            closed: AtomicBool::new(false),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<u32>> {
        self.running.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// [`Registry::kill_all`] 之後回傳 Err：不得再啟動新的子行程。
    pub fn ensure_open(&self) -> Result<()> {
        if self.closed.load(Ordering::SeqCst) {
            bail!("操作已中止：程式正在關閉");
        }
        Ok(())
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// 先放進登記表再讀 `closed`，與 `kill_all` 的「先設 `closed` 再讀登記表」相反：
    /// 兩邊交錯時至少有一邊會看到對方，子行程不會漏殺。不得調換這兩步的順序。
    pub fn register(&self, child: &Child) -> ChildGuard<'_> {
        let pid = child.id();
        self.lock().push(pid);
        if self.closed.load(Ordering::SeqCst) {
            kill_pid(pid);
        }
        ChildGuard {
            registry: self,
            pid,
        }
    }

    /// 結束所有登記中的子行程，之後 `ensure_open` 一律失敗、新登記的子行程立刻被結束。
    /// 不可復原。
    pub fn kill_all(&self) {
        self.closed.store(true, Ordering::SeqCst);
        let pids: Vec<u32> = self.lock().clone();
        for pid in pids {
            kill_pid(pid);
        }
    }
}

impl Default for Registry {
    fn default() -> Self {
        Self::new()
    }
}

/// [`kill_all`] 之後回傳 Err。啟動子行程前呼叫；子行程被中止後也用它把結果轉成錯誤。
pub fn ensure_open() -> Result<()> {
    GLOBAL.ensure_open()
}

/// [`kill_all`] 之後為 true。
pub fn is_closed() -> bool {
    GLOBAL.is_closed()
}

/// spawn 後立刻登記，wait 結束後解除；回傳的 guard drop 時解除。
/// [`kill_all`] 已呼叫過時，剛登記的子行程會立刻被結束。
pub fn register(child: &Child) -> ChildGuard<'static> {
    GLOBAL.register(child)
}

/// 結束所有登記中的子行程。Windows 用 `taskkill /T /F /PID`，連子孫（rustic 啟動的
/// rclone）一起結束；Unix 只對登記的行程送 SIGTERM。
///
/// 只在整個程式要結束時呼叫：之後本行程不能再啟動任何經 `Rustic` 的子行程，無法復原。
/// 只送出中止要求，不等子行程結束；呼叫端仍在各自的 `wait` 上收尾。
pub fn kill_all() {
    GLOBAL.kill_all();
}

fn kill_pid(pid: u32) {
    let mut cmd = kill_command(pid);
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let _ = cmd.status();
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

    fn long_running() -> Child {
        #[cfg(windows)]
        let child = command("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        #[cfg(not(windows))]
        let child = command("sleep").arg("30").spawn().unwrap();
        child
    }

    /// 等子行程結束，最多 5 秒；逾時先清掉子行程再 panic，不讓測試卡住。
    fn exits_within_5s(mut child: Child) -> std::process::ExitStatus {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                return status;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("子行程 5 秒內沒有結束");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// 失敗代表關閉 GUI 時備份子行程會留在背景跑。
    #[test]
    fn kill_all_terminates_registered_child() {
        let reg = Registry::new();
        let child = long_running();
        let _guard = reg.register(&child);
        reg.kill_all();
        assert!(!exits_within_5s(child).success());
    }

    /// 失敗代表 kill_all 之後工作執行緒還能啟動下一個 rustic（例如 verify 的下一個 dump），
    /// 或在 spawn 與 register 之間被 kill_all 的子行程沒被結束，程式結束後變成孤兒。
    #[test]
    fn after_kill_all_spawning_is_refused_and_late_registration_is_killed() {
        let reg = Registry::new();
        assert!(reg.ensure_open().is_ok());
        reg.kill_all();
        let err = reg.ensure_open().unwrap_err();
        assert!(format!("{err}").contains("操作已中止"));

        let child = long_running();
        let _guard = reg.register(&child);
        assert!(!exits_within_5s(child).success());
    }
}
