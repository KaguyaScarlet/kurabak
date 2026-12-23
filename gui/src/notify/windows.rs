use std::sync::Mutex;

use anyhow::Context as _;
use gpui_kit::{App, Task};
use smol::channel::Sender;
use tauri_winrt_notification::Toast;
use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, KEY_SET_VALUE};

use super::Target;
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

/// 點擊由每則通知自己的回呼處理，見 [`show`]。
pub fn install(_clicks: Sender<Target>, _cx: &mut App) {}

pub fn show(
    title: &str,
    body: &str,
    on_click: Option<(Target, Sender<Target>)>,
    _cx: &mut App,
) -> Task<anyhow::Result<()>> {
    Task::ready(show_toast(title, body, on_click))
}

fn show_toast(
    title: &str,
    body: &str,
    on_click: Option<(Target, Sender<Target>)>,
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
    if let Some(click) = on_click {
        // on_activated 要求 Fn，回呼只需執行一次。
        let click = Mutex::new(Some(click));
        toast = toast.on_activated(move |_| {
            let click = click.lock().ok().and_then(|mut g| g.take());
            if let Some((target, clicks)) = click {
                super::clicked(target, &clicks);
            }
            Ok(())
        });
    }
    toast.show().context("顯示 Windows 通知失敗")
}
