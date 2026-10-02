//! 各動詞的實作（DESIGN.md §8）。

pub mod doctor;
pub mod manage;
pub mod new;
pub mod portable;
pub mod run;

use anyhow::{Context, Result, bail};

use crate::job::Job;
use crate::paths::Layout;
use crate::profile::Profile;

/// 讀取 job 的 `helper.toml`。
pub fn load_job(layout: &Layout, name: &str) -> Result<Job> {
    require_job_dir(layout, name)?;
    Job::load(&layout.job(name).helper_file(), name)
}

/// 只確認 job 存在、不解析 helper.toml。給內容壞掉也要能執行的指令用。
pub fn require_job_dir(layout: &Layout, name: &str) -> Result<()> {
    let path = layout.job(name).helper_file();
    if !path.is_file() {
        bail!(
            "找不到 job {name:?}（{} 不存在）。\n用 `rustic-helper list` 看現有的 job。",
            path.display()
        );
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

/// 解析 `--job`。只有一個 job 時可以省略。
pub fn resolve_name(layout: &Layout, arg: Option<&str>) -> Result<String> {
    if let Some(name) = arg {
        crate::job::validate_name(name)?;
        return Ok(name.to_string());
    }
    let names = layout.job_names()?;
    match names.len() {
        0 => bail!(
            "還沒有任何 job。用 `rustic-helper new` 建立一個。\n（jobs 目錄：{}）",
            layout.jobs_dir().display()
        ),
        1 => Ok(names.into_iter().next().expect("剛檢查過長度")),
        _ => bail!(
            "有多個 job，請用 --job 指定其中一個：{}",
            names.join("、")
        ),
    }
}

/// 對所有 job 或指定的單一 job 執行。
pub fn each(layout: &Layout, only: Option<&str>) -> Result<Vec<String>> {
    match only {
        Some(name) => {
            crate::job::validate_name(name)?;
            Ok(vec![name.to_string()])
        }
        None => {
            let names = layout.job_names()?;
            if names.is_empty() {
                bail!("還沒有任何 job。用 `rustic-helper new` 建立一個。");
            }
            Ok(names)
        }
    }
}

/// rclone 現在認得哪些 remote。
///
/// `rclone_config` 指定要讀哪一份 rclone.conf；`None` 讓 rclone 自己搜。`doctor` 一定
/// 要傳 profile 裡的那個值，否則驗到的是另一個檔案（DESIGN.md §3.3）。
pub fn rclone_remotes(rclone_config: Option<&str>) -> Result<Vec<String>> {
    let mut cmd = std::process::Command::new("rclone");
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

/// 問一個 yes/no。非互動環境（排程）一律當成否。
pub fn confirm(prompt: &str, default_yes: bool) -> Result<bool> {
    if !std::io::IsTerminal::is_terminal(&std::io::stdin()) {
        return Ok(false);
    }
    Ok(inquire::Confirm::new(prompt)
        .with_default(default_yes)
        .prompt()?)
}
