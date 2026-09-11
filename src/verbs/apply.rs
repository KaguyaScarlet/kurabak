//! `apply` 與 `doctor`（DESIGN.md §9）。
//!
//! 產生物允許手改，所以重點不是防止手改，而是在覆寫之前把差異攤開來：
//! 「磁碟上的這幾行無法由 job.toml 推導」通常就是「你改過這裡，該把它搬回 job.toml」。

use anyhow::{Result, bail};

use crate::generate::{self, Plan};
use crate::paths::Layout;
use crate::rustic::Rustic;

use super::{Loaded, confirm, each, load};

/// 由 `job.toml` 產生 rustic 設定檔與合併後的排除清單。
pub fn apply(layout: &Layout, only: Option<&str>, assume_yes: bool) -> Result<()> {
    for name in each(layout, only)? {
        let loaded = load(layout, &name)?;
        apply_one(layout, &loaded, assume_yes)?;
    }
    Ok(())
}

fn apply_one(layout: &Layout, loaded: &Loaded, assume_yes: bool) -> Result<()> {
    let Loaded { job, template } = loaded;
    let plan = generate::plan(job, template, layout)?;
    probe_with_rustic(layout, loaded, &plan)?;

    let changed = plan.changed();
    if changed.is_empty() {
        println!("✔ {}：產生物已與描述檔一致，沒有要寫入的變更。", job.name);
        return Ok(());
    }

    for file in &changed {
        println!();
        // 新檔案的「差異」就是它的全部內容，印出來只是噪音。
        match file.existing() {
            None => println!(
                "  {} 將被建立（{}，{} 行）",
                file.path.display(),
                file.label,
                file.content.lines().count()
            ),
            Some(old) => {
                println!("  {} 將被改寫（{}）：", file.path.display(), file.label);
                println!();
                println!("{}", generate::diff_summary(&old, &file.content, 40));
            }
        }
    }
    println!();

    if !assume_yes {
        match ask()? {
            Answer::Abort => {
                println!("已中止，沒有寫入任何檔案。");
                return Ok(());
            }
            Answer::ShowDiff => {
                for file in plan.changed() {
                    if let Some(d) = file.diff() {
                        println!("\n{d}");
                    }
                }
                if !confirm("覆寫這些檔案？", false)? {
                    println!("已中止，沒有寫入任何檔案。");
                    return Ok(());
                }
            }
            Answer::Overwrite => {}
        }
    }

    let count = changed.len();
    // 目錄留到這裡才建：在這之前的每一條路徑都必須「沒有寫入任何東西」（DESIGN.md §9）。
    layout.job(&job.name).create_dirs()?;
    plan.write_all()?;
    println!("✔ {}：已寫入 {count} 個檔案。", job.name);
    Ok(())
}

enum Answer {
    Overwrite,
    Abort,
    ShowDiff,
}

fn ask() -> Result<Answer> {
    if !std::io::IsTerminal::is_terminal(&std::io::stdin()) {
        bail!("非互動環境不會自動覆寫產生物。確定要寫入請加 --yes。");
    }
    let choice = inquire::Select::new(
        "繼續？",
        vec!["(y) 覆寫", "(n) 中止", "(d) 看完整 diff"],
    )
    .prompt()?;
    Ok(match choice {
        "(y) 覆寫" => Answer::Overwrite,
        "(d) 看完整 diff" => Answer::ShowDiff,
        _ => Answer::Abort,
    })
}

