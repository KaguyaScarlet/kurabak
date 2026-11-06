#![cfg_attr(windows, windows_subsystem = "windows")]

mod applog;
mod model;
mod ui;

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::*;
use rustic_helper::paths::Layout;
use ui::actions::OpKind;
use ui::home::{Home, HomeEvent};
use ui::restore::{RestoreEvent, RestoreView};

struct Shell {
    layout: Option<Layout>,
    home: Entity<Home>,
    restore: Option<(Entity<RestoreView>, Subscription)>,
    _events: Subscription,
}

impl Shell {
    /// 首頁的操作，或還原畫面的 dry-run／還原正在進行
    fn busy(&self, cx: &App) -> bool {
        let restoring = self
            .restore
            .as_ref()
            .is_some_and(|(v, _)| v.read(cx).is_restoring());
        close_needs_confirm(self.home.read(cx).ops_running(), restoring)
    }

    fn new(layout: anyhow::Result<Layout>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let kept = layout.as_ref().ok().cloned();
        let home = cx.new(|cx| Home::new(layout, window, cx));
        let events = cx.subscribe_in(&home, window, |this, home, ev: &HomeEvent, window, cx| {
            let (kind, job) = match ev {
                HomeEvent::OpenRestore(j) => return this.open_restore(j.clone(), window, cx),
                HomeEvent::Usage(j) => (OpKind::Usage, j),
                HomeEvent::Backup(j) => (OpKind::Backup, j),
                HomeEvent::Verify(j) => (OpKind::Verify, j),
            };
            home.update(cx, |home, cx| home.start_op(job.clone(), kind, cx));
        });
        confirm_close_when_busy(cx.weak_entity(), window, cx);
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

/// 被中止的操作要寫進 status.toml（lib 在子行程結束後記錄），所以中止後先等它們收尾再結束程式。
const ABORT_WAIT: Duration = Duration::from_secs(5);

/// 有操作執行中時，關閉視窗要先確認（設計 §5.4）。確認後中止所有 rustic 子行程並結束程式：
/// `process::kill_all` 不可復原，之後本程式無法再啟動 rustic，所以不能只關掉視窗。
fn confirm_close_when_busy(shell: WeakEntity<Shell>, window: &mut Window, cx: &mut App) {
    let asking = Rc::new(Cell::new(false));
    let busy = move |cx: &App| shell.upgrade().is_some_and(|s| s.read(cx).busy(cx));
    window.on_window_should_close(cx, move |window, cx| {
        if !busy(cx) {
            // 不算「執行中」的查詢（快照清單、ls）也可能還有 rustic 在跑，Windows 上父行程
            // 結束時它不會跟著結束。關掉唯一的視窗在 Windows 上就是結束程式（gpui
            // QuitMode::Default），所以這裡呼叫不可復原的 kill_all 不會影響之後的操作。
            rustic_helper::process::kill_all();
            return true;
        }
        if asking.replace(true) {
            return false;
        }
        applog::line("關閉視窗：有操作正在執行，詢問是否中斷");
        let answer = window.prompt(
            PromptLevel::Warning,
            "有操作正在執行，關閉會中斷它。",
            None,
            &["中斷並關閉", "取消"],
            cx,
        );
        let (busy, asking) = (busy.clone(), asking.clone());
        cx.spawn(async move |cx| {
            if answer.await != Ok(0) {
                applog::line("使用者取消關閉");
                asking.set(false);
                return;
            }
            applog::line("使用者確認關閉：中止所有 rustic 子行程");
            rustic_helper::process::kill_all();
            let step = Duration::from_millis(100);
            let mut waited = Duration::ZERO;
            while waited < ABORT_WAIT && cx.update(|cx| busy(cx)) {
                cx.background_executor().timer(step).await;
                waited += step;
            }
            if waited >= ABORT_WAIT {
                applog::line("等候被中止的操作收尾逾時，直接結束");
            }
            cx.update(|cx| cx.quit());
        })
        .detach();
        false
    });
}

/// 還原的 dry-run 與 restore 也會啟動 rustic；Windows 上父行程結束時子行程不會跟著結束，
/// 沒確認就關閉會留下繼續寫檔的 rustic（設計 §5.4）。
fn close_needs_confirm(home_running: bool, restoring: bool) -> bool {
    home_running || restoring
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

#[cfg(test)]
mod tests {
    use super::*;

    /// 失敗代表首頁操作或還原進行中時，關閉視窗不會先確認就直接中斷。
    #[::core::prelude::v1::test]
    fn close_confirm_covers_home_ops_and_restore() {
        assert!(!close_needs_confirm(false, false));
        assert!(close_needs_confirm(true, false));
        assert!(close_needs_confirm(false, true));
        assert!(close_needs_confirm(true, true));
    }
}
