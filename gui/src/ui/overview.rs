//! 首頁總覽：每個 job 一列，含 30 天備份格子、上次成功備份、下次備份、維護欄與按鈕（設計 §5）。
//! 資料只讀本機檔案。

use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use gpui_kit::component::button::*;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::civil::DateTime;
use rustic_helper::history::TaskKind;
use rustic_helper::paths::Layout;
use rustic_helper::task::RunningTask;

use crate::app::AppState;
use crate::applog;
use crate::model::progress::BackupProgress;
use crate::model::overview::{
    JobRow, MaintLink, Tone, load_rows, maint_text, row_reminder, summary_text, when_text,
};
use crate::ui::error_panel::{ErrorPanel, compact_error_panel, error_panel};
use crate::ui::grid::{backup_grid, grid_width, legend, tone_color};
use crate::ui::ops::{OpKind, OpsEvent, OpsState};
use crate::ui::scheduler::{self, SlotView, slot_text};
use crate::ui::{Back, NavEvent, Screen, hover_fade};

pub(crate) const REFRESH_EVERY: Duration = Duration::from_secs(30);
/// 輪詢間隔：有任務執行中時每次都重讀，閒置時只比對 [`fingerprint`]，
/// 讓 CLI 任務的開始與結束及時反映在畫面上。
pub(crate) const BUSY_REFRESH_EVERY: Duration = Duration::from_secs(2);

const JOB_W: f32 = 9.375;
const COL_MIN_W: f32 = 7.5;
const NEXT_MIN_W: f32 = 5.5;
const RUN_BTN_W: f32 = 7.;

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
    /// 上一次讀取後的 [`fingerprint`]
    fingerprint: Fingerprint,
    /// 正在背景比對 fingerprint
    checking: bool,
    ops: Entity<OpsState>,
    notice: Option<SharedString>,
    _poll: Task<()>,
    _subs: Vec<Subscription>,
}

fn now() -> DateTime {
    jiff::Zoned::now().datetime()
}

/// 「下次備份」欄的語氣、短文字，以及放在 tooltip 的完整說明（[`slot_text`]）。
/// 排程器異常時只寫 `—`，原因由摘要列顯示。
fn next_backup_text(
    view: Option<&SlotView>,
    health: Result<(), String>,
    now: DateTime,
) -> (Option<Tone>, String, Option<String>) {
    let short = match (view, &health) {
        (None, Err(_)) => return (Some(Tone::Muted), "—".to_string(), None),
        (Some(SlotView::Waiting { .. }), _) => "排程等待中",
        (Some(SlotView::NotInitialized), _) => "尚未 init",
        (Some(SlotView::Unreadable(_)), _) => "無法讀取 helper.toml",
        (Some(SlotView::Next(_)), _) | (None, Ok(())) => {
            let (tone, text) = slot_text(view, health, now);
            return (tone, text, None);
        }
    };
    let (tone, full) = slot_text(view, health, now);
    (tone, short.to_string(), Some(full))
}

/// 任務按鈕上的 ⟳N：所有 job 執行中的任務數。GUI 啟動的備份、維護、verify 也會留下執行中
/// 標記（`rows[].running`），只在標記還沒出現時另外計入；空間用量、沿用、移除不是任務，不計。
fn running_count(rows: &[JobRow], gui: impl Fn(&str) -> Option<OpKind>) -> usize {
    rows.iter()
        .map(|r| {
            let gui_extra = gui(&r.name).is_some_and(|k| {
                k.is_task() && !r.running.iter().any(|t| same_kind(k, t.kind))
            });
            r.running.len() + usize::from(gui_extra)
        })
        .sum()
}

fn same_kind(op: OpKind, t: TaskKind) -> bool {
    match op {
        OpKind::Backup => matches!(t, TaskKind::Backup | TaskKind::Seed),
        OpKind::Maintain => t == TaskKind::Maintain,
        OpKind::Verify => t == TaskKind::Verify,
        OpKind::Init => t == TaskKind::Init,
        OpKind::Usage | OpKind::Adopt | OpKind::Remove | OpKind::Export => false,
    }
}

