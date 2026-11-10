#![cfg_attr(windows, windows_subsystem = "windows")]

mod applog;
mod model;
mod ui;

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::*;
use rustic_helper::paths::Layout;
use ui::job::JobView;
use ui::ops::OpsState;
use ui::overview::Overview;
use ui::restore::{RestoreEvent, RestoreView};
use ui::tasks::TasksView;
use ui::{Back, NavEvent, Screen};

struct Shell {
    layout: Option<Layout>,
    ops: Entity<OpsState>,
    screen: Screen,
    overview: Entity<Overview>,
    /// 還原畫面與它返回鍵回到的畫面
    restore: Option<(Entity<RestoreView>, Back, Subscription)>,
    tasks: Option<(Entity<TasksView>, Subscription)>,
    job: Option<(Entity<JobView>, Subscription)>,
    _events: Subscription,
}

impl Shell {
    /// 有操作執行中，或還原畫面的 dry-run／還原正在進行
    fn busy(&self, cx: &App) -> bool {
        let restoring = self
            .restore
            .as_ref()
            .is_some_and(|(v, _, _)| v.read(cx).is_restoring());
        close_needs_confirm(self.ops.read(cx).any_running(), restoring)
    }

    fn new(layout: anyhow::Result<Layout>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let kept = layout.as_ref().ok().cloned();
        let ops = cx.new(|_| OpsState::new(kept.clone()));
        let overview = cx.new(|cx| Overview::new(layout, ops.clone(), window, cx));
        let events = cx.subscribe_in(&overview, window, |this, _, ev: &NavEvent, window, cx| {
            let NavEvent::Go(screen) = ev;
            this.go(screen.clone(), window, cx);
        });
        confirm_close_when_busy(cx.weak_entity(), window, cx);
        Self {
            layout: kept,
            ops,
            screen: Screen::Overview,
            overview,
            restore: None,
            tasks: None,
            job: None,
            _events: events,
        }
    }

    fn go(&mut self, screen: Screen, window: &mut Window, cx: &mut Context<Self>) {
        match &screen {
            Screen::Restore(job) => {
                let back = match &self.screen {
                    Screen::Job(j) => Back::Job(j.clone()),
                    _ => Back::Overview,
                };
                if !self.open_restore(job.clone(), back, window, cx) {
                    return;
                }
                self.tasks = None;
                self.job = None;
            }
            Screen::Overview => {
                self.restore = None;
                self.tasks = None;
                self.job = None;
                self.overview.update(cx, |o, cx| o.refresh(cx));
            }
            Screen::Job(name) => {
                self.restore = None;
                self.tasks = None;
                self.open_job(name.clone(), window, cx);
            }
            Screen::Tasks { job, select, back } => {
                self.restore = None;
                self.job = None;
                self.open_tasks(job.clone(), select.clone(), back.clone(), window, cx);
            }
        }
        self.screen = screen;
        cx.notify();
    }

    /// 找不到資料目錄時回傳 false，不切換畫面，原因顯示在目前畫面（總覽或 job 頁）的提示列。
    fn open_restore(
        &mut self,
        job: String,
        back: Back,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(layout) = self.layout.clone() else {
            let msg = format!("{job}：找不到資料目錄，無法開啟還原畫面");
            applog::line(&msg);
            match (&back, &self.job) {
                (Back::Job(_), Some((v, _))) => v.update(cx, |j, cx| j.set_notice(msg, cx)),
                _ => self.overview.update(cx, |o, cx| o.set_notice(msg, cx)),
            }
            return false;
        };
        applog::line(&format!("{job}：開啟還原畫面"));
        let view = cx.new(|cx| RestoreView::new(layout, job, window, cx));
        let sub = cx.subscribe_in(&view, window, |this, _, ev: &RestoreEvent, window, cx| match ev {
            RestoreEvent::Back => {
                let Some((_, back, _)) = &this.restore else {
                    return;
                };
                let screen = back.screen();
                this.go(screen, window, cx);
            }
        });
        self.restore = Some((view, back, sub));
        true
    }

    fn open_tasks(
        &mut self,
        job: Option<String>,
        select: Option<String>,
        back: Back,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (layout, ops) = (self.layout.clone(), self.ops.clone());
        let view = cx.new(|cx| TasksView::new(layout, ops, job, select, back, window, cx));
        let sub = cx.subscribe_in(&view, window, |this, _, ev: &NavEvent, window, cx| {
            let NavEvent::Go(screen) = ev;
            this.go(screen.clone(), window, cx);
        });
        self.tasks = Some((view, sub));
    }

    fn open_job(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let (layout, ops) = (self.layout.clone(), self.ops.clone());
        let view = cx.new(|cx| JobView::new(layout, name, ops, window, cx));
        let sub = cx.subscribe_in(&view, window, |this, _, ev: &NavEvent, window, cx| {
            let NavEvent::Go(screen) = ev;
            this.go(screen.clone(), window, cx);
        });
        self.job = Some((view, sub));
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
            "有作業正在執行，關閉視窗將中止作業。",
            None,
            &["中止並關閉", "取消"],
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
fn close_needs_confirm(ops_running: bool, restoring: bool) -> bool {
    ops_running || restoring
}

impl Render for Shell {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let view: AnyElement = match (&self.screen, &self.restore, &self.tasks, &self.job) {
            (Screen::Restore(_), Some((v, _, _)), _, _) => {
                AnyView::from(v.clone()).into_any_element()
            }
            (Screen::Tasks { .. }, _, Some((v, _)), _) => {
                AnyView::from(v.clone()).into_any_element()
            }
            (Screen::Job(_), _, _, Some((v, _))) => AnyView::from(v.clone()).into_any_element(),
            _ => AnyView::from(self.overview.clone()).into_any_element(),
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

    /// 失敗代表有操作或還原進行中時，關閉視窗不會先確認就直接中斷。
    #[::core::prelude::v1::test]
    fn close_confirm_covers_home_ops_and_restore() {
        assert!(!close_needs_confirm(false, false));
        assert!(close_needs_confirm(true, false));
        assert!(close_needs_confirm(false, true));
        assert!(close_needs_confirm(true, true));
    }
}
