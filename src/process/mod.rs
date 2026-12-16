//! 外部程式一律經過這裡啟動：GUI 可以隱藏它們的主控台，也可以在關閉時統一中止。

#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(unix, path = "unix.rs")]
mod imp;

use std::ffi::OsStr;
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::Result;

/// 所有呼叫外部程式的地方都改用它建立 Command。Windows 上的子行程帶 CREATE_NO_WINDOW，
/// GUI 執行 rustic、rclone 時不會跳出主控台視窗；Unix 上的子行程自成一個行程群組。
/// 只有經 [`Registry::register`] 登記的子行程，結束時才會連同它啟動的 rclone 一併結束
/// （行程群組或 job）；未登記的（如 `.output()`、檔案開啟器）不會。
pub fn command(program: impl AsRef<OsStr>) -> Command {
    let mut cmd = Command::new(program);
    imp::configure(&mut cmd);
    cmd.env("PATH", crate::tools::search_path());
    cmd
}

/// 子行程登記表。全域只有 [`GLOBAL`] 一份，結束程式時用；每個可中止的作業另有一份，
/// 包在 [`Cancel`] 裡。測試也用自己的實例，不必觸發全域那個不可復原的 [`kill_all`]
/// （測試在同一個行程裡平行執行）。
pub struct Registry {
    running: Mutex<Vec<Entry>>,
    closed: AtomicBool,
    /// 關閉後 [`Registry::ensure_open`] 的錯誤訊息。
    closed_message: &'static str,
}

#[derive(Clone)]
struct Entry {
    pid: u32,
    job: Option<Arc<imp::Job>>,
}

impl Entry {
    fn kill(&self) {
        match &self.job {
            Some(job) => job.terminate(),
            None => imp::kill_pid(self.pid),
        }
    }
}

static GLOBAL: Registry = Registry::new();

/// 中止造成的錯誤。用 [`is_aborted`] 辨認，任務據此記成「已中止」而不是失敗。
#[derive(Debug)]
pub struct Aborted(&'static str);

impl std::fmt::Display for Aborted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for Aborted {}

/// `e` 是否因中止（[`kill_all`] 或 [`Cancel::cancel`]）而發生。
pub fn is_aborted(e: &anyhow::Error) -> bool {
    e.chain().any(|c| c.is::<Aborted>())
}

/// 登記中的子行程；drop 時解除登記。
///
/// 子行程與它衍生的所有行程（rustic 啟動的 rclone）同屬一個 job（Windows）或行程群組
/// （Unix），guard drop 時整個 job 或行程群組被結束。呼叫端必須在 `wait` 之後、等 stdout/stderr 讀到 EOF 之前 drop：
/// rustic abort 時不會收掉 rclone，而 rclone 繼承了 rustic 的 stdout/stderr，
/// 不先結束它，pipe 永遠讀不到 EOF。
pub struct ChildGuard<'a> {
    registry: &'a Registry,
    op: Option<Arc<Registry>>,
    pid: u32,
    _job: Option<Arc<imp::Job>>,
}

impl Drop for ChildGuard<'_> {
    fn drop(&mut self) {
        self.registry.remove(self.pid);
        if let Some(op) = &self.op {
            op.remove(self.pid);
        }
    }
}

impl Registry {
    pub const fn new() -> Self {
        Self::with_message("操作已中止：程式正在關閉")
    }

