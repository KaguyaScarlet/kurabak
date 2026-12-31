#![cfg_attr(windows, windows_subsystem = "windows")]

mod app;
mod applog;
mod autostart;
#[cfg(target_os = "macos")]
mod disk_access;
mod instance;
#[cfg(target_os = "macos")]
mod menu;
mod model;
mod notify;
mod rustic_version;
mod settings;
mod theme;
mod tray;
mod ui;
mod update;

use std::cell::Cell;
use std::rc::Rc;

use app::AppState;
use gpui_kit::*;
use instance::Instance;
use kurabak_core::os::Os;
use kurabak_core::paths::Layout;
use ui::export::ExportView;
use ui::import::ImportView;
use ui::job::JobView;
use ui::ops::OpsState;
use ui::overview::Overview;
use ui::restore::{RestoreEvent, RestoreView};
use ui::settings::SettingsView;
use ui::tasks::TasksView;
use ui::wizard::WizardView;
use ui::{Back, NavEvent, Screen};

pub struct Shell {
    layout: Option<Layout>,
    ops: Entity<OpsState>,
    screen: Screen,
    overview: Entity<Overview>,
    /// 還原畫面與它返回鍵回到的畫面
    restore: Option<(Entity<RestoreView>, Back, Subscription)>,
    tasks: Option<(Entity<TasksView>, Subscription)>,
    settings: Option<(Entity<SettingsView>, Subscription)>,
    job: Option<(Entity<JobView>, Subscription)>,
    export: Option<(Entity<ExportView>, Subscription)>,
    /// 新增 job 精靈；從精靈開啟離線保存時留著，返回時接著顯示
    wizard: Option<(Entity<WizardView>, Subscription)>,
    import: Option<(Entity<ImportView>, Subscription)>,
    _events: Subscription,
    /// 更新狀態改變時重繪頁腳與卡片
    _updater: Subscription,
    _bounds: Subscription,
    /// 調整視窗大小停止 [`SAVE_SIZE_AFTER`] 後才寫檔；替換時取消前一次
    save_size: Task<()>,
}

const SAVE_SIZE_AFTER: std::time::Duration = std::time::Duration::from_millis(500);

