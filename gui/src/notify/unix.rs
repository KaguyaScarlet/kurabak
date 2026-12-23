use gpui_kit::{App, SystemNotification};
use smol::channel::Sender;

use super::Target;
use crate::applog;

pub fn install(clicks: Sender<Target>, cx: &mut App) {
    cx.on_system_notification_response(move |r, _| {
        super::clicked(super::decode_tag(&r.tag), &clicks)
    });
}

pub fn show(
    title: &str,
    body: &str,
    on_click: Option<(Target, Sender<Target>)>,
    cx: &mut App,
) -> anyhow::Result<()> {
    applog::line(&format!("通知（此平台不顯示）：{title}：{body}"));
    let target = on_click.map_or(Target::Overview, |(target, _)| target);
    let unique = jiff::Timestamp::now().as_nanosecond().to_string();
    cx.show_system_notification(SystemNotification {
        tag: super::encode_tag(&target, &unique).into(),
        title: title.to_owned().into(),
        body: body.to_owned().into(),
        actions: vec![],
    });
    Ok(())
}
