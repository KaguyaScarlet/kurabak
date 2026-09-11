//! `list`、`schedule` / `unschedule`、`template`。

use std::path::Path;

use anyhow::{Result, bail};

use crate::paths::Layout;
use crate::rustic::Status;
use crate::schedule::{self, LogonType};
use crate::template::{self, Template};

use super::{Loaded, load};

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
        match load(layout, &name) {
            Ok(Loaded { job, template }) => {
                println!("{name}");
                if !job.description.is_empty() {
                    println!("  {}", job.description);
                }
                println!("  來源      {}", job.sources.join("、"));
                println!(
                    "  目的地    {}",
                    crate::generate::repository_string(&job, &template)
                        .unwrap_or_else(|e| format!("<{e}>"))
                );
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
            Err(e) => {
                println!("{name}");
                println!("  ✘ 描述檔有問題：{e:#}");
            }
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
    let Loaded { job, .. } = load(layout, name)?;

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
    let Loaded { job, .. } = load(layout, name)?;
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

/// `template list`
pub fn template_list(layout: &Layout) -> Result<()> {
    println!("模板：");
    for name in template::available_template_names(layout) {
        match Template::load(&name, layout) {
            Ok(t) => {
                let origin = if t.external { "外部" } else { "內建" };
                println!("  {name:<16} [{origin}] {}", t.description);
                if !t.default_excludes.is_empty() {
                    println!("  {:<16}        預設繼承：{}", "", t.default_excludes.join("、"));
                }
            }
            Err(e) => println!("  {name:<16} ✘ {e:#}"),
        }
    }
    println!("\n排除清單：");
    for name in template::available_exclude_names(layout) {
        let external = layout
            .external_excludes_dir()
            .join(format!("{name}.iglobs"))
            .is_file();
        println!(
            "  {name:<16} [{}]",
            if external { "外部" } else { "內建" }
        );
    }
    println!(
        "\n把模板匯出到 {} 就會覆寫內建的同名模板。",
        layout.templates_dir().display()
    );
    Ok(())
}

/// `template export`
pub fn template_export(layout: &Layout, name: &str, to: Option<&Path>) -> Result<()> {
    let dest = match to {
        Some(p) => p.to_path_buf(),
        None => {
            if template::builtin_template(name).is_some() {
                layout.templates_dir().join(format!("{name}.toml"))
            } else {
                layout
                    .external_excludes_dir()
                    .join(format!("{name}.iglobs"))
            }
        }
    };
    template::export_builtin(name, &dest)?;
    println!("✔ 已匯出到 {}", dest.display());
    println!("改完之後它就會蓋過內建的同名模板，不必改程式。");
    Ok(())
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
