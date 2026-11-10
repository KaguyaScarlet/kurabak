//! job 頁（設計 §5.5）的資料：概況各欄的文字與最近任務。

use jiff::civil::DateTime;
use rustic_helper::paths::Layout;
use rustic_helper::verbs::load_profile;

use super::overview::{JobRow, Line, ScheduleState, Tone, load_row, month_day};
use super::query::{RepoUsage, human_size};
use super::tasks::{TaskItem, load_job_items};

/// 最近任務的筆數。
pub const RECENT: usize = 10;

/// 概況中來自 rustic profile 的欄位。
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub sources: String,
    pub repository: String,
    pub keep: String,
    pub bwlimit: String,
}

pub struct JobPage {
    pub row: JobRow,
    /// 執行中在前，其餘新到舊，最多 [`RECENT`] 筆。
    pub recent: Vec<TaskItem>,
    /// 讀不到 rustic profile 時是錯誤全文。
    pub settings: Result<Settings, String>,
    /// 讀取任務時的錯誤，每項一句。
    pub task_errors: Vec<String>,
}

/// 讀一個 job 的本機狀態與設定。不連遠端。
pub fn load_page(layout: &Layout, name: &str, now: DateTime) -> JobPage {
    let row = load_row(layout, name, now);
    let (mut recent, task_errors) = load_job_items(layout, name);
    recent.truncate(RECENT);
    let settings = load_profile(layout, name)
        .map(|p| {
            let sources = p.sources();
            Settings {
                sources: if sources.is_empty() { "未設定".to_string() } else { sources.join("、") },
                repository: p.repository().unwrap_or("未設定").to_string(),
                keep: keep_text(&p.keep_rules()),
                bwlimit: p.env("RCLONE_BWLIMIT").unwrap_or("無").to_string(),
            }
        })
        .map_err(|e| format!("{e:#}"));
    JobPage { row, recent, settings, task_errors }
}

/// `[forget]` 的 `keep-*`（[`rustic_helper::profile::Profile::keep_rules`]）轉成畫面用字，
/// 例如 `每日 14、每週 8、每月 12`。沒有設定任何一項時為 `未設定`。
pub fn keep_text(rules: &[(String, i64)]) -> String {
    let parts: Vec<String> = rules
        .iter()
        .map(|(k, n)| {
            let label = match k.as_str() {
                "keep-last" => "最近",
                "keep-hourly" => "每小時",
                "keep-daily" => "每日",
                "keep-weekly" => "每週",
                "keep-monthly" => "每月",
                "keep-yearly" => "每年",
                other => other,
            };
            format!("{label} {n}")
        })
        .collect();
    if parts.is_empty() { "未設定".to_string() } else { parts.join("、") }
}

/// 排程的下一次時刻，例如 `下次 11/10 03:00`；未註冊或無法判定時為 `None`。
pub fn next_text(state: &ScheduleState) -> Option<String> {
    match state {
        ScheduleState::Next(t) => Some(format!("下次 {} {}", month_day(t.date()), t.strftime("%H:%M"))),
        _ => None,
    }
}

fn sched_word(state: &ScheduleState) -> (Tone, &'static str) {
    match state {
        ScheduleState::Next(_) => (Tone::Ok, "已註冊"),
        ScheduleState::NotRegistered => (Tone::Warn, "未註冊"),
        ScheduleState::Unknown => (Tone::Warn, "已註冊，但 helper.toml 無法讀取"),
        ScheduleState::Unsupported => (Tone::Muted, "此平台不支援排程"),
    }
}

/// 概況的「排程狀態」。備份與維護排程相同時只寫一次，不同時分開寫，例如 `備份：已註冊；維護：未註冊`。
pub fn sched_status(backup: &ScheduleState, maint: &ScheduleState) -> Line {
    let (bt, bw) = sched_word(backup);
    let (mt, mw) = sched_word(maint);
    if bw == mw {
        return Line { tone: bt, text: bw.to_string() };
    }
    let tone = if bt == Tone::Warn || mt == Tone::Warn { Tone::Warn } else { Tone::Muted };
    Line { tone, text: format!("備份：{bw}；維護：{mw}") }
}

/// 概況的「空間用量」。
#[derive(Debug, Clone, PartialEq)]
pub enum UsageText {
    NotQueried,
    Querying,
    Done(String),
    /// 錯誤全文
    Failed(String),
}

