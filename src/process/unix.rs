//! Unix 分支以 macOS 為準。

use std::os::unix::process::CommandExt;
use std::process::{Child, Command};

/// 子行程自成一個行程群組（pgid 等於它的 pid），rustic 啟動的 rclone 留在同一個群組。
pub(super) fn configure(cmd: &mut Command) {
    cmd.process_group(0);
}

/// 對行程群組送 SIGTERM；群組已不存在（ESRCH）時什麼也不做。
fn kill_group(pgid: libc::pid_t) {
    unsafe {
        libc::killpg(pgid, libc::SIGTERM);
    }
}

/// `pid` 必須是經 [`configure`] 啟動的子行程，它的 pid 即行程群組 ID。
pub(super) fn kill_pid(pid: u32) {
    kill_group(pid as libc::pid_t);
}

/// 子行程所屬的行程群組；結束時整個群組收到 SIGTERM，與 Windows 的
/// KILL_ON_JOB_CLOSE 對應。
pub(super) struct Job(libc::pid_t);

impl Job {
    pub(super) fn assign(child: &Child) -> Option<Job> {
        Some(Job(child.id() as libc::pid_t))
    }

    pub(super) fn terminate(&self) {
        kill_group(self.0);
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        kill_group(self.0);
    }
}
