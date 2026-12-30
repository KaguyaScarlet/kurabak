//! 任務頁的資料：「排程與設定」各欄的文字與最近執行。

use jiff::civil::DateTime;
use kurabak_core::paths::Layout;
use kurabak_core::verbs::load_profile;
use kurabak_core::verbs::portable::ExportSource;

use super::overview::{JobRow, load_row, month_day};
use super::query::{RepoUsage, human_size};
use super::tasks::{TaskItem, load_job_items};

/// 最近任務的筆數。
pub const RECENT: usize = 10;

/// 「排程與設定」中來自 rustic profile 的欄位。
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
                sources: if sources.is_empty() {
                    "未設定".to_string()
                } else {
                    sources.join("、")
                },
                repository: p.repository().unwrap_or("未設定").to_string(),
                keep: keep_text(&p.keep_rules()),
                bwlimit: p.env("RCLONE_BWLIMIT").unwrap_or("無").to_string(),
            }
        })
        .map_err(|e| format!("{e:#}"));
    JobPage {
        row,
        recent,
        settings,
        task_errors,
    }
}

/// `[forget]` 的 `keep-*`（[`kurabak_core::profile::Profile::keep_rules`]）轉成畫面用字，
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
    if parts.is_empty() {
        "未設定".to_string()
    } else {
        parts.join("、")
    }
}

/// 「排程與設定」的「空間用量」。
#[derive(Debug, Clone, PartialEq)]
pub enum UsageText {
    NotQueried,
    Querying,
    Done(String),
    /// 錯誤全文
    Failed(String),
}

/// `querying`：此 job 的空間用量查詢正在執行。`result` 是 [`crate::ui::ops::OpsState::usage`]。
pub fn usage_text(
    querying: bool,
    result: Option<&Result<(RepoUsage, DateTime), String>>,
) -> UsageText {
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

/// job 頁「離線保存」一列的文字。`exported` 是 [`JobRow::exported`]。
pub fn export_text(exported: Option<&(String, ExportSource)>) -> String {
    let Some((at, src)) = exported else {
        return "尚未離線保存".to_string();
    };
    let from = match src {
        ExportSource::Export => "",
        ExportSource::Import => "（匯入）",
        ExportSource::Marked => "（手動標記）",
    };
    format!("上次離線保存：{at}{from}")
}

/// 移除對話框的確認：輸入完全等於 job 名稱才能按。
pub fn remove_confirmed(name: &str, typed: &str) -> bool {
    !name.is_empty() && typed == name
}

/// 最近任務列的時間：今天 → `今天 14:40`；其他 → `11/7 03:00`。
pub fn recent_when(t: DateTime, now: DateTime) -> String {
    let day = if t.date() == now.date() {
        "今天".to_string()
    } else if now.date().tomorrow().is_ok_and(|d| t.date() == d) {
        "明天".to_string()
    } else {
        month_day(t.date())
    };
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
        assert_eq!(
            keep_text(&rules),
            "最近 3、每小時 24、每日 14、每週 8、每月 12、每年 5"
        );
        assert_eq!(keep_text(&rules[2..5]), "每日 14、每週 8、每月 12");
        assert_eq!(keep_text(&[]), "未設定");
    }

    /// 失敗代表空間用量欄在未查詢、查詢中、完成、失敗四種情況的顯示不對，
    /// 或查詢中仍顯示上一次的結果。
    #[::core::prelude::v1::test]
    fn usage_states() {
        let at = datetime(2026, 11, 10, 14, 42, 0, 0);
        let ok = Ok((
            RepoUsage {
                bytes: 2 * 1024 * 1024 * 1024 * 1024,
                snapshots: 45,
            },
            at,
        ));
        assert_eq!(usage_text(false, None), UsageText::NotQueried);
        assert_eq!(usage_text(true, Some(&ok)), UsageText::Querying);
        assert_eq!(
            usage_text(false, Some(&ok)),
            UsageText::Done("2.0 TB，45 個快照（14:42 查詢）".into())
        );
        let err = Err("無法連線\n詳細".to_string());
        assert_eq!(
            usage_text(false, Some(&err)),
            UsageText::Failed("無法連線\n詳細".into())
        );
    }

    /// 失敗代表離線保存列沒區分「從沒保存」與各種來源，或匯入、手動標記被說成是 export。
    #[::core::prelude::v1::test]
    fn export_row_text() {
        let at = "2026-11-13 10:00:00".to_string();
        assert_eq!(export_text(None), "尚未離線保存");
        assert_eq!(
            export_text(Some(&(at.clone(), ExportSource::Export))),
            "上次離線保存：2026-11-13 10:00:00"
        );
        assert_eq!(
            export_text(Some(&(at.clone(), ExportSource::Import))),
            "上次離線保存：2026-11-13 10:00:00（匯入）"
        );
        assert_eq!(
            export_text(Some(&(at, ExportSource::Marked))),
            "上次離線保存：2026-11-13 10:00:00（手動標記）"
        );
    }

    /// 失敗代表移除可以在沒打對名稱時執行（例如前後多空白、大小寫不同）。
    #[::core::prelude::v1::test]
    fn remove_needs_exact_name() {
        assert!(remove_confirmed("d-drive", "d-drive"));
        assert!(!remove_confirmed("d-drive", "d-drive "));
        assert!(!remove_confirmed("d-drive", "D-drive"));
        assert!(!remove_confirmed("d-drive", ""));
    }

    /// 失敗代表最近執行、下次備份的時間沒有區分今天、明天與其他日期。
    #[::core::prelude::v1::test]
    fn recent_time_text() {
        let now = datetime(2026, 11, 10, 15, 0, 0, 0);
        assert_eq!(
            recent_when(datetime(2026, 11, 10, 14, 40, 0, 0), now),
            "今天 14:40"
        );
        assert_eq!(
            recent_when(datetime(2026, 11, 11, 2, 0, 0, 0), now),
            "明天 02:00"
        );
        assert_eq!(
            recent_when(datetime(2026, 11, 7, 3, 0, 0, 0), now),
            "11/7 03:00"
        );
    }
}