pub(crate) type Stamp = Option<(SystemTime, u64)>;
pub(crate) type Fingerprint = Vec<(String, [Stamp; 3])>;

/// 每個 job 的歷程檔、執行中標記目錄、status.toml 的修改時間與大小。任務開始（新增標記）、
/// 結束（刪除標記、附加歷程、寫狀態檔）都會改變它。
pub(crate) fn fingerprint(layout: &Layout) -> Fingerprint {
    let stamp = |p: PathBuf| -> Stamp {
        let m = std::fs::metadata(p).ok()?;
        Some((m.modified().ok()?, m.len()))
    };
    layout
        .job_names()
        .unwrap_or_default()
        .into_iter()
        .map(|n| {
            let p = layout.job(&n);
            let stamps = [
                stamp(p.history_file()),
                stamp(p.running_dir()),
                stamp(p.state_dir().join("status.toml")),
            ];
            (n, stamps)
        })
        .collect()
}

/// 備份執行中時按鈕的文字與填滿的百分比。`gui`：GUI 啟動的備份目前的進度；
/// 備份由 CLI 啟動時為 `None`。
pub(crate) fn backup_run_label(gui: Option<Option<BackupProgress>>) -> (String, f32) {
    match gui {
        Some(Some(p)) => (format!("⟳ 備份中 {:.0}%", p.percent), p.percent as f32),
        Some(None) => ("⟳ 備份準備中…".to_string(), 0.),
        None => ("⟳ 備份中".to_string(), 0.),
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
                .bg(primary.opacity(0.22)),
        )
        .child(div().relative().truncate().child(label))
        .on_click(cx.listener(move |_, _, _, cx| cx.emit(NavEvent::Go(screen.clone()))))
        .into_any_element()
}

pub(crate) fn running_backup(running: &[RunningTask]) -> Option<&RunningTask> {
    running
        .iter()
        .find(|t| matches!(t.kind, TaskKind::Backup | TaskKind::Seed))
}

