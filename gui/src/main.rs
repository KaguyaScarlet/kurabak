#![cfg_attr(windows, windows_subsystem = "windows")]

mod applog;
mod model;
mod ui;

use gpui_kit::*;
use rustic_helper::paths::Layout;
use ui::home::{Home, HomeEvent};

struct Shell {
    home: Entity<Home>,
    _events: Subscription,
}

impl Shell {
    fn new(layout: anyhow::Result<Layout>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let home = cx.new(|cx| Home::new(layout, window, cx));
        let events = cx.subscribe(&home, |_, home, ev: &HomeEvent, cx| {
            let (what, job) = match ev {
                HomeEvent::OpenRestore(j) => ("還原檔案", j),
                HomeEvent::Usage(j) => ("空間用量", j),
                HomeEvent::Backup(j) => ("立刻備份", j),
                HomeEvent::Verify(j) => ("verify", j),
            };
            let msg = format!("{job}：{what} 尚未實作");
            applog::line(&msg);
            home.update(cx, |home, cx| home.set_notice(msg, cx));
        });
        Self { home, _events: events }
    }
}

impl Render for Shell {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.home.clone())
    }
}

fn main() {
    rustic_helper::process::hide_child_consoles();
    let layout = Layout::discover();
    if let Ok(l) = &layout {
        applog::init(l);
        applog::line("GUI 啟動");
    }
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::centered(size(px(1100.), px(720.)), cx)),
                titlebar: Some(TitlebarOptions {
                    title: Some("rustic-helper".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| Shell::new(layout, window, cx)))
                .expect("Failed to open window");
        });
}
