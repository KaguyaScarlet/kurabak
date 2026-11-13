//! `list`。

use anyhow::Result;

use crate::paths::Layout;
use crate::rustic::Status;

use super::{load_job, load_profile};

/// 列出所有 job 及其最近狀態。
pub fn list(layout: &Layout) -> Result<()> {
    let names = layout.job_names()?;
    if names.is_empty() {
        println!(
            "還沒有任何 job。用 `rustic-helper new` 建立一個。\n（jobs 目錄：{}）",
            layout.jobs_dir().display()
        );
        return Ok(());
    }

    for name in names {
        let paths = layout.job(&name);
        println!("{name}");
        println!("  job 目錄  {}", paths.dir().display());
        println!("  profile   {}", layout.rustic_profile(&name).display());
        match load_profile(layout, &name) {
            Ok(p) => {
                println!("  來源      {}", p.sources().join("、"));
                println!("  目的地    {}", p.repository().unwrap_or("<未設定>"));
            }
            Err(e) => println!("  ✘ {e:#}"),
        }
        match load_job(layout, &name) {
            Ok(job) => {
                println!(
                    "  排程      備份 {}，維護 {}",
                    job.backup, job.maintain
                );
            }
            Err(e) => println!("  ✘ {e:#}"),
        }

        let status = Status::load(&paths);
        let runs: Vec<_> = status
            .last
            .iter()
            .filter(|(verb, _)| !super::portable::OFFLINE_KEYS.contains(&verb.as_str()))
            .collect();
        if runs.is_empty() {
            println!("  最近狀態  還沒跑過");
        } else {
            for (verb, rec) in runs {
                let mark = if rec.exit_code == 0 { "✔" } else { "✘" };
                println!("  最近 {verb:<8} {mark} {}", rec.finished);
            }
        }
        println!();
    }
    Ok(())
}