/// 列上錯誤圖示的提示（一句話）與完整內容；沒有錯誤時為 `None`。
fn row_error_text(row: &JobRow, history_file: Option<PathBuf>) -> Option<(String, String)> {
    let mut items = row.errors.clone();
    if row.bad_lines > 0 {
        let mut s = format!("歷程有 {} 筆無法解析", row.bad_lines);
        if let Some(p) = history_file {
            s.push_str(&format!("：{}", p.display()));
        }
        items.push(s);
    }
    let first = items.first()?.lines().next().unwrap_or_default();
    let summary = match items.len() {
        1 => format!("{}：{first}", row.name),
        n => format!("{}：{first}（共 {n} 項）", row.name),
    };
    Some((summary, items.join("\n")))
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
            fingerprint: Fingerprint::default(),
            checking: false,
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

    /// 每 [`BUSY_REFRESH_EVERY`] 一次。閒置時只比對 [`fingerprint`]，CLI 的任務
    /// 開始或結束時檔案會變，下一次 tick 就重讀，不必等滿 [`REFRESH_EVERY`]。
    fn tick(&mut self, cx: &mut Context<Self>) {
        if self.busy(cx) || self.last_refresh.elapsed() >= REFRESH_EVERY {
            return self.refresh(cx);
        }
        let Some(layout) = self.layout.clone() else {
            return;
        };
        if self.loading || self.checking {
            return;
        }
        self.checking = true;
        let old = self.fingerprint.clone();
        cx.spawn(async move |this, cx| {
            let fp = cx.background_spawn(async move { fingerprint(&layout) }).await;
            this.update(cx, |this, cx| {
                this.checking = false;
                if fp != old {
                    this.refresh(cx);
                }
            })
            .ok();
        })
        .detach();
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
                .background_spawn(async move {
                    // 放在 load_rows 之前：讀取期間開始或結束的任務，下一次 tick 比對會不同而重讀
                    let fp = fingerprint(&layout);
                    (load_rows(&layout, at), fp)
                })
                .await;
            this.update(cx, |this, cx| {
                let (res, fp) = res;
                this.fingerprint = fp;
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
        let cli = match &self.layout {
            Some(layout) => match rustic_helper::task::running(&layout.job(&job)) {
                Ok(cli) => cli,
                Err(e) => {
                    let msg = format!("{job}：無法讀取執行中的任務：{e:#}");
                    applog::line(&msg);
                    return self.set_notice(msg, cx);
                }
            },
            // 交給 OpsState::start 回報找不到資料目錄
            None => vec![],
        };
        let res = self.ops.update(cx, |ops, cx| ops.start(job.clone(), kind, &cli, true, cx));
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
    fn sync_error_panels(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(err) = &self.load_error {
            if self.error_view.as_ref().map(|(k, _)| k) != Some(err) {
                let panel = error_panel(&format!("無法讀取 job 清單：{err}"), window, cx);
                self.error_view = Some((err.clone(), panel));
            }
        } else {
            self.error_view = None;
        }
        // 工作列圖示只在啟動時建立一次，失敗原因不會再變。
        if self.tray_error_view.is_none()
            && let Some(err) = cx.try_global::<AppState>().and_then(|s| s.tray_error.clone())
        {
            let text = format!("無法建立工作列圖示：{err}");
            self.tray_error_view = Some(compact_error_panel(&text, window, cx));
        }
        // 同上，設定檔只在啟動時讀取。
        if self.settings_error_view.is_none()
            && let Some(err) = cx.try_global::<AppState>().and_then(|s| s.settings_error.clone())
        {
            let text = format!("設定檔無法讀取：{err}");
            self.settings_error_view = Some(compact_error_panel(&text, window, cx));
        }
    }

    fn header(&self, cx: &App) -> Div {
        h_flex()
            .px_3()
            .py_2()
            .gap_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().muted)
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(cx.theme().muted_foreground)
            .child(div().w(rems(JOB_W)).flex_shrink_0().child("Job"))
            .child(div().w(grid_width(crate::model::overview::DAYS)).flex_shrink_0().child("備份紀錄（近 30 天）"))
            .child(div().flex_1().min_w(rems(COL_MIN_W)).child("上次成功備份"))
            .child(div().flex_1().min_w(rems(NEXT_MIN_W)).child("下次備份"))
            .child(div().flex_1().min_w(rems(COL_MIN_W)).child("維護"))
            .child(div().w(rems(RUN_BTN_W + 3.25)).flex_shrink_0())
    }

    fn render_row(
        &self,
        ix: usize,
        row: &JobRow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let now = self.loaded_at;
        let name = row.name.clone();
        let (warn, muted) = (cx.theme().warning, cx.theme().muted_foreground);

        let file = self.layout.as_ref().map(|l| l.job(&name).history_file());
        let error_icon = row_error_text(row, file).map(|(summary, _)| {
            div()
                .id(("job-error", ix))
                .flex_shrink_0()
                .text_color(cx.theme().danger)
                .cursor_pointer()
                .child("⚠")
                .tooltip(move |window, cx| {
                    Tooltip::new(format!("{summary}\n點擊查看詳情")).build(window, cx)
                })
                .on_click(cx.listener(Self::go(Screen::Job(name.clone()))))
        });
        let reminder_icon = row_reminder(row).map(|text| {
            div()
                .id(("job-reminder", ix))
                .flex_shrink_0()
                .text_color(warn)
                .cursor_pointer()
                .child("⚠")
                .tooltip(move |window, cx| {
                    Tooltip::new(format!("{text}\n點擊前往 job 頁")).build(window, cx)
                })
                .on_click(cx.listener(Self::go(Screen::Job(name.clone()))))
        });
        let job_cell = h_flex()
            .w(rems(JOB_W))
            .flex_shrink_0()
            .min_w_0()
            .gap_1()
            .child(
                div()
                    .id(("job", ix))
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::BOLD)
                    .cursor_pointer()
                    .hover(|s| s.underline())
                    .child(format!("{name} ›"))
                    .on_click(cx.listener(Self::go(Screen::Job(name.clone())))),
            )
            .children(reminder_icon)
            .children(error_icon);

        let grid = backup_grid(&name, &row.days, Back::Overview, cx);

        let last = match row.last_success {
            Some(t) => {
                let color = if row.stale { warn } else { cx.theme().foreground };
                div().text_color(color).child(when_text(t, now))
            }
            None => div().text_color(muted).child("尚無成功紀錄"),
        };
        let last_cell = h_flex()
            .flex_1()
            .min_w(rems(COL_MIN_W))
            .flex_wrap()
            .gap_x_1()
            .child(last);

        let view = scheduler::slot(cx, &name, TaskKind::Backup);
        let (tone, text, detail) = next_backup_text(view.as_ref(), scheduler::health(cx), now);
        let next_cell = div()
            .id(("next-backup", ix))
            .flex_1()
            .min_w(rems(NEXT_MIN_W))
            .line_clamp(2)
            .text_color(tone.map_or(cx.theme().foreground, |t| tone_color(t, cx)))
            .child(text)
            .when_some(detail, |el, detail| {
                el.tooltip(move |window, cx| Tooltip::new(detail.clone()).build(window, cx))
            });

        let (maint, link) = maint_text(&row.maint, row.maint_schedule.as_deref());
        let maint_el = div()
            .id(("maint", ix))
            .text_color(tone_color(maint.tone, cx))
            .line_clamp(2)
            .child(maint.text);
        let maint_el = match link {
            Some(link) => {
                let screen = match link {
                    MaintLink::Task(id) => Screen::Tasks {
                        job: Some(name.clone()),
                        select: Some(id),
                        back: Back::Overview,
                    },
                    MaintLink::Job => Screen::Job(name.clone()),
                };
                maint_el
                    .cursor_pointer()
                    .hover(|s| s.underline())
                    .on_click(cx.listener(Self::go(screen)))
                    .into_any_element()
            }
            None => maint_el.into_any_element(),
        };
        let maint_cell = h_flex()
            .flex_1()
            .min_w(rems(COL_MIN_W))
            .flex_wrap()
            .gap_x_1()
            .child(maint_el);

        let buttons = h_flex()
            .flex_shrink_0()
            .gap_1()
            .justify_end()
            .w(rems(RUN_BTN_W + 3.25))
            .child(
                Button::new(("restore", ix))
                    .small()
                    .label("還原")
                    .on_click(cx.listener(Self::go(Screen::Restore(name.clone())))),
            )
            .child(self.backup_button(ix, row, cx));

        let (hover, border) = (cx.theme().muted.opacity(0.5), cx.theme().border);
        let line = h_flex()
            .id(("job-row", ix))
            .px_3()
            .py_2p5()
            .gap_2()
            .items_center()
            .child(job_cell)
            .child(grid)
            .child(last_cell)
            .child(next_cell)
            .child(maint_cell)
            .child(buttons)
            .when(ix + 1 < self.rows.len(), |l| l.border_b_1().border_color(border));
        hover_fade(line, format!("job-row-{name}"), hover, window, cx)
    }

    /// 「立即備份」（排程等待中時改為 `排程等待中`）；備份執行中時改為進度按鈕，
    /// 點下去進任務頁並選取該任務。
    fn backup_button(&self, ix: usize, row: &JobRow, cx: &mut Context<Self>) -> AnyElement {
        let name = row.name.clone();
        let gui = self.ops.read(cx).running(&name).filter(|r| r.kind == OpKind::Backup);
        let cli = running_backup(&row.running);
        if gui.is_none() && cli.is_none() {
            return Button::new(("backup", ix))
                .small()
                .label(scheduler::run_now_label(cx, &name, TaskKind::Backup, "立即備份"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.start_op(name.clone(), OpKind::Backup, cx)
                }))
                .into_any_element();
        }
        let (label, pct) = backup_run_label(gui.map(|r| r.progress));
        let screen = Screen::Tasks {
            job: Some(name),
            select: cli.map(|t| t.id.clone()),
            back: Back::Overview,
        };
        run_button(("backup-run", ix), label, pct, screen, cx)
    }

    fn summary(&self, cx: &App) -> Option<Div> {
        let text = summary_text(scheduler::health(cx), &self.rows)?;
        let color = cx.theme().danger;
        Some(
            div()
                .mx_3()
                .mt_3()
                .px_4()
                .py_2p5()
                .rounded_lg()
                .border_1()
                .border_color(color.opacity(0.35))
                .font_weight(FontWeight::SEMIBOLD)
                .bg(color.opacity(0.13))
                .text_color(color)
                .child(text),
        )
    }
}

