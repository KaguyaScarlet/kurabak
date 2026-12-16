use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::process::{Child, Command, Stdio};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};

pub(super) fn configure(cmd: &mut Command) {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

pub(super) fn kill_pid(pid: u32) {
    let mut cmd = super::command("taskkill");
    cmd.args(["/T", "/F", "/PID"])
        .arg(pid.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let _ = cmd.status();
}

/// 設了 KILL_ON_JOB_CLOSE 的 job；最後一個 handle 關閉時，job 裡的行程全部被結束。
pub(super) struct Job(HANDLE);

// job handle 是核心物件，可以從任何執行緒使用。
unsafe impl Send for Job {}
unsafe impl Sync for Job {}

impl Job {
    /// 建立 job 並放入子行程；之後子行程啟動的行程自動屬於同一個 job。
    ///
    /// 子行程在 spawn 之後、放入 job 之前就啟動的孫行程不在 job 裡。rustic 讀完設定
    /// 才啟動 rclone，這段空窗實際上碰不到。失敗回傳 None，呼叫端退回 taskkill。
    pub(super) fn assign(child: &Child) -> Option<Job> {
        unsafe {
            let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if handle.is_null() {
                return None;
            }
            let job = Job(handle);
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 || AssignProcessToJobObject(handle, child.as_raw_handle()) == 0 {
                return None;
            }
            Some(job)
        }
    }

    pub(super) fn terminate(&self) {
        unsafe {
            TerminateJobObject(self.0, 1);
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}
