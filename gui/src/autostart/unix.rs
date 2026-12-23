use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;

use anyhow::{Context as _, bail};

pub fn apply(enabled: bool) -> anyhow::Result<()> {
    let path = plist_path()?;
    if enabled {
        let exe = std::env::current_exe().context("無法取得執行檔路徑")?;
        if super::is_translocated(&exe) {
            bail!("請將 Kurabak 移至「應用程式」資料夾後重新開啟");
        }
        let content = super::launch_agent_plist(&exe);
        // 內容相同就不寫：每次啟動都會呼叫，避免無謂改寫 launchd 監看的檔案。
        if fs::read(&path).is_ok_and(|old| old == content.as_bytes()) {
            return Ok(());
        }
        let dir = path.parent().expect("plist 路徑必有上層目錄");
        fs::create_dir_all(dir).with_context(|| format!("無法建立 {}", dir.display()))?;
        fs::write(&path, content).with_context(|| format!("無法寫入 {}", path.display()))
    } else {
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e).with_context(|| format!("無法刪除 {}", path.display())),
        }
    }
}

fn plist_path() -> anyhow::Result<PathBuf> {
    let home = std::env::var_os("HOME").context("找不到家目錄（未設定 HOME）")?;
    Ok(PathBuf::from(home)
        .join("Library/LaunchAgents")
        .join(format!("{}.plist", super::LAUNCH_AGENT_LABEL)))
}