impl Render for Overview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_error_panels(window, cx);

        let ops = self.ops.read(cx);
        let n = running_count(&self.rows, |job| ops.running(job).map(|r| r.kind));
        let tasks_label = if n > 0 { format!("任務 ⟳{n}") } else { "任務".to_string() };
        let root = self.layout.as_ref().map(|l| l.root().to_path_buf());
        let bar = h_flex()
            .gap_2()
            .px_3()
            .py_2p5()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .flex_shrink_0()
                    .text_lg()
                    .font_weight(FontWeight::BOLD)
                    .child("rustic-helper"),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .text_color(cx.theme().warning)
                    .truncate()
                    .children(self.notice.clone()),
            )
            .child(
                Button::new("new-job")
                    .flex_shrink_0()
                    .small()
                    .primary()
                    .label("新增 job")
                    .on_click(cx.listener(Self::go(Screen::NewJob))),
            )
            .child(
                Button::new("import")
                    .flex_shrink_0()
                    .small()
                    .label("匯入")
                    .on_click(cx.listener(Self::go(Screen::Import))),
            )
            .child(
                Button::new("tasks")
                    .flex_shrink_0()
                    .small()
                    .label(tasks_label)
                    .on_click(cx.listener(Self::go(Screen::Tasks {
                        job: None,
                        select: None,
                        back: Back::Overview,
                    }))),
            )
            .child(
                Button::new("settings")
                    .flex_shrink_0()
                    .small()
                    .label("設定")
                    .on_click(cx.listener(Self::go(Screen::Settings))),
            )
            .child(
                Button::new("refresh")
                    .flex_shrink_0()
                    .small()
                    .label("重新整理")
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            )
            .when_some(root, |bar, root| {
                bar.child(
                    Button::new("open-root")
                        .flex_shrink_0()
                        .small()
                        .label("開啟 log 資料夾")
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.open_path(root.clone(), cx)),
                        ),
                )
            });

        let body: AnyElement = if let Some((_, panel)) = &self.error_view {
            div().p_3().child(panel.clone()).into_any_element()
        } else if self.rows.is_empty() {
            let text = if self.loading {
                "讀取中…"
            } else {
                "尚無 job，請按「新增 job」建立，或按「匯入」從備份包還原"
            };
            div()
                .p_3()
                .text_color(cx.theme().muted_foreground)
                .child(text)
                .into_any_element()
        } else {
            let rows: Vec<Stateful<Div>> = self
                .rows
                .iter()
                .enumerate()
                .map(|(ix, r)| self.render_row(ix, r, window, cx))
                .collect();
            v_flex()
                .children(self.summary(cx))
                .child(
                    v_flex()
                        .mx_3()
                        .mt_3()
                        .border_1()
                        .border_color(cx.theme().border)
                        .rounded_lg()
                        .overflow_hidden()
                        .child(self.header(cx))
                        .children(rows),
                )
                .child(div().px_3().py_3().child(legend(cx)))
                .into_any_element()
        };

        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .text_sm()
            .child(bar)
            .when_some(self.tray_error_view.clone(), |v, panel| {
                v.child(div().flex_shrink_0().p_3().child(panel))
            })
            .when_some(self.settings_error_view.clone(), |v, panel| {
                v.child(div().flex_shrink_0().p_3().child(panel))
            })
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

    fn task(kind: TaskKind) -> RunningTask {
        RunningTask {
            id: format!("{}-1", kind.as_str()),
            kind,
            started: "2026-11-09 03:00:00".into(),
            log: "logs/x.log".into(),
            manual: false,
        }
    }

    fn row(name: &str, running: Vec<RunningTask>) -> JobRow {
        JobRow {
            name: name.into(),
            errors: vec![],
            days: vec![],
            last_success: None,
            stale: false,
            maint: MaintState::Never,
            running,
            latest_failed: false,
            bad_lines: 0,
            backup_schedule: None,
            maint_schedule: None,
            initialized: true,
            init_failed: false,
            exported: None,
        }
    }

    /// 失敗代表任務按鈕的 ⟳N 把 GUI 啟動、已留下執行中標記的任務算了兩次，
    /// 漏算標記還沒出現的 GUI 操作，或把空間用量算成任務。
    #[::core::prelude::v1::test]
    fn running_count_merges_gui_and_markers() {
        let rows = [
            row("a", vec![task(TaskKind::Backup)]),
            row("b", vec![task(TaskKind::Maintain)]),
            row("c", vec![]),
            row("d", vec![]),
        ];
        let gui = |job: &str| match job {
            "a" => Some(OpKind::Backup),
            "c" => Some(OpKind::Verify),
            "d" => Some(OpKind::Usage),
            _ => None,
        };
        assert_eq!(running_count(&rows, gui), 3);
        assert_eq!(running_count(&rows, |_| None), 2);
    }

    /// 失敗代表 CLI 的任務開始或結束時，閒置中的總覽要等滿 30 秒才更新。
    #[::core::prelude::v1::test]
    fn fingerprint_changes_on_task_start_and_finish() {
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout::new(dir.path().join("root"), dir.path().join("cfg"));
        let p = layout.job("j");
        p.create_dirs().unwrap();
        std::fs::write(p.helper_file(), "").unwrap();
        let before = fingerprint(&layout);
        assert_eq!(before.len(), 1);
        assert_eq!(fingerprint(&layout), before);
        std::fs::create_dir_all(p.running_dir()).unwrap();
        let started = fingerprint(&layout);
        assert_ne!(started, before);
        std::fs::write(p.history_file(), "{}\n").unwrap();
        assert_ne!(fingerprint(&layout), started);
    }

    /// 失敗代表某列的讀檔錯誤或無法解析的歷程行數沒有出現在錯誤圖示的提示上（設計 §7：不得靜默），
    /// 或多行的錯誤整段塞進提示的那一句話。
    #[::core::prelude::v1::test]
    fn row_errors_include_bad_lines() {
        let mut r = row("j", vec![]);
        assert_eq!(row_error_text(&r, None), None);
        r.bad_lines = 2;
        let (summary, detail) = row_error_text(&r, Some(PathBuf::from("h.jsonl"))).unwrap();
        assert_eq!(summary, "j：歷程有 2 筆無法解析：h.jsonl");
        assert_eq!(detail, "歷程有 2 筆無法解析：h.jsonl");
        r.errors = vec!["設定檔讀取失敗：壞了\n  | backup = [".into()];
        let (summary, detail) = row_error_text(&r, None).unwrap();
        assert_eq!(summary, "j：設定檔讀取失敗：壞了（共 2 項）");
        assert_eq!(detail, "設定檔讀取失敗：壞了\n  | backup = [\n歷程有 2 筆無法解析");
    }

    /// 失敗代表排程器異常時每一列都重複摘要列的錯誤、下次時間和 job 頁的寫法不同，
    /// 或縮短的文字沒有在 tooltip 留下 job 頁的完整說明與語氣。
    #[::core::prelude::v1::test]
    fn next_backup_text_short_with_full_tooltip() {
        let now = jiff::civil::datetime(2026, 11, 9, 1, 0, 0, 0);
        let next = SlotView::Next(jiff::civil::datetime(2026, 11, 9, 5, 0, 0, 0));
        assert_eq!(next_backup_text(None, Err("壞了".into()), now), (Some(Tone::Muted), "—".into(), None));
        assert_eq!(next_backup_text(Some(&next), Ok(()), now), (None, "今天 05:00".into(), None));
        assert_eq!(next_backup_text(None, Ok(()), now), (Some(Tone::Muted), "讀取中…".into(), None));
        for (view, short) in [
            (SlotView::Waiting { reason: "此 job 已有作業正在執行".into() }, "排程等待中"),
            (SlotView::NotInitialized, "尚未 init"),
            (SlotView::Unreadable("壞了".into()), "無法讀取 helper.toml"),
        ] {
            let (tone, full) = slot_text(Some(&view), Ok(()), now);
            assert_eq!(next_backup_text(Some(&view), Ok(()), now), (tone, short.into(), Some(full)));
        }
    }
}