impl Shell {
    /// 還原畫面的 dry-run／還原正在進行
    pub fn restoring(&self, cx: &App) -> bool {
        self.restore
            .as_ref()
            .is_some_and(|(v, _, _)| v.read(cx).is_restoring())
    }

    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = cx.global::<AppState>();
        let (kept, ops, updater) = (
            state.layout.clone(),
            state.ops.clone(),
            state.updater.clone(),
        );
        let layout = match (&kept, &state.layout_error) {
            (Some(l), _) => Ok(l.clone()),
            (None, err) => Err(anyhow::anyhow!(err.clone().unwrap_or_default())),
        };
        let overview = cx.new(|cx| Overview::new(layout, ops.clone(), window, cx));
        let events = cx.subscribe_in(&overview, window, |this, _, ev: &NavEvent, window, cx| {
            let NavEvent::Go(screen) = ev;
            this.go(screen.clone(), window, cx);
        });
        confirm_close_when_restoring(cx.weak_entity(), window, cx);
        let bounds = cx.observe_window_bounds(window, |this, window, cx| {
            let Some(size) = app::window_size_to_save(window) else {
                return;
            };
            this.save_size = cx.spawn(async move |_, cx| {
                cx.background_executor().timer(SAVE_SIZE_AFTER).await;
                cx.update(|cx| app::save_window_size(size, cx));
            });
        });
        Self {
            layout: kept,
            ops,
            screen: Screen::Overview,
            overview,
            restore: None,
            tasks: None,
            settings: None,
            job: None,
            export: None,
            wizard: None,
            import: None,
            _events: events,
            _updater: cx.observe(&updater, |_, _, cx| cx.notify()),
            _bounds: bounds,
            save_size: Task::ready(()),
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
                self.settings = None;
                self.job = None;
                self.export = None;
                self.wizard = None;
            }
            Screen::Overview => {
                self.restore = None;
                self.tasks = None;
                self.settings = None;
                self.job = None;
                self.export = None;
                self.wizard = None;
                self.overview.update(cx, |o, cx| o.refresh(cx));
            }
            Screen::Job(name) => {
                self.restore = None;
                self.tasks = None;
                self.settings = None;
                self.export = None;
                self.wizard = None;
                self.open_job(name.clone(), window, cx);
            }
            Screen::Tasks { job, select, back } => {
                self.restore = None;
                self.settings = None;
                self.job = None;
                self.export = None;
                self.wizard = None;
                self.open_tasks(job.clone(), select.clone(), back.clone(), window, cx);
            }
            Screen::Settings => {
                self.restore = None;
                self.tasks = None;
                self.job = None;
                self.export = None;
                self.wizard = None;
                self.open_settings(window, cx);
            }
            Screen::Export(job) => {
                self.restore = None;
                self.tasks = None;
                self.settings = None;
                self.job = None;
                let back = if self.screen == Screen::NewJob && self.wizard.is_some() {
                    Screen::NewJob
                } else {
                    self.wizard = None;
                    Screen::Job(job.clone())
                };
                self.open_export(job.clone(), back, window, cx);
            }
            Screen::NewJob => {
                let resume = matches!(self.screen, Screen::Export(_)) && self.wizard.is_some();
                self.restore = None;
                self.tasks = None;
                self.settings = None;
                self.job = None;
                self.export = None;
                if !resume {
                    self.open_wizard(window, cx);
                }
            }
            Screen::Import => {
                self.restore = None;
                self.tasks = None;
                self.settings = None;
                self.job = None;
                self.export = None;
                self.wizard = None;
                self.open_import(window, cx);
            }
        }
        if screen != Screen::Import {
            self.import = None;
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
        let sub = cx.subscribe_in(
            &view,
            window,
            |this, _, ev: &RestoreEvent, window, cx| match ev {
                RestoreEvent::Back => {
                    let Some((_, back, _)) = &this.restore else {
                        return;
                    };
                    let screen = back.screen();
                    this.go(screen, window, cx);
                }
            },
        );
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

    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.new(|cx| SettingsView::new(window, cx));
        let sub = cx.subscribe_in(&view, window, |this, _, ev: &NavEvent, window, cx| {
            let NavEvent::Go(screen) = ev;
            this.go(screen.clone(), window, cx);
        });
        self.settings = Some((view, sub));
    }

    fn open_export(
        &mut self,
        job: String,
        back: Screen,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (layout, ops) = (self.layout.clone(), self.ops.clone());
        let view = cx.new(|cx| ExportView::new(layout, job, back, ops, window, cx));
        let sub = cx.subscribe_in(&view, window, |this, _, ev: &NavEvent, window, cx| {
            let NavEvent::Go(screen) = ev;
            this.go(screen.clone(), window, cx);
        });
        self.export = Some((view, sub));
    }

    fn open_wizard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (layout, ops) = (self.layout.clone(), self.ops.clone());
        let view = cx.new(|cx| WizardView::new(layout, ops, window, cx));
        let sub = cx.subscribe_in(&view, window, |this, _, ev: &NavEvent, window, cx| {
            let NavEvent::Go(screen) = ev;
            this.go(screen.clone(), window, cx);
        });
        self.wizard = Some((view, sub));
    }

    fn open_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.new(|_| ImportView::new(self.layout.clone()));
        let sub = cx.subscribe_in(&view, window, |this, _, ev: &NavEvent, window, cx| {
            let NavEvent::Go(screen) = ev;
            this.go(screen.clone(), window, cx);
        });
        self.import = Some((view, sub));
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

