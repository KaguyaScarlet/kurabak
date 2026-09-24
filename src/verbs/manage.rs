//! `list`、`schedule` / `unschedule`、`lock-acl`。

use anyhow::{Result, bail};

use crate::paths::Layout;
use crate::rustic::Status;
use crate::schedule::{self, LogonType};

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
                    "  排程      每日 {} 備份，每 {} {} 維護",
                    job.backup_at, job.maintain_at.day, job.maintain_at.time
                );
                let scheduled = schedule::exists(&job.backup_task_name());
                println!(
                    "  已註冊    {}",
                    if scheduled { "是" } else { "否" }
                );
            }
            Err(e) => println!("  ✘ {e:#}"),
        }

        let status = Status::load(&paths);
        if status.last.is_empty() {
            println!("  最近狀態  還沒跑過");
        } else {
            for (verb, rec) in &status.last {
                let mark = if rec.exit_code == 0 { "✔" } else { "✘" };
                println!("  最近 {verb:<8} {mark} {}", rec.finished);
            }
        }
        println!();
    }
    Ok(())
}

/// 註冊排程（DESIGN.md 決策 18、§3.7）。
pub fn schedule_job(layout: &Layout, name: &str, logon: LogonType) -> Result<()> {
    let job = load_job(layout, name)?;

    let exe = current_exe_for_task(layout)?;
    let user = schedule::current_user();
    let specs = schedule::specs_for(&job, &exe, logon, &user)?;

    if logon == LogonType::S4U {
        println!(
            "· 使用 S4U：未登入時也會跑，但工作拿不到使用者的網路憑證。\n\
             \x20 rclone 走的是 rclone.conf 裡的 OAuth token，理論上不受影響 ——\n\
             \x20 但這一點 DESIGN.md §3.7 列為尚待實測。註冊完請跑一輪完整備份確認。"
        );
    } else {
        println!("· 使用 InteractiveToken：免密碼，但使用者未登入時不會備份。");
    }

    for spec in &specs {
        schedule::register(spec)?;
        println!("✔ 已註冊 {}（{}）", spec.name, spec.arguments);
    }
    println!("\n排程以登入使用者身分執行，不需要管理員權限，也沒有把密碼存進排程。");
    Ok(())
}

pub fn unschedule_job(layout: &Layout, name: &str) -> Result<()> {
    let job = load_job(layout, name)?;
    let mut removed = 0;
    for task in [job.backup_task_name(), job.maintain_task_name()] {
        if schedule::exists(&task) {
            schedule::unregister(&task)?;
            println!("✔ 已移除 {task}");
            removed += 1;
        }
    }
    if removed == 0 {
        println!("沒有已註冊的排程工作。");
    }
    Ok(())
}

/// 排程要呼叫的執行檔路徑。
///
/// 用目前這個執行檔的絕對路徑，而不是寫死 `C:\rustic\bin\`：從別處跑 `schedule`
/// 會註冊成從別處啟動，這比註冊一個不存在的路徑好 —— 後者要到排程時間才會發現。
fn current_exe_for_task(layout: &Layout) -> Result<String> {
    let exe = std::env::current_exe()?;
    let installed = layout.bin_dir().join(exe_file_name());
    if exe != installed && installed.is_file() {
        println!(
            "· 排程將指向 {}（而不是目前執行的 {}）",
            installed.display(),
            exe.display()
        );
        return Ok(installed.display().to_string());
    }
    Ok(exe.display().to_string())
}

fn exe_file_name() -> &'static str {
    if cfg!(windows) {
        "rustic-helper.exe"
    } else {
        "rustic-helper"
    }
}

/// 鎖定 jobs 目錄的 ACL（DESIGN.md §10）。
pub fn lock_acl(layout: &Layout) -> Result<()> {
    let dir = layout.jobs_dir();
    if !dir.exists() {
        bail!("{} 不存在", dir.display());
    }
    crate::acl::lock(&dir, &schedule::current_user())?;
    println!(
        "✔ 已鎖定 {}\n  只有 Administrators、SYSTEM 與目前使用者讀得到，並繼承到每個 job 的 secrets\\。",
        dir.display()
    );
    Ok(())
}
