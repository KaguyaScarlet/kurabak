//! 設定頁的「通知」區塊（僅 macOS）。

use gpui_kit::component::button::*;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::notify::permission::Permission;

/// 狀態文字與說明；`None` 為查詢中。
fn texts(p: Option<Permission>) -> (&'static str, &'static str) {
    let shown = "備份或維護失敗時顯示通知。";
    let not_shown = "備份或維護失敗時將不會顯示通知。請於系統設定允許 Kurabak 傳送通知。";
    match p {
        None => ("查詢中…", shown),
        Some(Permission::Allowed) => ("已允許", shown),
        Some(Permission::Denied) => ("未允許", not_shown),
        Some(Permission::Undecided) => ("尚未決定", not_shown),
        Some(Permission::Rejected) => (
            "無法使用",
            "系統不允許此程式傳送通知。請確認 Kurabak 位於「應用程式」資料夾，並重新開啟。",
        ),
        Some(Permission::NoBundle) => ("無法使用", "從原始碼執行時無法顯示通知。"),
        Some(Permission::Unknown) => (
            "無法判斷",
            "系統沒有回應。請於系統設定確認 Kurabak 已獲准傳送通知。",
        ),
    }
}

pub fn notify_permission_section(
    p: Option<Permission>,
    on_open: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Div {
    let theme = cx.theme();
    let (status, help) = texts(p);
    let color = match p {
        Some(Permission::Allowed) => theme.foreground,
        None | Some(Permission::NoBundle | Permission::Unknown) => theme.muted_foreground,
        Some(Permission::Denied | Permission::Undecided | Permission::Rejected) => theme.warning,
    };
    v_flex()
        .gap_2()
        .pt_3()
        .border_t_1()
        .border_color(theme.border)
        .child(div().font_weight(FontWeight::SEMIBOLD).child("通知"))
        .child(
            h_flex()
                .gap_3()
                .items_center()
                .child(div().text_color(color).child(status))
                .when(p != Some(Permission::NoBundle), |r| {
                    r.child(
                        Button::new("notify-permission-open")
                            .small()
                            .label("開啟系統設定")
                            .on_click(on_open),
                    )
                }),
        )
        .child(div().text_color(theme.muted_foreground).child(help))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 失敗代表通知不會顯示時，設定頁沒有說明，或已允許時仍要求使用者處理。
    #[::core::prelude::v1::test]
    fn only_allowed_promises_notifications() {
        let help = |p| texts(Some(p)).1;
        assert_eq!(
            texts(Some(Permission::Allowed)),
            ("已允許", "備份或維護失敗時顯示通知。")
        );
        for p in [Permission::Denied, Permission::Undecided] {
            assert!(help(p).contains("請於系統設定允許"), "{p:?}");
        }
        assert!(help(Permission::Rejected).contains("「應用程式」資料夾"));
        assert!(help(Permission::NoBundle).contains("從原始碼執行"));
    }
}
