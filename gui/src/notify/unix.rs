use gpui_kit::{App, SystemNotification};
use smol::channel::Sender;

use super::Target;
use crate::applog;

pub fn install(clicks: Sender<Target>, cx: &mut App) {
    cx.on_system_notification_response(move |r, _| {
        super::clicked(super::decode_tag(&r.tag), &clicks)
    });
}

/// 沒有權限時系統不顯示通知，gpui 也不回報，所以把內容留在 `gui.log`。
#[cfg(target_os = "macos")]
fn log_unless_allowed(title: &str, body: &str) {
    use super::permission::{self, Permission};

    let text = format!("{title}：{body}");
    std::thread::spawn(move || {
        let status = permission::status();
        if status != Permission::Allowed {
            applog::line(&format!("通知未顯示（{}）：{text}", status.label()));
        }
    });
}

pub fn show(
    title: &str,
    body: &str,
    on_click: Option<(Target, Sender<Target>)>,
    cx: &mut App,
) -> anyhow::Result<()> {
    let target = on_click.map_or(Target::Overview, |(target, _)| target);
    let unique = jiff::Timestamp::now().as_nanosecond().to_string();
    cx.show_system_notification(SystemNotification {
        tag: super::encode_tag(&target, &unique).into(),
        title: title.to_owned().into(),
        body: body.to_owned().into(),
        actions: vec![],
    });
    #[cfg(target_os = "macos")]
    log_unless_allowed(title, body);
    Ok(())
}