    const fn with_message(closed_message: &'static str) -> Self {
        Self {
            running: Mutex::new(Vec::new()),
            closed: AtomicBool::new(false),
            closed_message,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Entry>> {
        self.running.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn remove(&self, pid: u32) {
        let mut running = self.lock();
        if let Some(i) = running.iter().position(|e| e.pid == pid) {
            running.swap_remove(i);
        }
    }

    /// [`Registry::kill_all`] 之後回傳 [`Aborted`]：不得再啟動新的子行程。
    pub fn ensure_open(&self) -> Result<()> {
        if self.is_closed() {
            return Err(Aborted(self.closed_message).into());
        }
        Ok(())
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    pub fn register(&self, child: &Child) -> ChildGuard<'_> {
        self.register_with(child, None)
    }

    /// 同時登記到 `self` 與 `op`，任一邊中止都會結束這個子行程。
    ///
    /// 先放進登記表再讀 `closed`，與 `kill_all` 的「先設 `closed` 再讀登記表」相反：
    /// 兩邊交錯時至少有一邊會看到對方，子行程不會漏殺。不得調換這兩步的順序。
    pub fn register_with(&self, child: &Child, op: Option<&Cancel>) -> ChildGuard<'_> {
        let entry = Entry {
            pid: child.id(),
            job: imp::Job::assign(child).map(Arc::new),
        };
        let op = op.map(|c| c.0.clone());
        self.lock().push(entry.clone());
        if let Some(op) = &op {
            op.lock().push(entry.clone());
        }
        if self.is_closed() || op.as_ref().is_some_and(|o| o.is_closed()) {
            entry.kill();
        }
        ChildGuard {
            registry: self,
            op,
            pid: entry.pid,
            _job: entry.job,
        }
    }

    /// 結束所有登記中的子行程，之後 `ensure_open` 一律失敗、新登記的子行程立刻被結束。
    /// 不可復原。
    pub fn kill_all(&self) {
        self.closed.store(true, Ordering::SeqCst);
        let entries: Vec<Entry> = self.lock().clone();
        for entry in entries {
            entry.kill();
        }
    }
}

impl Default for Registry {
    fn default() -> Self {
        Self::new()
    }
}

/// 單一作業的中止開關。複製出來的都是同一個開關；交給這個作業啟動的每一個 rustic
/// （[`crate::rustic::Rustic::with_cancel`]）。
#[derive(Clone)]
pub struct Cancel(Arc<Registry>);

impl Cancel {
    pub fn new() -> Self {
        Self(Arc::new(Registry::with_message("操作已中止")))
    }

    /// 結束這個作業目前的子行程，之後它不能再啟動新的子行程。不可復原。
    /// Windows 的 job 建立失敗時會等 `taskkill` 結束，不要在 UI 執行緒上呼叫。
    pub fn cancel(&self) {
        self.0.kill_all();
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.is_closed()
    }

    /// [`Cancel::cancel`] 之後回傳 [`Aborted`]。
    pub fn ensure_open(&self) -> Result<()> {
        self.0.ensure_open()
    }
}

impl Default for Cancel {
    fn default() -> Self {
        Self::new()
    }
}

/// [`kill_all`] 之後回傳 [`Aborted`]。啟動子行程前呼叫；子行程被中止後也用它把結果轉成錯誤。
pub fn ensure_open() -> Result<()> {
    GLOBAL.ensure_open()
}

/// [`kill_all`] 之後為 true。
pub fn is_closed() -> bool {
    GLOBAL.is_closed()
}

/// 等到實際時鐘到達 `deadline`。[`kill_all`] 或 `cancel` 中止後約 1 秒內回傳 [`Aborted`]。
///
/// 以 `Timestamp::now()` 比對，不得改為以單調時鐘計算剩餘時間：電腦睡眠期間單調時鐘
/// （macOS 的 `Instant`）可能不前進，醒來後會再等一段已經過去的時間。
pub fn wait_until(deadline: jiff::Timestamp, cancel: Option<&Cancel>) -> Result<()> {
    loop {
        GLOBAL.ensure_open()?;
        if let Some(c) = cancel {
            c.ensure_open()?;
        }
        let left = jiff::Timestamp::now().duration_until(deadline);
        if !left.is_positive() {
            return Ok(());
        }
        let step = left.min(jiff::SignedDuration::from_secs(1));
        std::thread::sleep(step.unsigned_abs());
    }
}

/// spawn 後立刻登記，wait 結束後解除；回傳的 guard drop 時解除。
/// [`kill_all`] 已呼叫過、或 `op` 已中止時，剛登記的子行程會立刻被結束。
pub fn register(child: &Child, op: Option<&Cancel>) -> ChildGuard<'static> {
    GLOBAL.register_with(child, op)
}

/// 結束所有登記中的子行程。Windows 結束整個 job、Unix 對整個行程群組送 SIGTERM，
/// 連子孫（rustic 啟動的 rclone）一起結束，父行程已經不在的也算；
/// Windows 的 job 建立失敗時退回 `taskkill /T /F /PID`。
///
/// 只在整個程式要結束時呼叫：之後本行程不能再啟動任何經 `Rustic` 的子行程，無法復原。
/// 只送出中止要求，不等子行程結束；呼叫端仍在各自的 `wait` 上收尾。
pub fn kill_all() {
    GLOBAL.kill_all();
}

#[cfg(test)]
mod tests {
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    use super::*;

