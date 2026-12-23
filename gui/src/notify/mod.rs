//! 通知：本程式執行的備份、維護失敗（設計 §3.3），以及第一次關閉主視窗的提示（設計 §3.1）。
//! 失敗通知送往每個已啟用的管道：系統通知一律送，[`telegram`] 有設定才送。

#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(unix, path = "unix.rs")]
mod imp;
#[cfg(target_os = "macos")]
pub mod permission;
pub mod telegram;

use gpui_kit::{App, Task};
use jiff::civil::DateTime;
use kurabak_core::history::{TaskKind, TaskRecord};
use serde::{Deserialize, Serialize};
use smol::channel::Sender;

use crate::applog;
use crate::tray::TRAY_NAME;
use crate::ui::ops::OpKind;
use crate::ui::{Back, Screen};

pub const CLOSE_HINT_TITLE: &str = "Kurabak 仍在背景執行";
pub fn close_hint_body() -> String {
    format!("排程將照常執行。如需結束程式，請使用{TRAY_NAME}的「結束」。")
}

/// 與 lib 的 `history::TIME_FORMAT` 相同（lib 未公開）。
const TIME_FORMAT: &str = "%Y-%m-%d %H:%M:%S";

/// 只有備份、維護失敗要通知。回傳該操作寫進歷程的任務種類。
pub fn notified_kind(kind: OpKind) -> Option<TaskKind> {
    match kind {
        OpKind::Backup => Some(TaskKind::Backup),
        OpKind::Maintain => Some(TaskKind::Maintain),
        OpKind::Init
        | OpKind::Verify
        | OpKind::Usage
        | OpKind::Adopt
        | OpKind::Remove
        | OpKind::Export => None,
    }
}

/// `started >= since` 的 `kind` 任務中最晚的一筆。`since` 是 `OpsEvent::Finished` 的作業開始時間。
pub fn failed_task(history: &[TaskRecord], kind: TaskKind, since: DateTime) -> Option<&TaskRecord> {
    // 歷程的開始時間只到秒，作業又可能在同一秒稍早開始，所以 since 捨去秒以下再比。
    let since = since.with().subsec_nanosecond(0).build().ok()?;
    history
        .iter()
        .filter(|r| r.kind == kind)
        .filter_map(|r| {
            let t = DateTime::strptime(TIME_FORMAT, &r.started).ok()?;
            (t >= since).then_some((t, r))
        })
        .max_by_key(|(t, _)| *t)
        .map(|(_, r)| r)
}

/// 通知的標題與內文。內文是白話原因，沒有就用錯誤的第一行。
pub fn failure_toast(
    job: &str,
    kind: OpKind,
    rec: Option<&TaskRecord>,
    err: &str,
) -> (String, String) {
    let first = |s: &str| s.lines().next().unwrap_or_default().to_string();
    let body = match rec {
        Some(TaskRecord {
            reason: Some(r), ..
        }) => r.clone(),
        Some(TaskRecord { error: Some(e), .. }) => first(e),
        _ => first(err),
    };
    (format!("{job} {}失敗", kind.label()), body)
}

/// 點擊通知後開啟的畫面。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Target {
    /// 執行紀錄頁，選取 `task`（[`TaskRecord::id`]）。
    Task {
        job: String,
        task: String,
    },
    Overview,
    /// 只叫出主視窗，不切換畫面。
    Window,
}

impl Target {
    /// 要切換到的畫面；None 為停留在目前的畫面。
    pub fn screen(self) -> Option<Screen> {
        match self {
            Self::Task { job, task } => Some(Screen::Tasks {
                job: Some(job),
                select: Some(task),
                back: Back::Overview,
            }),
            Self::Overview => Some(Screen::Overview),
            Self::Window => None,
        }
    }
}

/// 程式啟動時呼叫一次，早於任何通知。
pub fn install(clicks: Sender<Target>, cx: &mut App) {
    imp::install(clicks, cx);
}

/// 顯示系統通知；確定沒有顯示時為 Err，由呼叫端記錄。
/// `on_click` 為 None 時，點擊在 Windows 上沒有動作，在 macOS 上只叫出主視窗。
pub fn show(
    title: &str,
    body: &str,
    on_click: Option<(Target, Sender<Target>)>,
    cx: &mut App,
) -> Task<anyhow::Result<()>> {
    imp::show(title, body, on_click, cx)
}

/// 可能在別的執行緒上呼叫，經 channel 回到 gpui。
fn clicked(target: Target, clicks: &Sender<Target>) {
    if clicks.try_send(target).is_err() {
        applog::line("點擊通知：程式正在結束，不開啟視窗");
    }
}

/// macOS 通知的識別字，兼存點擊的目標：通知留在通知中心，點擊時程式可能已重新啟動。
#[derive(Serialize, Deserialize)]
struct Tag {
    target: Target,
    unique: String,
}

#[cfg_attr(windows, allow(dead_code))] // 只有 unix 使用；測試涵蓋所有平台
fn encode_tag(target: &Target, unique: &str) -> String {
    let tag = Tag {
        target: target.clone(),
        unique: unique.to_owned(),
    };
    serde_json::to_string(&tag).expect("Tag 只含字串，必可序列化")
}

