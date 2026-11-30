//! 各動詞的實作（DESIGN.md §8）。

pub mod doctor;
pub mod new;
pub mod portable;
pub mod run;

use anyhow::{bail, Context, Result};

use crate::job::Job;
use crate::paths::Layout;
use crate::profile::Profile;

/// 讀取 job 的 `kurabak.toml`。
pub fn load_job(layout: &Layout, name: &str) -> Result<Job> {
    require_job_dir(layout, name)?;
    Job::load(&layout.job(name).helper_file(), name)
}

/// 只確認 job 存在、不解析 kurabak.toml。給內容壞掉也要能執行的指令用。
pub fn require_job_dir(layout: &Layout, name: &str) -> Result<()> {
    let path = layout.job(name).helper_file();
    if !path.is_file() {
        bail!("找不到 job {name:?}（{} 不存在）。", path.display());
    }
    Ok(())
}

/// 讀取 job 的 rustic profile。
pub fn load_profile(layout: &Layout, name: &str) -> Result<Profile> {
    let path = layout.rustic_profile(name);
    if !path.is_file() {
        bail!(
            "rustic profile {} 不存在。\n\
             rustic 不會因此報錯，它會帶著預設值繼續跑，備份到完全不同的地方。",
            path.display()
        );
    }
    Profile::load(&path).with_context(|| format!("job {name}"))
}

/// rclone 現在認得哪些 remote。
///
/// `rclone_config` 指定要讀哪一份 rclone.conf；`None` 讓 rclone 自己搜。`doctor` 一定
/// 要傳 profile 裡的那個值，否則驗到的是另一個檔案（DESIGN.md §3.3）。
pub fn rclone_remotes(rclone_config: Option<&str>) -> Result<Vec<String>> {
    let mut cmd = crate::process::command("rclone");
    cmd.arg("listremotes");
    if let Some(c) = rclone_config {
        cmd.env("RCLONE_CONFIG", c);
    }
    let out = cmd
        .output()
        .context("執行 rclone listremotes 失敗（rclone 不在 PATH 上？）")?;
    if !out.status.success() {
        bail!(
            "rclone listremotes 失敗：{}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| l.trim().trim_end_matches(':').to_string())
        .filter(|l| !l.is_empty())
        .collect())
}