/// 關閉視窗不結束程式，作業照常在背景執行（設計 §3.1）；只有還原進行中時擋下關閉，
/// 因為還原畫面的狀態屬於這個視窗，關掉後就看不到結果。
fn confirm_close_when_restoring(shell: WeakEntity<Shell>, window: &mut Window, cx: &mut App) {
    let asking = Rc::new(Cell::new(false));
    window.on_window_should_close(cx, move |window, cx| {
        let Some(shell) = shell.upgrade() else {
            return true;
        };
        let shell = shell.read(cx);
        if !close_needs_confirm(shell.ops.read(cx).any_running(), shell.restoring(cx)) {
            applog::line("關閉主視窗，程式在背景繼續執行");
            app::close_hint(cx);
            return true;
        }
        if asking.replace(true) {
            return false;
        }
        applog::line("關閉視窗：還原進行中，不關閉");
        let answer = window.prompt(
            PromptLevel::Info,
            "還原進行中，請待完成後再關閉視窗。",
            None,
            &["確定"],
            cx,
        );
        let asking = asking.clone();
        cx.spawn(async move |_| {
            answer.await.ok();
            asking.set(false);
        })
        .detach();
        false
    });
}

/// 作業不屬於視窗，關閉視窗後照常執行；還原的進度與結果只顯示在這個視窗。
fn close_needs_confirm(_ops_running: bool, restoring: bool) -> bool {
    restoring
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 標題列畫在淡入之外：Windows 的視窗按鈕與拖曳區不得隨動畫位移
        macro_rules! screen {
            ($view:expr) => {{
                let bar = $view.update(cx, |v, cx| v.title_bar(window, cx));
                (bar, AnyView::from($view.clone()))
            }};
        }
        let (bar, view) = match (
            &self.screen,
            &self.settings,
            &self.export,
            &self.wizard,
            &self.import,
        ) {
            (Screen::Settings, Some((v, _)), ..) => screen!(v),
            (Screen::Export(_), _, Some((v, _)), ..) => screen!(v),
            (Screen::NewJob, _, _, Some((v, _)), _) => screen!(v),
            (Screen::Import, .., Some((v, _))) => screen!(v),
            _ => match (&self.screen, &self.restore, &self.tasks, &self.job) {
                (Screen::Restore(_), Some((v, _, _)), _, _) => screen!(v),
                (Screen::Tasks { .. }, _, Some((v, _)), _) => screen!(v),
                (Screen::Job(_), _, _, Some((v, _))) => screen!(v),
                _ => screen!(self.overview),
            },
        };
        let id = ElementId::Name(format!("screen-{:?}", self.screen).into());
        let footer = ui::updater::render_footer(cx);
        gpui_kit::component::v_flex()
            .size_full()
            .child(bar)
            .child(div().flex_1().min_h_0().child(ui::fade_in(id, view)))
            .child(footer)
    }
}

/// 登入時自動啟動用：不開主視窗。
const BACKGROUND_ARG: &str = "--background";

/// 更新替換 exe 後重新啟動用：等候舊版釋放單一實體鎖。
pub const UPDATED_ARG: &str = "--updated";

/// 更新後重啟等候舊版結束的上限：100 次 × 100ms = 10 秒。
const UPDATED_LOCK_ATTEMPTS: u32 = 100;
const UPDATED_LOCK_EVERY: std::time::Duration = std::time::Duration::from_millis(100);

/// 背景啟動時是否以 [`WindowingRequest::Headless`] 啟動，讓 macOS 自始不出現 Dock 圖示。
/// 不得用於 Windows：gpui_platform_windows 0.3.0 `src/platform.rs` 的 `open_window` 在 Headless 下
/// 一律失敗，登入時啟動後將無法開啟主視窗。
fn starts_headless(background: bool, os: Os) -> bool {
    background && os == Os::Macos
}

