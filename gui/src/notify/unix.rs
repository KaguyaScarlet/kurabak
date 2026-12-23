use gpui_kit::{App, AppContext as _, SystemNotification, Task};
use smol::channel::Sender;

use super::Target;

pub fn install(clicks: Sender<Target>, cx: &mut App) {
    cx.on_system_notification_response(move |r, _| {
        super::clicked(super::decode_tag(&r.tag), &clicks)
    });
}

/// 沒有權限時系統不顯示通知，gpui 也不回報，所以另外查詢權限。
pub fn show(
    title: &str,
    body: &str,
    on_click: Option<(Target, Sender<Target>)>,
    cx: &mut App,
) -> Task<anyhow::Result<()>> {
    let target = on_click.map_or(Target::Window, |(target, _)| target);
    let unique = jiff::Timestamp::now().as_nanosecond().to_string();
    cx.show_system_notification(SystemNotification {
        tag: super::encode_tag(&target, &unique).into(),
        title: title.to_owned().into(),
        body: body.to_owned().into(),
        actions: vec![],
    });
    #[cfg(target_os = "macos")]
    return cx.background_spawn(async { super::permission::status().ensure_shown() });
    #[cfg(not(target_os = "macos"))]
    Task::ready(Ok(()))
}