/// 把產生的設定餵給 rustic 自己解析一遍（DESIGN.md §14）。
///
/// 正式依賴不含 `rustic-rs`，所以執行期的驗證改用 rustic 的唯讀指令探測。
/// 這對「使用者手改 toml 改錯」也有效，而型別驗證管不到那種情況。
/// rustic 不在 PATH 上時只警告不中止 —— 產生設定本身不需要 rustic。
fn probe_with_rustic(layout: &Layout, loaded: &Loaded, plan: &Plan) -> Result<()> {
    let Loaded { job, template } = loaded;
    let Some(config) = plan
        .files
        .iter()
        .find(|f| f.path == layout.rustic_profile(job.profile()))
    else {
        return Ok(());
    };

    // 探測檔寫在系統暫存目錄而不是 job 目錄下：驗證失敗時要中止且不留下任何東西
    // （DESIGN.md §9 第 3 步）。檔名帶 pid，兩個 apply 同時跑也不會互相覆蓋。
    let probe = std::env::temp_dir().join(format!(
        "rustic-helper-probe-{}-{}.toml",
        job.name,
        std::process::id()
    ));
    generate::write_text(&probe, &config.content)?;

    let rustic = Rustic::for_job(job, layout)?;
    let result = std::process::Command::new(crate::rustic::exe_path())
        .arg("-P")
        .arg(&probe)
        .arg("show-config")
        .output();
    let _ = std::fs::remove_file(&probe);

    match result {
        Err(_) => {
            eprintln!(
                "⚠ 找不到 rustic，跳過產生物的驗證。\n\
                 （把 rustic 放進 PATH，或設定 {}）",
                crate::rustic::RUSTIC_EXE_ENV
            );
        }
        Ok(out) if !out.status.success() => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            bail!(
                "rustic 不接受產生的設定檔：\n{}\n\
                 這是產生器或模板的 bug，沒有寫入任何檔案。",
                stderr.trim()
            );
        }
        Ok(_) => {
            rustic.warn_if_too_old(&template.min_rustic_version)?;
        }
    }
    Ok(())
}

/// 檢查所有 job，但不寫入任何東西（DESIGN.md §8）。
pub fn doctor(layout: &Layout, only: Option<&str>) -> Result<()> {
    let mut problems = 0usize;

    for name in each(layout, only)? {
        println!("── {name} ──");
        let loaded = match load(layout, &name) {
            Ok(l) => l,
            Err(e) => {
                println!("  ✘ 描述檔讀不進來：{e:#}");
                problems += 1;
                continue;
            }
        };
        let Loaded { job, template } = &loaded;
        let paths = layout.job(&job.name);

        if template.external {
            println!(
                "  · 模板 {} 來自 {}（覆寫了內建模板）",
                template.name,
                layout.templates_dir().join(format!("{}.toml", template.name)).display()
            );
        }

        // 產生物是否與描述檔一致 —— apply 的第 4 步，但不寫入。
        match generate::plan(job, template, layout) {
            Ok(plan) => {
                let changed = plan.changed();
                if changed.is_empty() {
                    println!("  ✔ 產生物與描述檔一致");
                } else {
                    problems += 1;
                    for f in changed {
                        println!("  ✘ {} 與描述檔不一致：", f.path.display());
                        println!(
                            "{}",
                            generate::diff_summary(
                                f.existing().as_deref().unwrap_or(""),
                                &f.content,
                                10
                            )
                        );
                    }
                    println!("    執行 `rustic-helper apply --job {name}` 重新產生。");
                }
            }
            Err(e) => {
                problems += 1;
                println!("  ✘ 產生失敗：{e:#}");
            }
        }

        // 密碼檔遺失＝資料永久無法還原（DESIGN.md §4）。
        if paths.password_file().is_file() {
            println!("  ✔ repo 密碼檔存在");
        } else {
            problems += 1;
            println!(
                "  ✘ repo 密碼檔不存在：{}\n    沒有它就打不開既有的 repo，rustic 沒有救援機制。",
                paths.password_file().display()
            );
        }

        // rustic 的 `-P` 指到不存在的檔案不會報錯（DESIGN.md §3.1）。
        let profile = layout.rustic_profile(job.profile());
        if profile.is_file() {
            println!("  ✔ rustic 設定檔存在：{}", profile.display());
        } else {
            problems += 1;
            println!(
                "  ✘ rustic 設定檔不存在：{}\n    rustic 不會因此報錯，它會帶著預設值繼續跑。",
                profile.display()
            );
        }

        // 產生物裡寫死的絕對路徑真的解析得到嗎（DESIGN.md §3.3、§8）。
        let rclone_config = match std::fs::read_to_string(&profile) {
            Ok(text) => {
                let (missing, checked, rclone_config) = check_paths_in_config(&text);
                for (field, path) in &missing {
                    problems += 1;
                    println!("  ✘ 設定檔的 {field} 指向不存在的位置：{path}");
                }
                if missing.is_empty() && checked > 0 {
                    println!("  ✔ 設定檔裡的 {checked} 個路徑都解析得到");
                }
                rclone_config
            }
            Err(_) => None,
        };

        // rclone remote 真的存在嗎 —— 要用設定檔指定的那份 rclone.conf 去問，
        // 不是 rclone 自己搜到的那份，否則驗到的是另一個檔案。
        if let Some(remote) = &job.remote {
            match rclone_has_remote(remote, rclone_config.as_deref()) {
                Ok(true) => println!("  ✔ rclone remote {remote:?} 存在"),
                Ok(false) => {
                    problems += 1;
                    println!(
                        "  ✘ rclone 設定裡沒有 remote {remote:?}\n    `rclone config` 看一下現有的 remote。"
                    );
                }
                Err(e) => println!("  · 無法檢查 rclone remote：{e:#}"),
            }
        }

        // 來源路徑。
        if let Err(e) = job.validate_sources_exist() {
            problems += 1;
            println!("  ✘ {e:#}");
        } else {
            println!("  ✔ 所有來源路徑都存在");
        }

        // 排程。
        for task in [job.backup_task_name(), job.maintain_task_name()] {
            if crate::schedule::exists(&task) {
                println!("  ✔ 排程工作 {task} 已註冊");
            } else {
                println!("  · 排程工作 {task} 未註冊（`rustic-helper schedule --job {name}`）");
            }
        }
        println!();
    }

    // jobs 目錄的 ACL 是不支援 VSS 之後唯一還要做的安全措施（DESIGN.md §10）。
    if cfg!(windows) {
        match crate::acl::describe(&layout.jobs_dir()) {
            Ok(acl) => {
                println!("── {} 的 ACL ──", layout.jobs_dir().display());
                for line in acl.lines() {
                    println!("  {line}");
                }
                if acl.contains(crate::acl::SID_USERS) || acl.to_uppercase().contains("\\USERS") {
                    problems += 1;
                    println!(
                        "  ✘ Users 群組讀得到這個目錄，裡面有 repo 密碼。\n    \
                         執行 `rustic-helper lock-acl`。"
                    );
                }
                println!();
            }
            Err(e) => println!("· 無法檢視 ACL：{e:#}\n"),
        }
    }

    if problems > 0 {
        bail!("發現 {problems} 個問題");
    }
    println!("一切正常。");
    Ok(())
}

