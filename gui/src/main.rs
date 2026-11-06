#![cfg_attr(windows, windows_subsystem = "windows")]

mod applog;
mod model;
mod ui;

use gpui_kit::*;
use rustic_helper::paths::Layout;
use ui::home::{Home, HomeEvent};
use ui::restore::{RestoreEvent, RestoreView};

struct Shell {
    layout: Option<Layout>,
    home: Entity<Home>,
    restore: Option<(Entity<RestoreView>, Subscription)>,
    _events: Subscription,
}

impl Shell {
    fn new(layout: anyhow::Result<Layout>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let kept = layout.as_ref().ok().cloned();
        let home = cx.new(|cx| Home::new(layout, window, cx));
        let events = cx.subscribe_in(&home, window, |this, home, ev: &HomeEvent, window, cx| {
            let (what, job) = match ev {
                HomeEvent::OpenRestore(j) => return this.open_restore(j.clone(), window, cx),
                HomeEvent::Usage(j) => ("空間用量", j),
                HomeEvent::Backup(j) => ("立刻備份", j),
                HomeEvent::Verify(j) => ("verify", j),
            };
            let msg = format!("{job}：{what} 尚未實作");
            applog::line(&msg);
            home.update(cx, |home, cx| home.set_notice(msg, cx));
        });
        Self {
            layout: kept,
            home,
            restore: None,
            _events: events,
        }
    }

    fn open_restore(&mut self, job: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(layout) = self.layout.clone() else {
            return;
        };
        applog::line(&format!("{job}：開啟還原畫面"));
        let view = cx.new(|cx| RestoreView::new(layout, job, window, cx));
        let sub = cx.subscribe(&view, |this, _, ev: &RestoreEvent, cx| match ev {
            RestoreEvent::Back => {
                this.restore = None;
                this.home.update(cx, |home, cx| home.refresh(cx));
                cx.notify();
            }
        });
        self.restore = Some((view, sub));
        cx.notify();
    }
}

impl Render for Shell {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let view: AnyView = match &self.restore {
            Some((v, _)) => v.clone().into(),
            None => self.home.clone().into(),
        };
        div().size_full().child(view)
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
