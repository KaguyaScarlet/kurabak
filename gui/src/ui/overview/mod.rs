//! 首頁總覽：每個 job 一列，含 30 天備份格子、上次成功備份、下次備份、維護欄與按鈕（設計 §5）。
//! 資料只讀本機檔案。

mod cards;
mod list;
mod parts;

use std::path::PathBuf;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::*;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::tab::TabBar;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::civil::DateTime;
use kurabak_core::history::TaskKind;
use kurabak_core::paths::Layout;

use crate::app::{self, AppState};
use crate::applog;
use crate::model::attention::{Headline, Note, headline, notes};
use crate::model::overview::{JobRow, Tone, load_rows};
use crate::model::progress::BackupProgress;
use crate::rustic_version::DOWNLOAD_PAGE;
use crate::settings::OverviewLayout;
use crate::theme::PROGRESS_TINT;
use crate::tray::TRAY_NAME;
use crate::ui::error_panel::{ErrorPanel, compact_error_panel, error_panel};
use crate::ui::grid::{legend, tone_color};
use crate::ui::ops::{OpKind, OpsEvent, OpsState};
use crate::ui::roof::{self, Roof};
use crate::ui::rustic_check::home_warning;
use crate::ui::scheduler::{self, SlotView, slot_text};
use crate::ui::{Back, NavEvent, Screen};

pub(crate) const REFRESH_EVERY: Duration = Duration::from_secs(30);
/// 輪詢間隔：有任務執行中時每次都重讀，閒置時等滿 [`REFRESH_EVERY`]。
pub(crate) const BUSY_REFRESH_EVERY: Duration = Duration::from_secs(2);

/// 總覽與任務頁內容的左右邊距（rem）。
pub(crate) const EDGE: f32 = 1.2;
const RUN_BTN_W: f32 = 7.;

static LOGO: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(
        ImageFormat::Png,
        include_bytes!("../../../assets/logo.png").to_vec(),
    ))
});

impl EventEmitter<NavEvent> for Overview {}

pub struct Overview {
    layout: Option<Layout>,
    rows: Vec<JobRow>,
    loaded_at: DateTime,
    load_error: Option<String>,
    error_view: Option<(String, Entity<ErrorPanel>)>,
    /// 建立工作列圖示失敗（[`AppState::tray_error`]）
    tray_error_view: Option<Entity<ErrorPanel>>,
    /// 讀取 `settings.toml` 失敗（[`AppState::settings_error`]）
    settings_error_view: Option<Entity<ErrorPanel>>,
    loading: bool,
    /// 讀取中又被要求重新讀取：讀取開始後才寫入的檔案要再讀一次
    reload_again: bool,
    last_refresh: Instant,
    ops: Entity<OpsState>,
    notice: Option<SharedString>,
    _poll: Task<()>,
    _subs: Vec<Subscription>,
}

fn now() -> DateTime {
    jiff::ZonedDateTime::now().datetime()
}

/// 「下次備份」欄的語氣、短文字，以及放在 tooltip 的完整說明（[`slot_text`]）。
/// 排程器異常時只寫 `—`，原因由大標顯示。
fn next_backup_text(
    view: Option<&SlotView>,
    health: Result<(), String>,
    now: DateTime,
) -> (Option<Tone>, String, Option<String>) {
    let short = match (view, &health) {
        (None, Err(_)) => return (Some(Tone::Muted), "—".to_string(), None),
        (Some(SlotView::Waiting { .. }), _) => "排程等待中",
        (Some(SlotView::NotInitialized), _) => "尚未 init",
        (Some(SlotView::Unreadable(_)), _) => "無法讀取 kurabak.toml",
        (Some(SlotView::Next(_)), _) | (None, Ok(())) => {
            let (tone, text) = slot_text(TaskKind::Backup, view, health, now);
            return (tone, text, None);
        }
    };
    let (tone, full) = slot_text(TaskKind::Backup, view, health, now);
    (tone, short.to_string(), Some(full))
}

/// 任務按鈕上的 ⟳N：所有 job 執行中的任務數；空間用量、沿用、移除不是任務，不計。
fn running_count(rows: &[JobRow], running: impl Fn(&str) -> Option<OpKind>) -> usize {
    rows.iter()
        .filter(|r| running(&r.name).is_some_and(OpKind::is_task))
        .count()
}

