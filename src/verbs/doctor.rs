//! `doctor`：檢查所有 job，不寫入任何東西（DESIGN.md §8）。
//!
//! 每一項檢查都對應一種「rustic 不會報錯、但備份悄悄失效」的狀況。

use anyhow::{Result, bail};

use crate::paths::Layout;
use crate::profile::check_repository;
use crate::rustic::{Rustic, Status};

use super::{each, load_job, load_profile};

/// 一項檢查的結果。`doctor` 以 ✔／✘／· 印出；GUI 以同樣三種狀態顯示。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Check {
    /// 通過；內容是檢查項目的名稱。
    Ok(String),
    /// 備份會悄悄失效或無法還原的問題；內容是完整的錯誤說明。
    Problem(String),
    /// 不算問題、但值得知道的狀態。
    Note(String),
}

/// 單一 job 的檢查結果，加上 rustic 是否跑成功（決定要不要附版本警告）。
struct JobChecks {
    checks: Vec<Check>,
    rustic_ran: bool,
}

/// 檢查一個 job。除了呼叫 rclone 與 rustic 之外不做任何寫入；兩者可能很慢。
///
/// 當 rustic 可執行時，版本過舊的警告（[`Rustic::version_warning`]）會成為清單最後一個 `Note`。
pub fn check_job(layout: &Layout, name: &str) -> Vec<Check> {
    let mut r = run_checks(layout, name);
    if r.rustic_ran {
        if let Some(w) = Rustic::new(layout, name).version_warning() {
            r.checks.push(Check::Note(w));
        }
    }
    r.checks
}

fn run_checks(layout: &Layout, name: &str) -> JobChecks {
    let checks = std::cell::RefCell::new(Vec::new());
    let note = |text: String| checks.borrow_mut().push(Check::Note(text));
    let check = |label: &str, r: Result<()>| {
        checks.borrow_mut().push(match r {
            Ok(()) => Check::Ok(label.to_string()),
            Err(e) => Check::Problem(format!("{e:#}")),
        })
    };
    let paths = layout.job(name);

    match load_job(layout, name) {
        Ok(_) => check("helper.toml 讀得進來", Ok(())),
        Err(e) => check("", Err(e)),
    }

    let profile = match load_profile(layout, name) {
        Ok(p) => p,
        Err(e) => {
            check("", Err(e));
            return JobChecks { checks: checks.take(), rustic_ran: false };
        }
    };

    check(
        "label 與 filter-labels 都是 job 名稱",
        profile.check_labels(name),
    );
    check(
        "password-file 指向 job 目錄",
        profile.check_password_file(&paths.password_file()),
    );
    // 密碼檔遺失＝資料永久無法還原（DESIGN.md §4）。還沒 init 過則是正常狀態。
    // adopt 接手既有 repo 也算 init 過：repo 已經存在，沒有密碼檔同樣打不開。
    if paths.password_file().is_file() {
        check("repo 密碼檔存在", Ok(()));
    } else {
        let status = Status::load(&paths);
        if status.last.contains_key("init") || status.last.contains_key("adopt") {
            check(
                "",
                Err(anyhow::anyhow!(
                    "repo 密碼檔 {} 不存在，但這個 job 跑過 init。沒有它就再也打不開那個 repo。",
                    paths.password_file().display()
                )),
            );
        } else {
            note("還沒 init（沒有 repo 密碼檔）".to_string());
        }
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

    check("沒有設定 RCLONE_LOG_FILE", profile.check_rclone_log_file());
    if let Some(v) = profile.log_file() {
        note(format!(
            "profile 設定了 log-file（{v}）：任務 log 已改存 jobs\\{name}\\logs\\，這一行可以刪除"
        ));
    }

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
            Err(e) => note(format!("無法檢查 rclone remote：{e:#}")),
        }
    }

    // rustic 設定檔是 deny_unknown_fields：手改打錯的欄位名只有 rustic 自己抓得到。
    let mut rustic_ran = false;
    match crate::process::command(crate::rustic::exe_path())
        .arg("-P")
        .arg(&profile.path)
        .arg("show-config")
        .output()
    {
        Err(_) => note(format!(
            "找不到 rustic，跳過 profile 的欄位驗證（把 rustic 放進 PATH，或設定 {}）",
            crate::rustic::RUSTIC_EXE_ENV
        )),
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
            rustic_ran = true;
        }
    }

    JobChecks { checks: checks.take(), rustic_ran }
}

pub fn doctor(layout: &Layout, only: Option<&str>) -> Result<()> {
    let mut problems = 0usize;

    for name in each(layout, only)? {
        println!("── {name} ──");
        let r = run_checks(layout, &name);
        for c in &r.checks {
            match c {
                Check::Ok(label) => println!("  ✔ {label}"),
                Check::Problem(text) => {
                    problems += 1;
                    println!("  ✘ {text}");
                }
                Check::Note(text) => println!("  · {text}"),
            }
        }
        if r.rustic_ran {
            Rustic::new(layout, &name).warn_if_too_old()?;
        }
        println!();
    }

    if problems > 0 {
        bail!("發現 {problems} 個問題");
    }
    println!("一切正常。");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{FakeRustic, job_fixture};

    fn has_problem(checks: &[Check], needle: &str) -> bool {
        checks.iter().any(|c| matches!(c, Check::Problem(t) if t.contains(needle)))
    }

    /// 失敗代表 GUI 看到的檢查結果跟 CLI 印的不一樣（少了問題或把問題當成正常）。
    #[test]
    fn check_job_reports_problems_doctor_prints() {
        let _rustic = FakeRustic::new(&["rustic 0.9.0"], &[], 0);
        let (_dir, layout) = job_fixture("j");
        std::fs::write(
            layout.rustic_profile("j"),
            "[backup]\nlabel = 'other'\n\n[[backup.snapshots]]\nsources = ['/no/such/source-dir']\n",
        )
        .unwrap();

        let checks = check_job(&layout, "j");
        assert!(has_problem(&checks, "label"), "{checks:?}");
        assert!(has_problem(&checks, "不存在"), "{checks:?}");
    }

    /// 失敗代表沒有密碼檔、也沒 init 過的新 job 被當成問題。
    #[test]
    fn not_initialized_is_a_note() {
        let _rustic = FakeRustic::new(&["rustic 0.9.0"], &[], 0);
        let (_dir, layout) = job_fixture("j");
        let checks = check_job(&layout, "j");
        assert!(
            checks.iter().any(|c| matches!(c, Check::Note(t) if t.contains("還沒 init"))),
            "{checks:?}"
        );
        assert!(!has_problem(&checks, "密碼檔"), "{checks:?}");
    }

    /// 失敗代表 adopt 過、密碼檔卻不見的 job 被當成「還沒 init」，漏報資料無法還原的風險。
    #[test]
    fn missing_password_after_adopt_is_a_problem() {
        let _rustic = FakeRustic::new(&["rustic 0.9.0"], &[], 0);
        let (_dir, layout) = job_fixture("j");
        let paths = layout.job("j");
        std::fs::create_dir_all(paths.dir()).unwrap();
        crate::rustic::Status::record_ok(&paths, "adopt").unwrap();

        let checks = check_job(&layout, "j");
        assert!(has_problem(&checks, "密碼檔"), "{checks:?}");
        assert!(!checks.iter().any(|c| matches!(c, Check::Note(t) if t.contains("還沒 init"))));
    }
}
