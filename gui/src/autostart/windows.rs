use std::io::ErrorKind;

use anyhow::Context as _;
use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, KEY_SET_VALUE};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE_NAME: &str = "kurabak";

pub fn apply(enabled: bool) -> anyhow::Result<()> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    if enabled {
        let exe = std::env::current_exe().context("無法取得執行檔路徑")?;
        let (key, _) = hkcu
            .create_subkey_with_flags(RUN_KEY, KEY_SET_VALUE)
            .with_context(|| format!("無法開啟登錄 HKCU\\{RUN_KEY}"))?;
        key.set_value(VALUE_NAME, &super::run_value(&exe))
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
