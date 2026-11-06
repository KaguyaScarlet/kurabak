//! job 卡片：只讀本機的 helper.toml、status.toml 與 log 檔，組出首頁要顯示的狀態。

use std::path::PathBuf;

use jiff::civil::DateTime;
use rustic_helper::job::{self, Job};
use rustic_helper::paths::{JobPaths, Layout};
use rustic_helper::rustic::{RunRecord, Status, explain_failure, first_error_line, strip_ansi};
use rustic_helper::verbs::load_job;

const TIME_FORMAT: &str = "%Y-%m-%d %H:%M:%S";
const MAINTAIN_VERBS: [&str; 3] = ["forget", "prune", "check"];

#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    pub finished: DateTime,
    pub ok: bool,
    /// 失敗時的一句話：error 欄位 → explain_failure(log 內容) → first_error_line(log 內容) → "失敗（exit code N）"
    pub reason: Option<String>,
    pub log: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StatusState {
    Ok,
    Missing,
    Broken(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum ScheduleState {
    Unsupported,
    NotRegistered,
    /// 已註冊，但 helper.toml 壞掉，讀不出下一次時刻
    Unknown,
    Next(DateTime),
}

#[derive(Debug, Clone, PartialEq)]
pub struct JobCard {
    pub name: String,
    /// helper.toml 讀不到或壞掉的原因；有值時卡片仍要顯示
    pub config_error: Option<String>,
    pub status: StatusState,
    /// backup 紀錄；沒有時退而用 seed 紀錄，並把 backup_is_seed 設為 true
    pub backup: Option<Outcome>,
    pub backup_is_seed: bool,
    /// forget/prune/check 中 finished 最晚者的時間；任一失敗 → ok=false、reason 取失敗那一項
    pub maintain: Option<Outcome>,
    pub verify: Option<Outcome>,
    pub schedule: ScheduleState,
    /// Some(下一次應執行時刻) 表示逾期
    pub overdue_since: Option<DateTime>,
}

fn outcome(paths: &JobPaths, verb: &str, rec: &RunRecord) -> Result<Outcome, String> {
    let finished = DateTime::strptime(TIME_FORMAT, &rec.finished)
        .map_err(|_| format!("{verb} 的時間格式無法解析：{}", rec.finished))?;
    let log = rec.log.as_ref().map(|n| paths.state_dir().join(n));
    let ok = rec.exit_code == 0;
    let reason = (!ok).then(|| failure_reason(rec, log.as_deref()));
    Ok(Outcome { finished, ok, reason, log })
}

fn failure_reason(rec: &RunRecord, log: Option<&std::path::Path>) -> String {
    if let Some(e) = &rec.error {
        return explain_failure(e).map(|s| format!("{s}：{e}")).unwrap_or(e.clone());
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

fn maintain_outcome(paths: &JobPaths, status: &Status) -> Result<Option<Outcome>, String> {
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
        Some(f) => Outcome { finished: latest, ..f.clone() },
        None => Outcome { finished: latest, ok: true, reason: None, log: None },
    }))
}

struct Records {
    backup: Option<Outcome>,
    backup_is_seed: bool,
    maintain: Option<Outcome>,
    verify: Option<Outcome>,
}

fn records(paths: &JobPaths, status: &Status) -> Result<Records, String> {
    let (backup, backup_is_seed) = match status.last.get("backup") {
        Some(r) => (Some(outcome(paths, "backup", r)?), false),
        None => match status.last.get("seed") {
            Some(r) => (Some(outcome(paths, "seed", r)?), true),
            None => (None, false),
        },
    };
    let verify = status
        .last
        .get("verify")
        .map(|r| outcome(paths, "verify", r))
        .transpose()?;
    Ok(Records { backup, backup_is_seed, maintain: maintain_outcome(paths, status)?, verify })
}

pub fn load_card(
    layout: &Layout,
    name: &str,
    now: DateTime,
    scheduled: impl Fn(&str) -> Option<bool>,
) -> JobCard {
    let paths = layout.job(name);
    let (job, config_error) = match load_job(layout, name) {
        Ok(j) => (Some(j), None),
        Err(e) => (None, Some(format!("{e:#}"))),
    };

    let mut card = JobCard {
        name: name.to_string(),
        config_error,
        status: StatusState::Missing,
        backup: None,
        backup_is_seed: false,
        maintain: None,
        verify: None,
        schedule: ScheduleState::Unsupported,
        overdue_since: None,
    };

    match Status::try_load(&paths) {
        Ok(None) => {}
        Err(e) => card.status = StatusState::Broken(format!("{e:#}")),
        Ok(Some(status)) => match records(&paths, &status) {
            Ok(r) => {
                card.status = StatusState::Ok;
                card.backup = r.backup;
                card.backup_is_seed = r.backup_is_seed;
                card.maintain = r.maintain;
                card.verify = r.verify;
            }
            Err(msg) => card.status = StatusState::Broken(msg),
        },
    }

    match &job {
        Some(job) => apply_schedule(&mut card, job, now, scheduled),
        None => {
            card.schedule = match scheduled(&job::task_names(name)[0]) {
                None => ScheduleState::Unsupported,
                Some(false) => ScheduleState::NotRegistered,
                Some(true) => ScheduleState::Unknown,
            };
        }
    }
    card
}

fn apply_schedule(
    card: &mut JobCard,
    job: &Job,
    now: DateTime,
    scheduled: impl Fn(&str) -> Option<bool>,
) {
    let last = card.backup.as_ref().map(|o| o.finished);
    card.schedule = match scheduled(&job.backup_task_name()) {
        None => ScheduleState::Unsupported,
        Some(false) => ScheduleState::NotRegistered,
        Some(true) => ScheduleState::Next(job.backup.next_after(now)),
    };
    if let (ScheduleState::Next(_), Some(last)) = (&card.schedule, last)
        && job::is_overdue(&job.backup, last, now)
    {
        card.overdue_since = Some(job.backup.next_after(last));
    }
}

pub fn load_cards(layout: &Layout, now: DateTime) -> anyhow::Result<Vec<JobCard>> {
    Ok(layout
        .job_names()?
        .iter()
        .map(|n| load_card(layout, n, now, real_scheduled))
        .collect())
}

#[cfg(windows)]
fn real_scheduled(task: &str) -> Option<bool> {
    Some(rustic_helper::schedule::exists(task))
}

#[cfg(not(windows))]
fn real_scheduled(_task: &str) -> Option<bool> {
    None
}

/// 卡片上的一項失敗。
#[derive(Debug, Clone, PartialEq)]
pub struct Failure {
    pub label: String,
    pub reason: String,
    pub log: Option<PathBuf>,
}

impl Failure {
    /// 卡片上顯示的那一句
    pub fn line(&self) -> String {
        format!("{}：{}", self.label, self.reason)
    }
}

/// 卡片上所有的失敗項目，依設定檔、狀態檔、備份、維護、verify 的順序。
pub fn failures(card: &JobCard) -> Vec<Failure> {
    let mut all = vec![];
    let mut push = |label: &str, reason: &str, log: Option<&PathBuf>| {
        all.push(Failure {
            label: label.to_string(),
            reason: reason.to_string(),
            log: log.cloned(),
        })
    };
    if let Some(e) = &card.config_error {
        push("設定檔讀取失敗", e, None);
    }
    if let StatusState::Broken(e) = &card.status {
        push("狀態未知", e, None);
    }
    let backup = if card.backup_is_seed { "備份（seed）" } else { "備份" };
    for (label, o) in [
        (backup, &card.backup),
        ("維護", &card.maintain),
        ("verify", &card.verify),
    ] {
        if let Some(Outcome { reason: Some(r), log, .. }) = o {
            push(label, r, log.as_ref());
        }
    }
    all
}

/// 「複製錯誤」的內容：job 名稱，每項失敗一句，有 log 的附上路徑。
pub fn copy_text(name: &str, failures: &[Failure]) -> String {
    let mut out = name.to_string();
    for f in failures {
        out.push('\n');
        out.push_str(&f.line());
        if let Some(p) = &f.log {
            out.push_str(&format!("\nlog：{}", p.display()));
        }
    }
    out
}

/// 錯誤面板最多顯示每個 log 的最後這麼多位元組。
const LOG_TAIL_BYTES: u64 = 256 * 1024;

/// 錯誤面板的完整內容（設計 §6.1）：每項失敗的原因、log 位置與 log 內容（去掉 ANSI 色碼）。
pub fn failure_detail(failures: &[Failure]) -> String {
    failure_detail_capped(failures, LOG_TAIL_BYTES)
}

fn failure_detail_capped(failures: &[Failure], cap: u64) -> String {
    let parts: Vec<String> = failures
        .iter()
        .map(|f| {
            let mut s = f.line();
            if let Some(p) = &f.log {
                s.push_str(&format!("\nlog：{}\n\n", p.display()));
                match read_tail(p, cap) {
                    Ok((text, truncated)) => {
                        if truncated {
                            s.push_str(&format!(
                                "（log 太長，只顯示最後 {} KiB，完整內容請開啟上面的檔案）\n",
                                cap / 1024
                            ));
                        }
                        s.push_str(strip_ansi(&text).trim_end());
                    }
                    Err(e) => s.push_str(&format!("（讀不到 log：{e}）")),
                }
            }
            s
        })
        .collect();
    parts.join("\n\n")
}

/// 檔案最後 `cap` 位元組；有截斷時第二個值為 true。截斷處可能切在 UTF-8 字元中間，
/// 以 lossy 轉換處理。
fn read_tail(path: &std::path::Path, cap: u64) -> std::io::Result<(String, bool)> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();
    let truncated = len > cap;
    if truncated {
        file.seek(SeekFrom::Start(len - cap))?;
    }
    let mut bytes = Vec::new();
    file.take(cap).read_to_end(&mut bytes)?;
    Ok((String::from_utf8_lossy(&bytes).into_owned(), truncated))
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

    const HELPER: &str = "backup = \"daily 03:00\"\nmaintain = \"weekly sun 04:00\"\n";

    fn setup(status: Option<&str>) -> (tempfile::TempDir, Layout) {
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout::new(dir.path().join("root"), dir.path().join("cfg"));
        let p = layout.job("j");
        p.create_dirs().unwrap();
        std::fs::write(p.helper_file(), HELPER).unwrap();
        if let Some(s) = status {
            std::fs::write(p.state_dir().join("status.toml"), s).unwrap();
        }
        (dir, layout)
    }

    fn now() -> DateTime {
        datetime(2026, 11, 6, 12, 0, 0, 0)
    }

    /// 失敗代表壞掉的狀態檔被當成還沒跑過。
    #[test]
    fn broken_status_is_not_missing() {
        let (_d, layout) = setup(Some("this is [not toml"));
        let c = load_card(&layout, "j", now(), |_| None);
        assert!(matches!(c.status, StatusState::Broken(_)));
        assert!(c.backup.is_none());
    }

    /// 失敗代表 D: 沒接上的排程失敗在卡片上看不到原因。
    #[test]
    fn failure_reason_prefers_error_then_log() {
        let (_d, layout) = setup(Some(
            r#"
[last.backup]
finished = "2026-11-06 03:00:00"
exit-code = -1
error = "以下來源路徑不存在：D:\\x"

[last.check]
finished = "2026-11-06 04:00:00"
exit-code = 1
log = "check.log"
"#,
        ));
        std::fs::write(
            layout.job("j").state_dir().join("check.log"),
            "Error: wrong password\n",
        )
        .unwrap();
        let c = load_card(&layout, "j", now(), |_| None);
        assert_eq!(
            c.backup.unwrap().reason.as_deref(),
            Some("備份來源找不到（磁碟沒接上？）：以下來源路徑不存在：D:\\x")
        );
        assert_eq!(c.maintain.unwrap().reason.as_deref(), Some("repo 密碼錯誤"));
    }

    /// 失敗代表超過上限的 log 被整個讀進面板，或截斷了卻沒有告訴使用者。
    #[test]
    fn failure_detail_shows_only_log_tail() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("big.log");
        std::fs::write(&log, format!("{}\nlast line\n", "x".repeat(4096))).unwrap();
        let f = [Failure { label: "備份".into(), reason: "壞了".into(), log: Some(log.clone()) }];
        let text = failure_detail_capped(&f, 2048);
        assert!(text.contains("只顯示最後 2 KiB"), "{text}");
        assert!(text.ends_with("last line"));
        assert!(text.len() < 2048 + 300, "{}", text.len());
        assert!(!failure_detail_capped(&f, 1 << 20).contains("只顯示最後"));
    }

    /// 失敗代表 log 讀不到時卡片被拖垮，或失敗被顯示成成功。
    #[test]
    fn unreadable_log_falls_back_to_exit_code() {
        let (_d, layout) = setup(Some(
            "[last.backup]\nfinished = \"2026-11-06 03:00:00\"\nexit-code = 3\nlog = \"gone.log\"\n",
        ));
        let c = load_card(&layout, "j", now(), |_| None);
        let b = c.backup.unwrap();
        assert!(!b.ok);
        assert_eq!(b.reason.as_deref(), Some("失敗（exit code 3）"));
    }

    /// 失敗代表時間字串壞掉的紀錄被靜默丟掉。
    #[test]
    fn unparsable_finished_is_broken() {
        let (_d, layout) = setup(Some(
            "[last.backup]\nfinished = \"yesterday\"\nexit-code = 0\n",
        ));
        let c = load_card(&layout, "j", now(), |_| None);
        assert!(matches!(&c.status, StatusState::Broken(m) if m.contains("yesterday")), "{:?}", c.status);
    }

    #[test]
    fn maintain_takes_latest_and_any_failure() {
        let (_d, layout) = setup(Some(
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
        ));
        let c = load_card(&layout, "j", now(), |_| None);
        let m = c.maintain.unwrap();
        assert_eq!(m.finished, datetime(2026, 11, 2, 4, 0, 0, 0));
        assert!(!m.ok);
        assert_eq!(m.reason.as_deref(), Some("prune 壞了"));
    }

    #[test]
    fn seed_stands_in_for_backup() {
        let (_d, layout) = setup(Some(
            "[last.seed]\nfinished = \"2026-11-05 03:00:00\"\nexit-code = 0\n",
        ));
        let c = load_card(&layout, "j", now(), |_| None);
        assert!(c.backup_is_seed);
        assert!(c.backup.unwrap().ok);
    }

    /// 失敗代表從沒跑過排程的 job 被誤報逾期，或真的沒跑的不報，
    /// 或逾期時「下次備份」顯示成已經過去的時刻。
    #[test]
    fn overdue_only_when_scheduled() {
        let (_d, layout) = setup(Some(
            "[last.backup]\nfinished = \"2026-11-01 03:10:00\"\nexit-code = 0\n",
        ));
        let c = load_card(&layout, "j", now(), |_| Some(true));
        assert_eq!(c.overdue_since, Some(datetime(2026, 11, 2, 3, 0, 0, 0)));
        assert_eq!(c.schedule, ScheduleState::Next(datetime(2026, 11, 7, 3, 0, 0, 0)));
        let c = load_card(&layout, "j", now(), |_| Some(false));
        assert_eq!(c.overdue_since, None);
        assert_eq!(c.schedule, ScheduleState::NotRegistered);
        let c = load_card(&layout, "j", now(), |_| None);
        assert_eq!(c.overdue_since, None);
        assert_eq!(c.schedule, ScheduleState::Unsupported);
    }

    #[test]
    fn broken_helper_toml_still_yields_card() {
        let (_d, layout) = setup(None);
        std::fs::write(layout.job("j").helper_file(), "backup = [").unwrap();
        let c = load_card(&layout, "j", now(), |_| Some(true));
        assert!(c.config_error.is_some());
        assert_eq!(c.name, "j");
        assert_eq!(c.status, StatusState::Missing);
        assert_eq!(c.schedule, ScheduleState::Unknown);
        assert_eq!(c.overdue_since, None);
        let c = load_card(&layout, "j", now(), |_| Some(false));
        assert_eq!(c.schedule, ScheduleState::NotRegistered);
        let c = load_card(&layout, "j", now(), |_| None);
        assert_eq!(c.schedule, ScheduleState::Unsupported);
    }

    #[test]
    fn load_cards_lists_jobs() {
        let (_d, layout) = setup(None);
        let cards = load_cards(&layout, now()).unwrap();
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].name, "j");
    }

    /// 失敗代表卡片的「複製錯誤」或錯誤面板少了 log 位置、log 原文，或 ANSI 色碼沒去掉，
    /// 使用者無法把失敗原因完整貼給別人。
    #[test]
    fn failure_detail_has_log_path_and_contents() {
        let (_d, layout) = setup(Some(
            r#"
[last.backup]
finished = "2026-11-06 03:00:00"
exit-code = -1
error = "來源不見了"

[last.verify]
finished = "2026-11-06 05:00:00"
exit-code = 1
log = "verify.log"
"#,
        ));
        let log = layout.job("j").state_dir().join("verify.log");
        std::fs::write(&log, "\u{1b}[31merror:\u{1b}[0m boom\n").unwrap();
        let c = load_card(&layout, "j", now(), |_| None);
        let f = failures(&c);
        assert_eq!(
            f.iter().map(Failure::line).collect::<Vec<_>>(),
            ["備份：來源不見了", "verify：boom"]
        );
        assert_eq!(
            copy_text("j", &f),
            format!("j\n備份：來源不見了\nverify：boom\nlog：{}", log.display())
        );
        assert_eq!(
            failure_detail(&f),
            format!(
                "備份：來源不見了\n\nverify：boom\nlog：{}\n\nerror: boom",
                log.display()
            )
        );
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
