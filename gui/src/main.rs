#![cfg_attr(windows, windows_subsystem = "windows")]

mod model;
mod ui;

use gpui_kit::component::*;
use gpui_kit::*;
use rustic_helper::paths::Layout;

struct Home {
    jobs: SharedString,
}

impl Home {
    fn new() -> Self {
        let jobs = match Layout::discover().and_then(|layout| layout.job_names()) {
            Ok(names) => names.join("\n"),
            Err(e) => format!("{e:#}"),
        };
        Self { jobs: jobs.into() }
    }
}

impl Render for Home {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .p_4()
            .gap_2()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.jobs.clone())
    }
}

fn main() {
    rustic_helper::process::hide_child_consoles();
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
            gpui_kit::open_window(options, cx, |_, cx| cx.new(|_| Home::new()))
                .expect("Failed to open window");
        });
}
