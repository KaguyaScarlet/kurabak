//! 設定頁的「完整磁碟取用權限」區塊（僅 macOS）。

use gpui_kit::component::button::*;
use gpui_kit::component::*;
use gpui_kit::*;

use crate::disk_access::{self, SETTINGS_URL};

pub fn disk_access_section(cx: &App) -> Div {
    let theme = cx.theme();
    let (status, color) = match disk_access::granted() {
        Some(true) => ("已授權", theme.foreground),
        Some(false) => ("尚未授權", theme.warning),
        None => ("無法判斷", theme.muted_foreground),
    };
    v_flex()
        .gap_2()
        .pt_3()
        .border_t_1()
        .border_color(theme.border)
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child("完整磁碟取用權限"),
        )
        .child(
            h_flex()
                .gap_3()
                .items_center()
                .child(div().text_color(color).child(status))
                .child(
                    Button::new("disk-access-open")
                        .small()
                        .label("開啟系統設定")
                        .on_click(|_, _, cx| cx.open_url(SETTINGS_URL)),
                ),
        )
        .child(div().text_color(theme.muted_foreground).child(
            "備份「文件」「桌面」或外接磁碟等受保護位置時需要此權限。請在清單中加入 Kurabak；若從終端機啟動，則加入該終端機程式。授權後需要重新啟動該程式。",
        ))
}