/// `querying`：此 job 的空間用量查詢正在執行。`result` 是 [`crate::ui::ops::OpsState::usage`]。
pub fn usage_text(querying: bool, result: Option<&Result<(RepoUsage, DateTime), String>>) -> UsageText {
    if querying {
        return UsageText::Querying;
    }
    match result {
        None => UsageText::NotQueried,
        Some(Ok((u, at))) => UsageText::Done(format!(
            "{}，{} 個快照（{} 查詢）",
            human_size(u.bytes),
            u.snapshots,
            at.strftime("%H:%M")
        )),
        Some(Err(e)) => UsageText::Failed(e.clone()),
    }
}

/// 最近任務列的時間：今天 → `今天 14:40`；其他 → `11/7 03:00`。
pub fn recent_when(t: DateTime, now: DateTime) -> String {
    let day = if t.date() == now.date() { "今天".to_string() } else { month_day(t.date()) };
    format!("{day} {}", t.strftime("%H:%M"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::datetime;

    /// 失敗代表保留策略的中文標籤對錯、順序被打亂，或沒設定時留白。
    #[::core::prelude::v1::test]
    fn keep_rules_text() {
        let rules: Vec<(String, i64)> = [
            ("keep-last", 3),
            ("keep-hourly", 24),
            ("keep-daily", 14),
            ("keep-weekly", 8),
            ("keep-monthly", 12),
            ("keep-yearly", 5),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        assert_eq!(keep_text(&rules), "最近 3、每小時 24、每日 14、每週 8、每月 12、每年 5");
        assert_eq!(keep_text(&rules[2..5]), "每日 14、每週 8、每月 12");
        assert_eq!(keep_text(&[]), "未設定");
    }

    /// 失敗代表排程狀態的字句不符設計 §5.5、備份與維護不同時只顯示其中一個，
    /// 或未註冊沒有以警告色標出。
    #[::core::prelude::v1::test]
    fn schedule_status_text() {
        let next = ScheduleState::Next(datetime(2026, 11, 10, 3, 0, 0, 0));
        let line = |b, m| sched_status(b, m);
        assert_eq!(line(&next, &next), Line { tone: Tone::Ok, text: "已註冊".into() });
        assert_eq!(
            line(&ScheduleState::NotRegistered, &ScheduleState::NotRegistered),
            Line { tone: Tone::Warn, text: "未註冊".into() }
        );
        assert_eq!(
            line(&ScheduleState::Unsupported, &ScheduleState::Unsupported),
            Line { tone: Tone::Muted, text: "此平台不支援排程".into() }
        );
        assert_eq!(
            line(&ScheduleState::Unknown, &ScheduleState::Unknown).text,
            "已註冊，但 helper.toml 無法讀取"
        );
        assert_eq!(
            line(&next, &ScheduleState::NotRegistered),
            Line { tone: Tone::Warn, text: "備份：已註冊；維護：未註冊".into() }
        );
        assert_eq!(next_text(&next).as_deref(), Some("下次 11/10 03:00"));
        assert_eq!(next_text(&ScheduleState::NotRegistered), None);
    }

    /// 失敗代表空間用量欄在未查詢、查詢中、完成、失敗四種情況的顯示不對，
    /// 或查詢中仍顯示上一次的結果。
    #[::core::prelude::v1::test]
    fn usage_states() {
        let at = datetime(2026, 11, 10, 14, 42, 0, 0);
        let ok = Ok((RepoUsage { bytes: 2 * 1024 * 1024 * 1024 * 1024, snapshots: 45 }, at));
        assert_eq!(usage_text(false, None), UsageText::NotQueried);
        assert_eq!(usage_text(true, Some(&ok)), UsageText::Querying);
        assert_eq!(usage_text(false, Some(&ok)), UsageText::Done("2.0 TB，45 個快照（14:42 查詢）".into()));
        let err = Err("無法連線\n詳細".to_string());
        assert_eq!(usage_text(false, Some(&err)), UsageText::Failed("無法連線\n詳細".into()));
    }

    /// 失敗代表最近任務列的時間沒有區分今天與其他日期。
    #[::core::prelude::v1::test]
    fn recent_time_text() {
        let now = datetime(2026, 11, 10, 15, 0, 0, 0);
        assert_eq!(recent_when(datetime(2026, 11, 10, 14, 40, 0, 0), now), "今天 14:40");
        assert_eq!(recent_when(datetime(2026, 11, 7, 3, 0, 0, 0), now), "11/7 03:00");
    }
}