/// 備份執行中時按鈕的文字與填滿的百分比。`progress`：rustic 尚未回報進度時為 `None`；
/// `retry_at`：等待重試時為下一次嘗試的開始時刻，優先於進度。
pub(crate) fn backup_run_label(
    progress: Option<BackupProgress>,
    retry_at: Option<DateTime>,
) -> (String, f32) {
    if let Some(t) = retry_at {
        return (format!("⟳ {} 重試", t.strftime("%H:%M")), 0.);
    }
    match progress {
        Some(p) => (format!("⟳ 備份中 {:.0}%", p.percent), p.percent as f32),
        None => ("⟳ 備份準備中…".to_string(), 0.),
    }
}

/// 執行中的操作按鈕（藍框，底色依 `pct` 填滿），點下去發出 `NavEvent::Go(screen)`。
pub(crate) fn run_button<V: EventEmitter<NavEvent>>(
    id: impl Into<ElementId>,
    label: String,
    pct: f32,
    screen: Screen,
    cx: &mut Context<V>,
) -> AnyElement {
    let primary = cx.theme().blue;
    div()
        .id(id)
        .relative()
        .overflow_hidden()
        .w(rems(RUN_BTN_W))
        .h(rems(1.5))
        .px_2()
        .flex()
        .flex_shrink_0()
        .items_center()
        .rounded(cx.theme().radius)
        .border_1()
        .border_color(primary)
        .text_color(primary)
        .text_sm()
        .cursor_pointer()
        .child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .bottom_0()
                .w(gpui_kit::relative(pct / 100.))
                .bg(primary.opacity(PROGRESS_TINT)),
        )
        .child(div().relative().truncate().child(label))
        .on_click(cx.listener(move |_, _, _, cx| cx.emit(NavEvent::Go(screen.clone()))))
        .into_any_element()
}

fn overview_layout(cx: &App) -> OverviewLayout {
    cx.try_global::<AppState>()
        .map(|s| s.settings.overview_layout)
        .unwrap_or_default()
}

fn headline_text(h: Headline, cx: &App) -> Div {
    let part = |id: &'static str, text: String| {
        let full = text.clone();
        div()
            .id(id)
            .min_w_0()
            .truncate()
            .child(text)
            .tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx))
    };
    v_flex()
        .child(
            part("headline-caption", h.caption)
                .text_xs()
                .text_color(cx.theme().muted_foreground),
        )
        .child(
            h_flex()
                .items_baseline()
                .gap_3()
                .child(
                    part("headline-title", h.title)
                        .flex_shrink_0()
                        .max_w_full()
                        .text_size(rems(1.65))
                        .line_height(rems(2.2))
                        .font_weight(FontWeight::BOLD)
                        .text_color(tone_color(h.tone, cx)),
                )
                .children(h.aside.map(|t| part("headline-aside", t).text_base())),
        )
}

