//! 測試共用：假的 rustic 執行檔與最小的 job 佈局。

use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use crate::paths::Layout;
use crate::rustic::RUSTIC_EXE_ENV;

/// `KURABAK_RUSTIC_EXE` 是行程共用的，測試平行執行時必須序列化。
static EXE_ENV_GUARD: Mutex<()> = Mutex::new(());

/// 持有期間 [`RUSTIC_EXE_ENV`] 指向一個假的 rustic；放掉時移除該環境變數。
/// 每個會執行 rustic 的測試都必須持有一個。
///
/// 腳本把 `stdout`、`stderr` 各行逐行印出後以 `exit_code` 結束，所以各行不得含
/// `cmd` 的特殊字元（`& | < > ^ %`）。
pub(crate) struct FakeRustic {
    _guard: MutexGuard<'static, ()>,
    _dir: tempfile::TempDir,
}

impl FakeRustic {
    pub(crate) fn new(stdout: &[&str], stderr: &[&str], exit_code: i32) -> Self {
        let guard = EXE_ENV_GUARD.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let exe = write_script(dir.path(), stdout, stderr, exit_code);
        std::env::set_var(RUSTIC_EXE_ENV, exe);
        Self {
            _guard: guard,
            _dir: dir,
        }
    }

    /// 指向不存在的執行檔，模擬未安裝 rustic。
    pub(crate) fn missing() -> Self {
        let guard = EXE_ENV_GUARD.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var(RUSTIC_EXE_ENV, dir.path().join("no-such-rustic"));
        Self {
            _guard: guard,
            _dir: dir,
        }
    }
}

impl Drop for FakeRustic {
    fn drop(&mut self) {
        std::env::remove_var(RUSTIC_EXE_ENV);
    }
}

#[cfg(windows)]
fn write_script(
    dir: &Path,
    stdout: &[&str],
    stderr: &[&str],
    exit_code: i32,
) -> std::path::PathBuf {
    let mut body = String::from("@echo off\r\n");
    for l in stdout {
        body.push_str(&format!("echo {l}\r\n"));
    }
    for l in stderr {
        // 重導向寫在前面：`echo x 1>&2` 會把 `1>&2` 前的空格一起印出
        body.push_str(&format!(">&2 echo {l}\r\n"));
    }
    body.push_str(&format!("exit /b {exit_code}\r\n"));
    let path = dir.join("rustic.cmd");
    std::fs::write(&path, body).unwrap();
    path
}

#[cfg(not(windows))]
fn write_script(
    dir: &Path,
    stdout: &[&str],
    stderr: &[&str],
    exit_code: i32,
) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let quote = |l: &str| format!("'{}'", l.replace('\'', r"'\''"));
    let mut body = String::from("#!/bin/sh\n");
    for l in stdout {
        body.push_str(&format!("echo {}\n", quote(l)));
    }
    for l in stderr {
        body.push_str(&format!("echo {} 1>&2\n", quote(l)));
    }
    body.push_str(&format!("exit {exit_code}\n"));
    let path = dir.join("rustic");
    std::fs::write(&path, body).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

/// 讓 `Rustic::check_profile` 通過的最小佈局：`<config>/<name>.toml` 是空的合法 TOML。
/// 回傳的 tempdir 要留著直到測試結束。
pub(crate) fn job_fixture(name: &str) -> (tempfile::TempDir, Layout) {
    let dir = tempfile::tempdir().unwrap();
    let layout = Layout::new(dir.path(), dir.path().join("cfg"));
    std::fs::create_dir_all(layout.rustic_config_dir()).unwrap();
    std::fs::write(layout.rustic_profile(name), "").unwrap();
    (dir, layout)
}