/// 檢查產生的設定檔裡每個絕對路徑是否解析得到。
///
/// 回傳（不存在的路徑、檢查過的數量、設定檔指定的 `RCLONE_CONFIG`）。
/// `cache-dir` 與 `log-file` 由 rustic 自己建立，不存在不算問題；`password-file`
/// 上面已經單獨檢查過。這裡只看其餘「指向別人負責的檔案」的欄位。
fn check_paths_in_config(text: &str) -> (Vec<(String, String)>, usize, Option<String>) {
    let Ok(value) = toml::from_str::<toml::Value>(text) else {
        return (Vec::new(), 0, None);
    };

    let mut to_check: Vec<(String, String)> = Vec::new();
    if let Some(files) = value
        .get("backup")
        .and_then(|b| b.get("iglob-files"))
        .and_then(|v| v.as_array())
    {
        for f in files.iter().filter_map(|v| v.as_str()) {
            to_check.push(("iglob-files".to_string(), f.to_string()));
        }
    }
    let rclone_config = value
        .get("global")
        .and_then(|g| g.get("env"))
        .and_then(|e| e.get("RCLONE_CONFIG"))
        .and_then(|v| v.as_str())
        .map(str::to_string);
    if let Some(c) = &rclone_config {
        to_check.push(("[global.env] 的 RCLONE_CONFIG".to_string(), c.clone()));
    }

    let checked = to_check.len();
    let missing = to_check
        .into_iter()
        .filter(|(_, p)| !std::path::Path::new(p).exists())
        .collect();
    (missing, checked, rclone_config)
}

fn rclone_has_remote(remote: &str, rclone_config: Option<&str>) -> Result<bool> {
    Ok(super::rclone_remotes(rclone_config)?
        .iter()
        .any(|r| r == remote))
}
