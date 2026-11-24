//! 從 status.toml 的紀錄組出維護結果與失敗原因（歷程沒有維護紀錄時的補位，設計 §4.2.1），
//! 以及畫面共用的相對時間。

use std::path::PathBuf;

use jiff::civil::DateTime;
use rustic_helper::paths::JobPaths;
use rustic_helper::rustic::{RunRecord, Status, explain_failure, first_error_line};

const TIME_FORMAT: &str = "%Y-%m-%d %H:%M:%S";
const MAINTAIN_VERBS: [&str; 3] = ["forget", "prune", "check"];

#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    pub finished: DateTime,
    pub ok: bool,
    /// 失敗時的一句話：reason＋error 欄位 → explain_failure(log 內容) → first_error_line(log 內容) → "失敗（exit code N）"
    pub reason: Option<String>,
    pub log: Option<PathBuf>,
}

/// `paths` 為 `None` 時不讀 log，失敗原因只取 error 欄位或 exit code。
fn outcome(paths: Option<&JobPaths>, verb: &str, rec: &RunRecord) -> Result<Outcome, String> {
    let finished = DateTime::strptime(TIME_FORMAT, &rec.finished)
        .map_err(|_| format!("{verb} 的時間格式無法解析：{}", rec.finished))?;
    let log = rec.log.as_ref().zip(paths).map(|(n, p)| p.resolve_log(n));
    let ok = rec.exit_code == 0;
    let reason = (!ok).then(|| failure_reason(rec, log.as_deref()));
    Ok(Outcome {
        finished,
        ok,
        reason,
        log,
    })
}

fn failure_reason(rec: &RunRecord, log: Option<&std::path::Path>) -> String {
    if let Some(e) = &rec.error {
        return match &rec.reason {
            Some(s) => format!("{s}：{e}"),
            None => e.clone(),
        };
    }
    if let Some(text) = log.and_then(|p| std::fs::read_to_string(p).ok()) {
        if let Some(s) = explain_failure(&text) {
            return s.to_string();
        }
        if let Some(s) = first_error_line(&text) {
            return s;
        }
    }
    format!("失敗（exit code {}）", rec.exit_code)
}

/// forget/prune/check 中 finished 最晚者的時間；任一失敗 → ok=false、reason 取最晚失敗的那一項。
pub(crate) fn maintain_outcome(
    paths: Option<&JobPaths>,
    status: &Status,
) -> Result<Option<Outcome>, String> {
    let mut all = Vec::new();
    for verb in MAINTAIN_VERBS {
        if let Some(rec) = status.last.get(verb) {
            all.push(outcome(paths, verb, rec)?);
        }
    }
    let Some(latest) = all.iter().map(|o| o.finished).max() else {
        return Ok(None);
    };
    let failed = all.iter().filter(|o| !o.ok).max_by_key(|o| o.finished);
    Ok(Some(match failed {
        Some(f) => Outcome {
            finished: latest,
            ..f.clone()
        },
        None => Outcome {
            finished: latest,
            ok: true,
            reason: None,
            log: None,
        },
    }))
}

/// "5 小時前"、"3 天前"、"剛剛"（< 1 分鐘）
pub fn relative(t: DateTime, now: DateTime) -> String {
    let secs = now.duration_since(t).as_secs();
    match secs {
        s if s < 60 => "剛剛".to_string(),
        s if s < 3600 => format!("{} 分鐘前", s / 60),
        s if s < 86400 => format!("{} 小時前", s / 3600),
        s => format!("{} 天前", s / 86400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::datetime;
    use rustic_helper::paths::Layout;

    fn setup(status: &str) -> (tempfile::TempDir, JobPaths, Status) {
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout::new(dir.path().join("root"), dir.path().join("cfg"));
        let p = layout.job("j");
        p.create_dirs().unwrap();
        std::fs::write(p.state_dir().join("status.toml"), status).unwrap();
        let s = Status::try_load(&p).unwrap().unwrap();
        (dir, p, s)
    }

    /// 失敗代表維護失敗的原因沒有依 error 欄位 → log 內容的順序取得，使用者看不到失敗原因。
    #[test]
    fn failure_reason_prefers_error_then_log() {
        let (_d, p, s) = setup(
            r#"
[last.prune]
finished = "2026-11-06 03:00:00"
exit-code = -1
error = "以下來源路徑不存在：D:\\x"
reason = "備份來源不存在（請確認磁碟已連接）"

[last.check]
finished = "2026-11-06 04:00:00"
exit-code = 1
log = "check.log"
"#,
        );
        std::fs::write(p.state_dir().join("check.log"), "Error: wrong password\n").unwrap();
        let o = outcome(Some(&p), "prune", &s.last["prune"]).unwrap();
        assert_eq!(
            o.reason.as_deref(),
            Some("備份來源不存在（請確認磁碟已連接）：以下來源路徑不存在：D:\\x")
        );
        let o = outcome(Some(&p), "check", &s.last["check"]).unwrap();
        assert_eq!(o.reason.as_deref(), Some("repo 密碼錯誤"));
    }

    /// 失敗代表 log 讀不到時失敗被顯示成成功，或沒有任何原因。
    #[test]
    fn unreadable_log_falls_back_to_exit_code() {
        let (_d, p, s) = setup(
            "[last.check]\nfinished = \"2026-11-06 03:00:00\"\nexit-code = 3\nlog = \"gone.log\"\n",
        );
        let o = maintain_outcome(Some(&p), &s).unwrap().unwrap();
        assert!(!o.ok);
        assert_eq!(o.reason.as_deref(), Some("失敗（exit code 3）"));
    }

    /// 失敗代表時間字串壞掉的紀錄被靜默丟掉。
    #[test]
    fn unparsable_finished_is_error() {
        let (_d, p, s) = setup("[last.prune]\nfinished = \"yesterday\"\nexit-code = 0\n");
        let e = maintain_outcome(Some(&p), &s).unwrap_err();
        assert!(e.contains("yesterday"), "{e}");
    }

    /// 失敗代表維護的時間不是三項中最晚的，或其中一項失敗卻顯示成功。
    #[test]
    fn maintain_takes_latest_and_any_failure() {
        let (_d, p, s) = setup(
            r#"
[last.forget]
finished = "2026-11-01 04:00:00"
exit-code = 0
[last.prune]
finished = "2026-11-01 04:10:00"
exit-code = -1
error = "prune 壞了"
[last.check]
finished = "2026-11-02 04:00:00"
exit-code = 0
"#,
        );
        let m = maintain_outcome(Some(&p), &s).unwrap().unwrap();
        assert_eq!(m.finished, datetime(2026, 11, 2, 4, 0, 0, 0));
        assert!(!m.ok);
        assert_eq!(m.reason.as_deref(), Some("prune 壞了"));
    }

    #[test]
    fn relative_time_text() {
        let t = datetime(2026, 11, 6, 12, 0, 0, 0);
        assert_eq!(relative(t, datetime(2026, 11, 6, 12, 0, 30, 0)), "剛剛");
        assert_eq!(relative(t, datetime(2026, 11, 6, 17, 0, 0, 0)), "5 小時前");
        assert_eq!(relative(t, datetime(2026, 11, 9, 12, 0, 0, 0)), "3 天前");
        assert_eq!(relative(t, datetime(2026, 11, 6, 12, 7, 0, 0)), "7 分鐘前");
        assert_eq!(relative(t, datetime(2026, 11, 6, 11, 0, 0, 0)), "剛剛");
    }
}