/// 無法解析時開啟總覽。
#[cfg_attr(windows, allow(dead_code))] // 只有 unix 使用；測試涵蓋所有平台
fn decode_tag(tag: &str) -> Target {
    serde_json::from_str::<Tag>(tag).map_or(Target::Overview, |t| t.target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::datetime;
    use kurabak_core::history::TaskResult;

    /// 失敗代表關閉視窗的提示指向本平台不存在的圖示位置。
    #[::core::prelude::v1::test]
    fn close_hint_names_platform_tray() {
        assert!(close_hint_body().contains(crate::tray::TRAY_NAME));
    }

    fn rec(kind: TaskKind, started: &str, reason: Option<&str>, error: Option<&str>) -> TaskRecord {
        TaskRecord {
            id: format!("{}-{started}", kind.as_str()),
            kind,
            started: started.into(),
            finished: started.into(),
            result: TaskResult::Failed,
            reason: reason.map(Into::into),
            error: error.map(Into::into),
            log: "logs/x.log".into(),
            manual: false,
            added: None,
            snapshot: None,
            summary: None,
            retries: None,
        }
    }

    /// 失敗代表點通知打開的不是失敗的那一次，或通知內文沒有白話原因。
    #[::core::prelude::v1::test]
    fn failure_toast_picks_this_run() {
        let quota = "Google Drive 儲存空間已滿";
        let history = vec![
            rec(TaskKind::Backup, "2026-11-10 10:00:00", Some("舊的"), None),
            rec(
                TaskKind::Backup,
                "2026-11-10 14:00:00",
                Some(quota),
                Some("rustic 結束碼 1\n細節"),
            ),
            rec(TaskKind::Maintain, "2026-11-10 14:30:00", None, None),
        ];
        let got = failed_task(
            &history,
            TaskKind::Backup,
            datetime(2026, 11, 10, 13, 59, 0, 0),
        )
        .unwrap();
        assert_eq!(got.started, "2026-11-10 14:00:00");
        assert_eq!(
            failure_toast("photos", OpKind::Backup, Some(got), "x"),
            ("photos 備份失敗".to_string(), quota.to_string())
        );

        // 歷程的開始時間只到秒；作業在同一秒稍早開始時仍要找到它。
        let got = failed_task(
            &history,
            TaskKind::Backup,
            datetime(2026, 11, 10, 14, 0, 0, 700_000_000),
        );
        assert_eq!(got.map(|r| r.started.as_str()), Some("2026-11-10 14:00:00"));
        // 作業開始後沒有寫進歷程（例如任務 log 建立失敗）
        assert!(
            failed_task(
                &history,
                TaskKind::Backup,
                datetime(2026, 11, 10, 14, 0, 1, 0)
            )
            .is_none()
        );

        let no_reason = rec(
            TaskKind::Maintain,
            "2026-11-10 14:30:00",
            None,
            Some("repo 已上鎖\n細節"),
        );
        assert_eq!(
            failure_toast("photos", OpKind::Maintain, Some(&no_reason), "x"),
            ("photos 維護失敗".to_string(), "repo 已上鎖".to_string())
        );
        assert_eq!(
            failure_toast(
                "photos",
                OpKind::Backup,
                None,
                "無法建立執行緒：oops\n第二行"
            ),
            (
                "photos 備份失敗".to_string(),
                "無法建立執行緒：oops".to_string()
            )
        );
    }

    /// 失敗代表點擊通知開啟的不是該次執行，或同一任務連續失敗時後一則取代前一則
    /// （macOS 以 tag 辨識通知，相同即取代）。
    #[::core::prelude::v1::test]
    fn tag_round_trips_and_is_unique_per_notification() {
        let task = Target::Task {
            job: "d-drive".into(),
            task: "backup-20261223-140000".into(),
        };
        for t in [task, Target::Overview, Target::Window] {
            assert_eq!(decode_tag(&encode_tag(&t, "a")), t);
            assert_ne!(encode_tag(&t, "a"), encode_tag(&t, "b"));
        }
    }

    /// 失敗代表點擊「仍在背景執行」時切換畫面，填寫到一半的精靈因此消失。
    #[::core::prelude::v1::test]
    fn window_target_keeps_current_screen() {
        assert_eq!(Target::Window.screen(), None);
        assert_eq!(Target::Overview.screen(), Some(Screen::Overview));
    }

    /// 失敗代表點擊其他版本留在通知中心的通知時，程式中止或沒有反應。
    #[::core::prelude::v1::test]
    fn unknown_tag_opens_overview() {
        for tag in [
            "",
            "d-drive",
            "{}",
            r#"{"target":{"Job":"x"},"unique":"1"}"#,
        ] {
            assert_eq!(decode_tag(tag), Target::Overview, "{tag}");
        }
    }

    /// 失敗代表 init、verify 等失敗也會發通知，或備份、維護失敗不通知。
    #[::core::prelude::v1::test]
    fn only_backup_and_maintain_notify() {
        assert_eq!(notified_kind(OpKind::Backup), Some(TaskKind::Backup));
        assert_eq!(notified_kind(OpKind::Maintain), Some(TaskKind::Maintain));
        assert_eq!(notified_kind(OpKind::Init), None);
        assert_eq!(notified_kind(OpKind::Verify), None);
        assert_eq!(notified_kind(OpKind::Usage), None);
        assert_eq!(notified_kind(OpKind::Adopt), None);
        assert_eq!(notified_kind(OpKind::Remove), None);
        assert_eq!(notified_kind(OpKind::Export), None);
    }
}
