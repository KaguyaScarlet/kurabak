//! macOS 的「完整磁碟取用權限」狀態。

use std::fs::File;
use std::path::PathBuf;

pub const SETTINGS_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles";

/// 讀取受 TCC 保護的資料庫來判斷本程式（或啟動它的終端機）是否已有完整磁碟取用權限。
/// 無法判斷（找不到家目錄、檔案不存在等）時回傳 `None`。
pub fn granted() -> Option<bool> {
    let path = PathBuf::from(std::env::var_os("HOME")?)
        .join("Library/Application Support/com.apple.TCC/TCC.db");
    match File::open(path) {
        Ok(_) => Some(true),
        // EPERM：被隱私權限擋下
        Err(e) if e.raw_os_error() == Some(1) => Some(false),
        Err(_) => None,
    }
}
