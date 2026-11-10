//! 登入時啟動：寫入 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`，不需要管理員權限。

use std::path::Path;

/// 只有 Windows 有登入時啟動的實作。
pub fn supported() -> bool {
    cfg!(windows)
}

/// 登錄值的內容。路徑加引號，含空白的路徑才不會被截斷；`--background` 讓自動啟動時不開視窗。
#[cfg_attr(not(windows), allow(dead_code))] // 只有 Windows 的 apply 使用；測試涵蓋所有平台
pub fn run_value(exe: &Path) -> String {
    format!("\"{}\" {}", exe.display(), crate::BACKGROUND_ARG)
}

#[cfg(windows)]
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
#[cfg(windows)]
const VALUE_NAME: &str = "rustic-helper";

/// 啟用：寫入目前 exe 的路徑；停用：刪除該值（本來就不存在也算成功）。其他平台不做事。
#[cfg(windows)]
pub fn apply(enabled: bool) -> anyhow::Result<()> {
    use anyhow::Context as _;
    use std::io::ErrorKind;
    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_SET_VALUE};

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    if enabled {
        let exe = std::env::current_exe().context("無法取得執行檔路徑")?;
        let (key, _) = hkcu
            .create_subkey_with_flags(RUN_KEY, KEY_SET_VALUE)
            .with_context(|| format!("無法開啟登錄 HKCU\\{RUN_KEY}"))?;
        key.set_value(VALUE_NAME, &run_value(&exe))
            .with_context(|| format!("無法寫入登錄值 {VALUE_NAME}"))
    } else {
        let key = match hkcu.open_subkey_with_flags(RUN_KEY, KEY_SET_VALUE) {
            Ok(k) => k,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            Err(e) => {
                return Err(e).with_context(|| format!("無法開啟登錄 HKCU\\{RUN_KEY}"));
            }
        };
        match key.delete_value(VALUE_NAME) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e).with_context(|| format!("無法刪除登錄值 {VALUE_NAME}")),
        }
    }
}

#[cfg(not(windows))]
pub fn apply(_enabled: bool) -> anyhow::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 失敗代表 exe 路徑含空白時登入啟動失敗，或自動啟動時跳出視窗。
    #[::core::prelude::v1::test]
    fn run_value_quotes_path_and_background_flag() {
        assert_eq!(
            run_value(Path::new(r"C:\Program Files\rh\rustic-helper-gui.exe")),
            r#""C:\Program Files\rh\rustic-helper-gui.exe" --background"#
        );
    }
}
