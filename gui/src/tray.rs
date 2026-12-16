//! 工作列圖示（Windows 通知區域、macOS 選單列）：左鍵點圖示開啟主視窗，選單有「開啟」「結束」（設計 §3.1）。
//!
//! 必須在 `Application::run` 的回呼內、主執行緒上呼叫 [`install`]：tray-icon 0.24 在 Windows 上
//! 把圖示的隱藏視窗建在呼叫的執行緒、靠該執行緒的訊息迴圈收事件；在 macOS 上要求主執行緒，
//! 且事件迴圈已啟動（tray-icon-0.24.2/src/lib.rs 開頭的 Platform-specific notes）。

use std::io::Cursor;

use anyhow::{Context as _, bail};
use gpui_kit::*;
use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::{app, applog};

/// 畫面文字中本平台圖示的名稱。
#[cfg(windows)]
pub const TRAY_NAME: &str = "工作列圖示";
#[cfg(unix)]
pub const TRAY_NAME: &str = "選單列圖示";

const ICON_PNG: &[u8] = include_bytes!("../assets/tray.png");
const OPEN_ID: &str = "open";
const QUIT_ID: &str = "quit";

/// drop 即從工作列移除圖示。
pub struct Tray {
    _icon: TrayIcon,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Open,
    Quit,
}

/// 只認放開左鍵：Windows 與 macOS 按下、放開各送一次 Click。
fn icon_action(ev: &TrayIconEvent) -> Option<Action> {
    match ev {
        TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } => Some(Action::Open),
        _ => None,
    }
}

fn menu_action(id: &MenuId) -> Option<Action> {
    if id == OPEN_ID {
        Some(Action::Open)
    } else if id == QUIT_ID {
        Some(Action::Quit)
    } else {
        None
    }
}

fn decode_icon(png_bytes: &[u8]) -> anyhow::Result<(Vec<u8>, u32, u32)> {
    let mut reader = png::Decoder::new(Cursor::new(png_bytes)).read_info()?;
    let (color, depth) = reader.output_color_type();
    if (color, depth) != (png::ColorType::Rgba, png::BitDepth::Eight) {
        bail!("圖示須為 8 位元 RGBA，實際為 {color:?} {depth:?}");
    }
    let size = reader.output_buffer_size().context("圖示尺寸過大")?;
    let mut buf = vec![0; size];
    let info = reader.next_frame(&mut buf)?;
    buf.truncate(info.buffer_size());
    Ok((buf, info.width, info.height))
}

/// 建立工作列圖示，並把圖示與選單的事件轉進 GPUI 的前景執行緒。
pub fn install(cx: &mut App) -> anyhow::Result<Tray> {
    let (rgba, w, h) = decode_icon(ICON_PNG).context("無法讀取圖示")?;
    let icon = Icon::from_rgba(rgba, w, h)?;
    let open = MenuItem::with_id(OPEN_ID, "開啟", true, None);
    let quit = MenuItem::with_id(QUIT_ID, "結束", true, None);
    let menu = Menu::with_items(&[&open, &quit])?;
    let tray = TrayIconBuilder::new()
        .with_icon(icon)
        .with_tooltip("Kurabak")
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .build()?;

    // 處理函式須為 Send + Sync，拿不到 App，所以轉成訊息由前景工作處理。
    let (tx, rx) = smol::channel::unbounded::<Action>();
    let send = move |action: Option<Action>| {
        if let Some(a) = action
            && tx.try_send(a).is_err()
        {
            applog::line(&format!("工作列圖示：無法轉送 {a:?}，事件處理已停止"));
        }
    };
    let send_menu = send.clone();
    TrayIconEvent::set_event_handler(Some(move |ev: TrayIconEvent| send(icon_action(&ev))));
    MenuEvent::set_event_handler(Some(move |ev: MenuEvent| send_menu(menu_action(&ev.id))));
    cx.spawn(async move |cx| {
        while let Ok(action) = rx.recv().await {
            match action {
                Action::Open => cx.update(app::show_main_window),
                Action::Quit => {
                    applog::line("工作列選單：結束");
                    cx.update(app::request_quit);
                }
            }
        }
    })
    .detach();
    Ok(Tray { _icon: tray })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tray_icon::dpi::PhysicalPosition;
    use tray_icon::{Rect, TrayIconId};

    fn click(button: MouseButton, button_state: MouseButtonState) -> TrayIconEvent {
        TrayIconEvent::Click {
            id: TrayIconId::new("t"),
            position: PhysicalPosition::new(0., 0.),
            rect: Rect::default(),
            button,
            button_state,
        }
    }

    /// 失敗代表左鍵點圖示不會開啟主視窗、按下與放開各開一次，或右鍵也被當成開啟
    /// （右鍵應只顯示選單）；或選單的「開啟」「結束」對應錯。
    #[::core::prelude::v1::test]
    fn left_click_up_opens_and_menu_items_map() {
        assert_eq!(
            icon_action(&click(MouseButton::Left, MouseButtonState::Up)),
            Some(Action::Open)
        );
        assert_eq!(
            icon_action(&click(MouseButton::Left, MouseButtonState::Down)),
            None
        );
        assert_eq!(
            icon_action(&click(MouseButton::Right, MouseButtonState::Up)),
            None
        );

        assert_eq!(menu_action(&MenuId::new(OPEN_ID)), Some(Action::Open));
        assert_eq!(menu_action(&MenuId::new(QUIT_ID)), Some(Action::Quit));
        assert_eq!(menu_action(&MenuId::new("other")), None);
    }

    /// 失敗代表 assets/tray.png 換成了 tray-icon 無法直接使用的格式（非 8 位元 RGBA）。
    #[::core::prelude::v1::test]
    fn bundled_icon_decodes_to_rgba() {
        let (rgba, w, h) = decode_icon(ICON_PNG).unwrap();
        assert_eq!((w, h), (32, 32));
        assert_eq!(rgba.len(), 32 * 32 * 4);
        Icon::from_rgba(rgba, w, h).unwrap();
    }
}
