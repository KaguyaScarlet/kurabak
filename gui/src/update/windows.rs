use std::path::{Path, PathBuf};

use anyhow::{Context as _, anyhow};

use crate::applog;

/// 執行中的 exe 與它旁邊的下載檔。
pub struct Install {
    exe: PathBuf,
    download: PathBuf,
}

impl Install {
    pub fn prepare() -> anyhow::Result<Self> {
        let exe = std::env::current_exe().context("無法取得執行檔路徑")?;
        let download = exe.with_file_name(format!("{}.download", super::ASSET));
        Ok(Self { exe, download })
    }

    pub fn download_path(&self) -> &Path {
        &self.download
    }

    /// exe 沒有可讀取的版本資訊，不比對版本號。
    pub fn check(&self, _version: &semver::Version) -> anyhow::Result<()> {
        Ok(())
    }

    pub fn replace(&self) -> anyhow::Result<()> {
        let replaced = self_replace::self_replace(&self.download);
        if let Err(e) = ensure_exe(&self.exe, &self.download) {
            applog::line(&format!("更新：替換後整理執行檔失敗：{e}"));
        }
        replaced.map_err(|e| anyhow!("無法替換執行檔：{e}"))
    }

    pub fn restart(&self) -> anyhow::Result<()> {
        std::process::Command::new(&self.exe)
            .arg(crate::UPDATED_ARG)
            .spawn()?;
        Ok(())
    }

    pub fn discard(&self) {
        std::fs::remove_file(&self.download).ok();
    }
}

/// 替換結束後（不論成敗）確保 `exe` 存在：self-replace 先把 exe 改名再複製新檔，中途失敗時
/// 原路徑可能已經沒有 exe（self-replace 1.5.1 `src/windows.rs` 的 `self_replace`），此時把已驗證的
/// 下載檔放回去；exe 存在時刪除下載檔。
fn ensure_exe(exe: &Path, download: &Path) -> std::io::Result<()> {
    if exe.exists() {
        match std::fs::remove_file(download) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    } else {
        std::fs::rename(download, exe)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 失敗代表替換中途失敗、原路徑已沒有 exe 時，已驗證的新版仍被刪掉，下次登入時程式不見了。
    #[::core::prelude::v1::test]
    fn ensure_exe_restores_missing_exe_from_download() {
        let dir = tempfile::tempdir().unwrap();
        let (exe, tmp) = (dir.path().join("kurabak.exe"), dir.path().join("dl"));
        std::fs::write(&tmp, "new").unwrap();
        ensure_exe(&exe, &tmp).unwrap();
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "new");
        assert!(!tmp.exists());
    }

    /// 失敗代表 exe 還在時暫存檔沒有清掉，或把既有的 exe 覆蓋掉。
    #[::core::prelude::v1::test]
    fn ensure_exe_keeps_existing_exe_and_removes_download() {
        let dir = tempfile::tempdir().unwrap();
        let (exe, tmp) = (dir.path().join("kurabak.exe"), dir.path().join("dl"));
        std::fs::write(&exe, "old").unwrap();
        std::fs::write(&tmp, "new").unwrap();
        ensure_exe(&exe, &tmp).unwrap();
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "old");
        assert!(!tmp.exists());
    }
}