impl Overview {
    pub fn new(
        layout: anyhow::Result<Layout>,
        ops: Entity<OpsState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (layout, load_error) = match layout {
            Ok(l) => (Some(l), None),
            Err(e) => {
                let msg = format!("{e:#}");
                applog::line(&format!("找不到資料目錄：{msg}"));
                (None, Some(msg))
            }
        };
        let poll = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(BUSY_REFRESH_EVERY).await;
                if this.update(cx, |this, cx| this.tick(cx)).is_err() {
                    break;
                }
            }
        });
        let activation = cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.refresh(cx);
            }
        });
        let ops_changed = cx.observe(&ops, |_, _, cx| cx.notify());
        let ops_finished = cx.subscribe(&ops, |this, _, ev: &OpsEvent, cx| {
            if let Some(msg) = ev.failure_notice() {
                this.set_notice(msg, cx);
            }
            this.refresh(cx);
        });
        let mut subs = vec![activation, ops_changed, ops_finished];
        subs.extend(scheduler::observe(cx));
        if let Some(rustic) = cx.try_global::<AppState>().map(|s| s.rustic.clone()) {
            subs.push(cx.observe(&rustic, |_, _, cx| cx.notify()));
        }
        let mut this = Self {
            layout,
            rows: vec![],
            loaded_at: now(),
            load_error,
            error_view: None,
            tray_error_view: None,
            settings_error_view: None,
            loading: false,
            reload_again: false,
            last_refresh: Instant::now(),
            ops,
            notice: None,
            _poll: poll,
            _subs: subs,
        };
        this.refresh(cx);
        this
    }

    fn busy(&self, cx: &App) -> bool {
        self.ops.read(cx).any_running() || self.rows.iter().any(|r| !r.running.is_empty())
    }

    /// 每 [`BUSY_REFRESH_EVERY`] 一次。作業結束時由 [`OpsEvent`] 重讀，閒置時不必頻繁讀檔。
    fn tick(&mut self, cx: &mut Context<Self>) {
        if self.busy(cx) || self.last_refresh.elapsed() >= REFRESH_EVERY {
            self.refresh(cx);
        }
    }

    /// 重新讀所有 job 的本機狀態，在背景執行。
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(layout) = self.layout.clone() else {
            return;
        };
        if self.loading {
            self.reload_again = true;
            return;
        }
        self.loading = true;
        self.last_refresh = Instant::now();
        cx.spawn(async move |this, cx| {
            let at = now();
            let res = cx
                .background_spawn(async move { load_rows(&layout, at) })
                .await;
            this.update(cx, |this, cx| {
                this.loading = false;
                this.loaded_at = at;
                if std::mem::take(&mut this.reload_again) {
                    this.refresh(cx);
                }
                match res {
                    Ok(rows) => {
                        this.rows = rows;
                        this.load_error = None;
                    }
                    Err(e) => {
                        let msg = format!("{e:#}");
                        if this.load_error.as_deref() != Some(msg.as_str()) {
                            applog::line(&format!("讀取 job 清單失敗：{msg}"));
                        }
                        this.rows.clear();
                        this.load_error = Some(msg);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// 被擋下或無法啟動時，原因顯示在上方的提示列。
    fn start_op(&mut self, job: String, kind: OpKind, cx: &mut Context<Self>) {
        let res = self
            .ops
            .update(cx, |ops, cx| ops.start(job.clone(), kind, true, cx));
        match res {
            Ok(()) => self.refresh(cx),
            Err(e) => self.set_notice(format!("{job}：{}未啟動：{e}", kind.label()), cx),
        }
    }

    pub fn set_notice(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.notice = Some(text.into());
        cx.notify();
    }

    fn open_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if let Err(e) = super::open_path(&path) {
            let msg = format!("無法開啟 {}：{e}", path.display());
            applog::line(&msg);
            self.set_notice(msg, cx);
        }
    }

    fn go(screen: Screen) -> impl Fn(&mut Self, &ClickEvent, &mut Window, &mut Context<Self>) {
        move |_, _, _, cx| cx.emit(NavEvent::Go(screen.clone()))
    }

    /// 錯誤面板依目前的 `rows` 建立或沿用。
    fn sync_error_panels(&mut self, cx: &mut Context<Self>) {
        if let Some(err) = &self.load_error {
            if self.error_view.as_ref().map(|(k, _)| k) != Some(err) {
                let panel = error_panel(&format!("無法讀取任務清單：{err}"), cx);
                self.error_view = Some((err.clone(), panel));
            }
        } else {
            self.error_view = None;
        }
        // 工作列圖示只在啟動時建立一次，失敗原因不會再變。
        if self.tray_error_view.is_none()
            && let Some(err) = cx
                .try_global::<AppState>()
                .and_then(|s| s.tray_error.clone())
        {
            let text = format!("無法建立{TRAY_NAME}：{err}");
            self.tray_error_view = Some(compact_error_panel(&text, cx));
        }
        // 同上，設定檔只在啟動時讀取。
        if self.settings_error_view.is_none()
            && let Some(err) = cx
                .try_global::<AppState>()
                .and_then(|s| s.settings_error.clone())
        {
            let text = format!("設定檔無法讀取：{err}");
            self.settings_error_view = Some(compact_error_panel(&text, cx));
        }
    }

    /// 大標與排法切換。
    fn headline_row(&self, cx: &mut Context<Self>) -> Div {
        let next: Vec<(String, DateTime)> = self
            .rows
            .iter()
            .filter_map(|r| match scheduler::slot(cx, &r.name, TaskKind::Backup)? {
                SlotView::Next(t) => Some((r.name.clone(), t)),
                _ => None,
            })
            .collect();
        let head = headline(scheduler::health(cx), &self.rows, &next, self.loaded_at);
        let selected = match overview_layout(cx) {
            OverviewLayout::List => 0,
            OverviewLayout::Cards => 1,
        };
        let toggle = TabBar::new("overview-layout")
            .segmented()
            .selected_index(selected)
            .child("清單")
            .child("卡片")
            .on_click(cx.listener(|this, ix: &usize, _, cx| {
                let layout = if *ix == 0 {
                    OverviewLayout::List
                } else {
                    OverviewLayout::Cards
                };
                if let Err(e) = app::set_overview_layout(layout, cx) {
                    this.set_notice(e, cx);
                }
                cx.notify();
            }));
        h_flex()
            .px(rems(EDGE))
            .pt_4()
            .pb_3()
            .gap_4()
            .justify_between()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .children(head.map(|h| headline_text(h, cx))),
            )
            .child(div().flex_shrink_0().child(toggle))
    }
}

impl Overview {
    /// 找不到 rustic 或版本過舊時的常駐警示，裝好後可就地重新偵測。
    fn rustic_warning(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        let check = cx.try_global::<AppState>()?.rustic.clone();
        let text = home_warning(&check.read(cx).installed)?;
        let busy = check.read(cx).busy();
        Some(
            h_flex()
                .flex_shrink_0()
                .mx(rems(EDGE))
                .mt_3()
                .gap_2()
                .items_center()
                .child(
                    Alert::warning("rustic-warning", text)
                        .flex_1()
                        .font_weight(FontWeight::SEMIBOLD),
                )
                .child(
                    Button::new("rustic-download")
                        .small()
                        .label("下載頁")
                        .on_click(|_, _, cx| cx.open_url(DOWNLOAD_PAGE)),
                )
                .child(
                    Button::new("rustic-recheck")
                        .small()
                        .label("重新偵測")
                        .disabled(busy)
                        .on_click(move |_, _, cx| check.update(cx, |c, cx| c.refresh(cx))),
                ),
        )
    }

    /// 按鈕列最右側的齒輪選單：不常用的設定、重新整理與開啟 log 資料夾。
    fn more_menu(&self, root: Option<PathBuf>, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity().downgrade();
        roof::button("more", cx)
            .border_color(cx.theme().transparent)
            .icon(IconName::Settings)
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                let settings = view.clone();
                let refresh = view.clone();
                let menu = menu
                    .item(PopupMenuItem::new("設定").on_click(move |_, _, cx| {
                        settings
                            .update(cx, |_, cx| cx.emit(NavEvent::Go(Screen::Settings)))
                            .ok();
                    }))
                    .item(PopupMenuItem::new("重新整理").on_click(move |_, _, cx| {
                        refresh.update(cx, |this, cx| this.refresh(cx)).ok();
                    }));
                match root.clone() {
                    Some(root) => {
                        let open = view.clone();
                        menu.item(PopupMenuItem::new("開啟 log 資料夾").on_click(
                            move |_, _, cx| {
                                open.update(cx, |this, cx| this.open_path(root.clone(), cx))
                                    .ok();
                            },
                        ))
                    }
                    None => menu,
                }
            })
    }
}

impl Overview {
    pub fn title_bar(&mut self, _: &mut Window, cx: &mut Context<Self>) -> Roof {
        let ops = self.ops.read(cx);
        let n = running_count(&self.rows, |job| ops.running(job).map(|r| r.kind));
        let tasks_label = if n > 0 {
            format!("執行紀錄 ⟳{n}")
        } else {
            "執行紀錄".to_string()
        };
        let root = self.layout.as_ref().map(|l| l.root().to_path_buf());
        Roof::new()
            .left(img(LOGO.clone()).flex_shrink_0().size_7())
            .title("Kurabak")
            .notice(self.notice.clone())
            .right(
                roof::button("tasks", cx)
                    .label(tasks_label)
                    .on_click(cx.listener(Self::go(Screen::Tasks {
                        job: None,
                        select: None,
                        back: Back::Overview,
                    }))),
            )
            .right(
                roof::button("import", cx)
                    .label("匯入")
                    .on_click(cx.listener(Self::go(Screen::Import))),
            )
            .right(
                roof::primary_button("new-job", cx)
                    .label("新增任務")
                    .on_click(cx.listener(Self::go(Screen::NewJob))),
            )
            .right(self.more_menu(root, cx))
    }
}

impl Render for Overview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_error_panels(cx);

        let body: AnyElement = if let Some((_, panel)) = &self.error_view {
            div()
                .px(rems(EDGE))
                .py_3()
                .child(panel.clone())
                .into_any_element()
        } else if self.rows.is_empty() {
            let text = if self.loading {
                "讀取中…"
            } else {
                "尚無任務，請按「新增任務」建立，或按「匯入」從備份包還原"
            };
            div()
                .px(rems(EDGE))
                .py_3()
                .text_color(cx.theme().muted_foreground)
                .child(text)
                .into_any_element()
        } else {
            let notes: Vec<Vec<Note>> = self.rows.iter().map(notes).collect();
            let abnormal = notes
                .iter()
                .filter(|n| n.iter().any(|n| n.kind.bad()))
                .count();
            let body = match overview_layout(cx) {
                OverviewLayout::List => self.list(&notes, abnormal, window, cx),
                OverviewLayout::Cards => self.cards(&notes, abnormal, window, cx),
            };
            v_flex()
                .child(self.headline_row(cx))
                .child(body)
                .child(div().px(rems(EDGE)).py_3().child(legend(cx)))
                .into_any_element()
        };

        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .text_sm()
            .when_some(self.tray_error_view.clone(), |v, panel| {
                v.child(div().flex_shrink_0().px(rems(EDGE)).pt_3().child(panel))
            })
            .when_some(self.settings_error_view.clone(), |v, panel| {
                v.child(div().flex_shrink_0().px(rems(EDGE)).pt_3().child(panel))
            })
            .children(self.rustic_warning(cx))
            .child(
                div()
                    .id("overview")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::overview::MaintState;

    fn row(name: &str) -> JobRow {
        JobRow {
            name: name.into(),
            errors: vec![],
            days: vec![],
            last_success: None,
            stale: false,
            maint: MaintState::Never,
            running: vec![],
            backup_failure: None,
            bad_lines: 0,
            backup_schedule: None,
            maint_schedule: None,
            initialized: true,
            init_failed: false,
            exported: None,
        }
    }

    /// 失敗代表等待重試期間，按鈕顯示的不是下一次嘗試的時刻。
    #[::core::prelude::v1::test]
    fn run_label_shows_retry_time() {
        let t = jiff::civil::date(2026, 12, 2).at(3, 10, 0, 0);
        assert_eq!(
            backup_run_label(None, Some(t)),
            ("⟳ 03:10 重試".to_string(), 0.)
        );
        assert_eq!(
            backup_run_label(None, None),
            ("⟳ 備份準備中…".to_string(), 0.)
        );
    }

    /// 失敗代表任務按鈕的 ⟳N 漏算執行中的作業，或把空間用量算成任務。
    #[::core::prelude::v1::test]
    fn running_count_skips_non_tasks() {
        let rows = [row("a"), row("b"), row("c"), row("d")];
        let running = |job: &str| match job {
            "a" => Some(OpKind::Backup),
            "c" => Some(OpKind::Verify),
            "d" => Some(OpKind::Usage),
            _ => None,
        };
        assert_eq!(running_count(&rows, running), 2);
        assert_eq!(running_count(&rows, |_| None), 0);
    }

    /// 失敗代表排程器異常時每一列都重複大標的錯誤、下次時間和 job 頁的寫法不同，
    /// 或縮短的文字沒有在 tooltip 留下 job 頁的完整說明與語氣。
    #[::core::prelude::v1::test]
    fn next_backup_text_short_with_full_tooltip() {
        let now = jiff::civil::datetime(2026, 11, 9, 1, 0, 0, 0);
        let next = SlotView::Next(jiff::civil::datetime(2026, 11, 9, 5, 0, 0, 0));
        assert_eq!(
            next_backup_text(None, Err("壞了".into()), now),
            (Some(Tone::Muted), "—".into(), None)
        );
        assert_eq!(
            next_backup_text(Some(&next), Ok(()), now),
            (None, "今天 05:00".into(), None)
        );
        assert_eq!(
            next_backup_text(None, Ok(()), now),
            (Some(Tone::Muted), "讀取中…".into(), None)
        );
        for (view, short) in [
            (
                SlotView::Waiting {
                    reason: "此任務正在執行".into(),
                },
                "排程等待中",
            ),
            (SlotView::NotInitialized, "尚未 init"),
            (SlotView::Unreadable("壞了".into()), "無法讀取 kurabak.toml"),
        ] {
            let (tone, full) = slot_text(TaskKind::Backup, Some(&view), Ok(()), now);
            assert_eq!(
                next_backup_text(Some(&view), Ok(()), now),
                (tone, short.into(), Some(full))
            );
        }
    }
}
