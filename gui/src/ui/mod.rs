pub mod actions;
pub mod error_panel;
pub mod home;
pub mod restore;

use std::path::Path;

/// 用系統檔案管理員打開資料夾或檔案。
pub fn open_path(path: &Path) -> std::io::Result<()> {
    let opener = if cfg!(windows) { "explorer" } else { "open" };
    let mut child = rustic_helper::process::command(opener).arg(path).spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}