fn main() {
    let background = std::env::args().skip(1).any(|a| a == BACKGROUND_ARG);
    let updated = std::env::args().skip(1).any(|a| a == UPDATED_ARG);
    let layout = Layout::discover();
    // 找不到資料目錄時總覽已顯示該錯誤，這句不會出現在畫面上。
    let mut primary = Err("找不到資料目錄".to_string());
    if let Ok(l) = &layout {
        applog::init(l);
        let acquired = if updated {
            applog::line("更新後重新啟動");
            instance::acquire_waiting(l.root(), UPDATED_LOCK_ATTEMPTS, UPDATED_LOCK_EVERY)
        } else {
            instance::acquire(l.root())
        };
        match acquired {
            Ok(Instance::Primary(p)) => primary = Ok(p),
            Ok(Instance::Secondary) => {
                if background {
                    applog::line("已有 GUI 在執行，背景啟動的這一個直接結束");
                } else if let Err(e) = instance::wake_primary(l.root()) {
                    applog::line(&format!("已有 GUI 在執行，但無法叫出它的視窗：{e}"));
                } else {
                    applog::line("已有 GUI 在執行，叫出它的視窗後結束");
                }
                return;
            }
            Err(e) => {
                applog::line(&format!("單一實體檢查失敗，程式結束：{e}"));
                if !background {
                    show_error_and_quit(
                        "無法確認是否已有 Kurabak 在執行，程式將結束。",
                        e.to_string(),
                    );
                }
                return;
            }
        }
        applog::line(if background {
            "GUI 啟動（背景）"
        } else {
            "GUI 啟動"
        });
    }
    let mut application = gpui_kit::application()
        .with_quit_mode(QuitMode::Explicit)
        .with_assets(gpui_kit::assets::Assets);
    if starts_headless(background, Os::HOST) {
        application = application.with_windowing(WindowingRequest::Headless);
    }
    application.on_reopen(app::show_main_window);
    application.run(move |cx| {
        gpui_kit::init(cx);
        app::bind_quit(cx);
        #[cfg(target_os = "macos")]
        menu::install(cx);
        let wake = primary.as_ref().ok().map(|p| p.wake_requests());
        let state = AppState::new(layout, primary, cx);
        let dark = state.settings.dark_mode;
        cx.set_global(state);
        theme::init(dark, cx);
        app::hide_dock_icon_without_window(cx);
        app::install_tray(cx);
        app::install_notifications(cx);
        if let Some(wake) = wake {
            cx.spawn(async move |cx| {
                while wake.recv().await.is_ok() {
                    applog::line("另一個實體要求叫出主視窗");
                    cx.update(app::show_main_window);
                }
            })
            .detach();
        }
        if !background {
            app::show_main_window(cx);
        }
    });
}

/// 開一個空白視窗顯示錯誤，使用者確認後結束程式；對話框必須依附在視窗上。
fn show_error_and_quit(message: &'static str, detail: String) {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            theme::init(false, cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::centered(None, size(px(480.), px(240.)), cx)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Kurabak".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            let window = gpui_kit::open_window(options, cx, |_, cx| cx.new(|_| Blank));
            cx.spawn(async move |cx| {
                let answer = window.await.and_then(|(handle, _)| {
                    handle.update(cx, |_, window, cx| {
                        window.prompt(PromptLevel::Critical, message, Some(&detail), &["確定"], cx)
                    })
                });
                match answer {
                    Ok(answer) => {
                        answer.await.ok();
                    }
                    Err(e) => applog::line(&format!("無法開啟視窗顯示錯誤：{e:#}")),
                }
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
}

struct Blank;

impl Render for Blank {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 失敗代表 Windows 登入時啟動後無法開啟主視窗，或 macOS 背景啟動時出現 Dock 圖示。
    #[::core::prelude::v1::test]
    fn only_macos_background_start_is_headless() {
        assert!(!starts_headless(true, Os::Windows));
        assert!(starts_headless(true, Os::Macos));
        assert!(!starts_headless(false, Os::Windows));
        assert!(!starts_headless(false, Os::Macos));
    }

    /// 失敗代表有作業或還原進行中時結束程式不會先確認就中止它們，
    /// 或作業進行中關閉視窗仍被擋下（作業應在背景照常執行），或還原進行中可以直接關閉視窗。
    #[::core::prelude::v1::test]
    fn quit_confirms_ops_and_restore_close_confirms_only_restore() {
        assert!(!app::quit_needs_confirm(false, false));
        assert!(app::quit_needs_confirm(true, false));
        assert!(app::quit_needs_confirm(false, true));
        assert!(app::quit_needs_confirm(true, true));

        assert!(!close_needs_confirm(false, false));
        assert!(!close_needs_confirm(true, false));
        assert!(close_needs_confirm(false, true));
        assert!(close_needs_confirm(true, true));
    }
}