    fn long_running() -> Child {
        #[cfg(windows)]
        let child = command("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        #[cfg(unix)]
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

    /// 失敗代表按「中止」後作業的 rustic 還在跑、中止的作業還能啟動下一個 rustic，
    /// 或中止單一作業連帶讓其他作業不能再啟動子行程。
    #[test]
    fn cancel_ends_only_its_own_children() {
        let reg = Registry::new();
        let cancel = Cancel::new();
        let child = long_running();
        let _guard = reg.register_with(&child, Some(&cancel));
        cancel.cancel();
        assert!(!exits_within_5s(child).success());
        assert!(is_aborted(&cancel.ensure_open().unwrap_err()));
        assert!(reg.ensure_open().is_ok());

        let late = long_running();
        let _late = reg.register_with(&late, Some(&cancel));
        assert!(!exits_within_5s(late).success());
    }

    /// 模擬 rustic abort 後留下 rclone：先等約 1 秒（讓 register 先把它放進 job），
    /// 再在背景啟動一個繼承 stdout 的行程，然後自己結束。
    #[cfg(windows)]
    fn spawn_with_orphan() -> Child {
        use std::os::windows::process::CommandExt;
        command("cmd")
            .raw_arg("/c ping -n 2 127.0.0.1 >nul & start /b ping -n 30 127.0.0.1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap()
    }

    /// 模擬 rustic abort 後留下 rclone：在背景啟動一個繼承 stdout 的行程，然後自己結束。
    /// 行程群組自 spawn 起就存在，不必等 register。
    #[cfg(unix)]
    fn spawn_with_orphan() -> Child {
        command("sh")
            .args(["-c", "sleep 30 &"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap()
    }

    /// stdout 在 5 秒內讀到 EOF 則回傳 true。
    fn stdout_closes_within_5s(child: &mut Child) -> bool {
        use std::io::Read;
        let mut stdout = child.stdout.take().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = stdout.read_to_end(&mut Vec::new());
            let _ = tx.send(());
        });
        rx.recv_timeout(Duration::from_secs(5)).is_ok()
    }

    /// 失敗代表 rustic abort 後留下的 rclone 佔著 pipe，任務會永遠停在「執行中」。
    #[test]
    fn dropping_guard_ends_orphaned_grandchild() {
        let reg = Registry::new();
        let mut child = spawn_with_orphan();
        let guard = reg.register(&child);
        assert!(child.wait().unwrap().success());
        drop(guard);
        assert!(stdout_closes_within_5s(&mut child));
    }

    /// 失敗代表 rustic 已經結束、讀取還沒收尾時關閉程式，留下的 rclone 不會被結束。
    #[test]
    fn kill_all_ends_orphaned_grandchild() {
        let reg = Registry::new();
        let mut child = spawn_with_orphan();
        let _guard = reg.register(&child);
        assert!(child.wait().unwrap().success());
        reg.kill_all();
        assert!(stdout_closes_within_5s(&mut child));
    }

    /// 失敗代表電腦睡眠跨過截止時刻後，醒來仍要再等一段時間才重試。
    #[test]
    fn wait_until_past_deadline_returns_immediately() {
        let start = Instant::now();
        let past = jiff::Timestamp::now() - jiff::SignedDuration::from_secs(60);
        assert!(wait_until(past, None).is_ok());
        assert!(start.elapsed() < Duration::from_millis(100));
    }

    /// 失敗代表等待重試期間按「中止」後，備份仍要等到截止時刻才結束，或結束時不是「已中止」。
    #[test]
    fn wait_until_returns_aborted_when_cancelled() {
        let cancel = Cancel::new();
        let c = cancel.clone();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            c.cancel();
        });
        let start = Instant::now();
        let far = jiff::Timestamp::now() + jiff::SignedDuration::from_secs(600);
        let err = wait_until(far, Some(&cancel)).unwrap_err();
        assert!(is_aborted(&err));
        assert!(start.elapsed() < Duration::from_secs(3));
        t.join().unwrap();
    }
}
