//! `doctor`：檢查所有 job，不寫入任何東西（DESIGN.md §8）。
//!
//! 每一項檢查都對應一種「rustic 不會報錯、但備份悄悄失效」的狀況。

use anyhow::{Result, bail};

use crate::paths::Layout;
use crate::profile::check_repository;
use crate::rustic::{Rustic, Status};

use super::{each, load_job, load_profile};

pub fn doctor(layout: &Layout, only: Option<&str>) -> Result<()> {
    let mut problems = 0usize;
    let mut check = |label: &str, r: Result<()>| match r {
        Ok(()) => println!("  ✔ {label}"),
        Err(e) => {
            problems += 1;
            println!("  ✘ {e:#}");
        }
    };

    for name in each(layout, only)? {
        println!("── {name} ──");
        let paths = layout.job(&name);

        let job = load_job(layout, &name);
        let job = match job {
            Ok(j) => {
                check("helper.toml 讀得進來", Ok(()));
                Some(j)
            }
            Err(e) => {
                check("", Err(e));
                None
            }
        };

        let profile = match load_profile(layout, &name) {
            Ok(p) => p,
            Err(e) => {
                check("", Err(e));
                println!();
                continue;
            }
        };

        check(
            "label 與 filter-labels 都是 job 名稱",
            profile.check_labels(&name),
        );
        check(
            "password-file 指向 job 目錄",
            profile.check_password_file(&paths.password_file()),
        );
        // 密碼檔遺失＝資料永久無法還原（DESIGN.md §4）。還沒 init 過則是正常狀態。
        if paths.password_file().is_file() {
            check("repo 密碼檔存在", Ok(()));
        } else if Status::load(&paths).last.contains_key("init") {
            check(
                "",
                Err(anyhow::anyhow!(
                    "repo 密碼檔 {} 不存在，但這個 job 跑過 init。沒有它就再也打不開那個 repo。",
                    paths.password_file().display()
                )),
            );
        } else {
            println!("  · 還沒 init（沒有 repo 密碼檔）");
        }
        check(
            "repository 路徑形式正確",
            match profile.repository() {
                Some(r) => check_repository(r),
                None => Err(anyhow::anyhow!("沒有 [repository].repository")),
            },
        );
        check("排除清單都存在且合法", profile.check_iglobs());
        check("所有來源路徑都存在", profile.check_sources_exist());

        let rclone_config = profile.env("RCLONE_CONFIG");
        if let Some(c) = rclone_config {
            check(
                "RCLONE_CONFIG 指向的檔案存在",
                if std::path::Path::new(c).is_file() {
                    Ok(())
                } else {
                    Err(anyhow::anyhow!("[global.env] 的 RCLONE_CONFIG 指向不存在的檔案：{c}"))
                },
            );
        }
        // 要用 profile 指定的那份 rclone.conf 去問，否則驗到的是另一個檔案。
        if let Some(remote) = profile.remote() {
            match super::rclone_remotes(rclone_config) {
                Ok(list) => check(
                    &format!("rclone remote {remote:?} 存在"),
                    if list.iter().any(|r| r == remote) {
                        Ok(())
                    } else {
                        Err(anyhow::anyhow!(
                            "rclone 設定裡沒有 remote {remote:?}。`rclone config` 看一下現有的 remote。"
                        ))
                    },
                ),
                Err(e) => println!("  · 無法檢查 rclone remote：{e:#}"),
            }
        }

        // rustic 設定檔是 deny_unknown_fields：手改打錯的欄位名只有 rustic 自己抓得到。
        match std::process::Command::new(crate::rustic::exe_path())
            .arg("-P")
            .arg(&profile.path)
            .arg("show-config")
            .output()
        {
            Err(_) => println!(
                "  · 找不到 rustic，跳過 profile 的欄位驗證（把 rustic 放進 PATH，或設定 {}）",
                crate::rustic::RUSTIC_EXE_ENV
            ),
            Ok(out) => {
                check(
                    "rustic 接受這份 profile",
                    if out.status.success() {
                        Ok(())
                    } else {
                        Err(anyhow::anyhow!(
                            "rustic 不接受 {}：\n{}",
                            profile.path.display(),
                            String::from_utf8_lossy(&out.stderr).trim()
                        ))
                    },
                );
                Rustic::new(layout, &name).warn_if_too_old()?;
            }
        }

        if let Some(job) = job {
            for task in [job.backup_task_name(), job.maintain_task_name()] {
                if crate::schedule::exists(&task) {
                    println!("  ✔ 排程工作 {task} 已註冊");
                } else {
                    println!("  · 排程工作 {task} 未註冊（`rustic-helper schedule --job {name}`）");
                }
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
