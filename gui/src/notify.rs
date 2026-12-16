//! 通知：本程式執行的備份、維護失敗（設計 §3.3），以及第一次關閉主視窗的提示（設計 §3.1）。
//! 失敗通知送往每個已啟用的管道：Windows 通知一律送，[`telegram`] 有設定才送。

pub mod telegram;

use jiff::civil::DateTime;
use kurabak_core::history::{TaskKind, TaskRecord};

use crate::tray::TRAY_NAME;
use crate::ui::ops::OpKind;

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

/// 顯示通知。`on_click` 在通知被點擊時呼叫，可能在別的執行緒上，不得直接操作 gpui。
/// 非 Windows 平台只寫 `gui.log`。
pub fn show(
    title: &str,
    body: &str,
    on_click: Option<Box<dyn FnOnce() + Send>>,
) -> anyhow::Result<()> {
    win::show(title, body, on_click)
}

#[cfg(not(windows))]
mod win {
    pub fn show(
        title: &str,
        body: &str,
        _on_click: Option<Box<dyn FnOnce() + Send>>,
    ) -> anyhow::Result<()> {
        crate::applog::line(&format!("通知（此平台不顯示）：{title}：{body}"));
        Ok(())
    }
}

#[cfg(windows)]
mod win {
    use std::sync::Mutex;

    use anyhow::Context as _;
    use tauri_winrt_notification::Toast;
    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_SET_VALUE};

    use crate::applog;

    /// 未封裝（unpackaged）的 exe 沒有 AUMID；在 HKCU 註冊後通知的來源顯示為 `DISPLAY_NAME`。
    const APP_ID: &str = "kurabak";
    const DISPLAY_NAME: &str = "Kurabak";

    fn register() -> std::io::Result<()> {
        let path = format!(r"Software\Classes\AppUserModelId\{APP_ID}");
        let (key, _) =
            RegKey::predef(HKEY_CURRENT_USER).create_subkey_with_flags(path, KEY_SET_VALUE)?;
        key.set_value("DisplayName", &DISPLAY_NAME)
    }

    pub fn show(
        title: &str,
        body: &str,
        on_click: Option<Box<dyn FnOnce() + Send>>,
    ) -> anyhow::Result<()> {
        let app_id = match register() {
            Ok(()) => APP_ID,
            Err(e) => {
                applog::line(&format!(
                    "通知：無法註冊 App ID，改用 PowerShell 的 App ID：{e}"
                ));
                Toast::POWERSHELL_APP_ID
            }
        };
        let mut toast = Toast::new(app_id).title(title).text1(body);
        if let Some(f) = on_click {
            // on_activated 要求 Fn，回呼只需執行一次。
            let f = Mutex::new(Some(f));
            toast = toast.on_activated(move |_| {
                let f = f.lock().ok().and_then(|mut g| g.take());
                if let Some(f) = f {
                    f();
                }
                Ok(())
            });
        }
        toast.show().context("顯示 Windows 通知失敗")
    }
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
