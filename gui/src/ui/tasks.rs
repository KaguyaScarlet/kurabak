//! 任務頁（設計 §6）：左側為所有 job 的任務列表，右側為選取任務的詳細與 log。

use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui_kit::component::button::*;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::searchable_list::SearchableListItem;
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::civil::{Date, DateTime};
use kurabak_core::history::TaskKind;
use kurabak_core::paths::Layout;

use crate::applog;
use crate::model::tasks::{
    TaskItem, TaskState, copy_text, group_label, load_items, read_full_log, read_log,
};
use crate::ui::error_panel::{ErrorPanel, compact_error_panel};
use crate::ui::log_view::{Jump, LogView};
use crate::ui::ops::{OpKind, OpsEvent, OpsState};
use crate::ui::overview::{BUSY_REFRESH_EVERY, REFRESH_EVERY};
use crate::ui::{Back, NavEvent, hover_fade};

/// 執行中任務的 log 重讀間隔。
const LOG_EVERY: Duration = Duration::from_secs(1);
/// 日期標題與任務列同高（`uniform_list` 要求每列等高）。
const ROW_H: f32 = 1.875;

impl EventEmitter<NavEvent> for TasksView {}

/// 列表的一列：日期標題，或 `items` 的索引。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    Header(String),
    Task(usize),
}

/// 「僅顯示失敗」留下的任務：失敗與異常中斷（使用者中止不算失敗，設計 §4.3）。
fn is_failure(state: TaskState) -> bool {
    matches!(state, TaskState::Failed | TaskState::Crashed)
}

/// 依篩選排出列表；`items` 已由 `load_items` 排好（執行中在前，其餘新到舊）。
pub fn build_rows(
    items: &[TaskItem],
    job: Option<&str>,
    only_failed: bool,
    today: Date,
) -> Vec<Row> {
    let mut rows = vec![];
    let mut group: Option<String> = None;
    for (i, it) in items.iter().enumerate() {
        if job.is_some_and(|j| j != it.job) || (only_failed && !is_failure(it.state)) {
            continue;
        }
        let label = if it.state == TaskState::Running {
            "執行中".to_string()
        } else {
            group_label(it.started.date(), today)
        };
        if group.as_ref() != Some(&label) {
            rows.push(Row::Header(label.clone()));
            group = Some(label);
        }
        rows.push(Row::Task(i));
    }
    rows
}

/// 選取的列要捲到列表頂端時的目標：它所屬的日期標題（設計 §5.3）。
pub fn scroll_target(rows: &[Row], row: usize) -> usize {
    rows[..=row]
        .iter()
        .rposition(|r| matches!(r, Row::Header(_)))
        .unwrap_or(row)
}

/// 錯誤面板的內容；沒有錯誤時為 `None`。
fn errors_text(errors: &[String]) -> Option<String> {
    match errors {
        [] => None,
        [one] => Some(format!("讀取執行紀錄失敗：{one}")),
        many => Some(format!(
            "讀取執行紀錄失敗（共 {} 項）：\n{}",
            many.len(),
            many.join("\n")
        )),
    }
}

/// 從任務頁重試時啟動的作業。
fn retry_kind(kind: TaskKind) -> OpKind {
    match kind {
        TaskKind::Backup => OpKind::Backup,
        TaskKind::Maintain => OpKind::Maintain,
        TaskKind::Verify => OpKind::Verify,
        // init 沿用已存在的密碼檔，重試不會換掉密碼
        TaskKind::Init => OpKind::Init,
    }
}

/// 選取任務、打開時 log 要捲到哪裡。
fn jump_for(state: TaskState) -> Jump {
    match state {
        TaskState::Running => Jump::Bottom,
        TaskState::Failed | TaskState::Crashed => Jump::FirstError,
        TaskState::Ok | TaskState::Cancelled => Jump::Top,
    }
}

fn now() -> DateTime {
    jiff::ZonedDateTime::now().datetime()
}

/// 一個 job 的備份來源；讀不到 rustic profile 時是錯誤訊息。
type Sources = HashMap<String, Result<String, String>>;

struct Loaded {
    items: Vec<TaskItem>,
    errors: Vec<String>,
    jobs: Vec<String>,
    sources: Sources,
}

fn load(layout: &Layout) -> Loaded {
    let (items, errors) = load_items(layout);
    let jobs = layout.job_names().unwrap_or_default();
    let sources = jobs
        .iter()
        .map(|name| {
            let s = kurabak_core::verbs::load_profile(layout, name)
                .map(|p| {
                    let list = p.sources();
                    if list.is_empty() {
                        "未設定".to_string()
                    } else {
                        list.join("、")
                    }
                })
                .map_err(|e| format!("{e:#}"));
            (name.clone(), s)
        })
        .collect();
    Loaded {
        items,
        errors,
        jobs,
        sources,
    }
}

/// 任務篩選下拉框的選項；`job` 為 `None` 即「所有任務」。
#[derive(Clone)]
struct JobOption {
    job: Option<String>,
    title: SharedString,
}

impl SearchableListItem for JobOption {
    type Value = Option<String>;

    fn title(&self) -> SharedString {
        self.title.clone()
    }

    fn value(&self) -> &Self::Value {
        &self.job
    }
}

/// 「所有任務」排第一，其後為各任務。
fn job_options(jobs: &[String]) -> Vec<JobOption> {
    let all = JobOption {
        job: None,
        title: "所有任務".into(),
    };
    std::iter::once(all)
        .chain(jobs.iter().map(|j| JobOption {
            job: Some(j.clone()),
            title: j.clone().into(),
        }))
        .collect()
}

type Key = (String, String);

fn key_of(it: &TaskItem) -> Key {
    (it.job.clone(), it.id.clone())
}

pub struct TasksView {
    layout: Option<Layout>,
    ops: Entity<OpsState>,
    back: Back,
    job_filter: Option<String>,
    only_failed: bool,
    items: Vec<TaskItem>,
    jobs: Vec<String>,
    job_select: Entity<SelectState<Vec<JobOption>>>,
    /// `jobs` 已變更、尚未同步到 `job_select`（`set_items` 需要 `Window`，留到 render 時處理）
    jobs_dirty: bool,
    sources: Sources,
    errors: Vec<String>,
    error_panel: Option<(String, Entity<ErrorPanel>)>,
    rows: Vec<Row>,
    selected: Option<Key>,
    /// 第一次讀取完成前：從其他頁面帶進來要選取的任務 id
    initial: Option<Option<String>>,
    /// 重試後要自動選取的執行中任務
    follow_new: Option<(String, TaskKind)>,
    list_scroll: UniformListScrollHandle,
    log: Entity<LogView>,
    log_seq: u64,
    log_reading: bool,
    search: Entity<InputState>,
    query: String,
    only_errors: bool,
    notice: Option<SharedString>,
    loaded_at: DateTime,
    loaded: bool,
    loading: bool,
    reload_again: bool,
    last_refresh: Instant,
    last_list_tick: Instant,
    _poll: Task<()>,
    _subs: Vec<Subscription>,
}

impl TasksView {
    /// `job` 為篩選的 job（`None` 為所有 job）；`select` 為要選取並捲到列表頂端的任務 id。
    pub fn new(
        layout: Option<Layout>,
        ops: Entity<OpsState>,
        job: Option<String>,
        select: Option<String>,
        back: Back,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("在 log 中搜尋…"));
        let job_select =
            cx.new(|cx| SelectState::new(job_options(&[]), None, window, cx).searchable(true));
        let poll = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(LOG_EVERY).await;
                if this.update(cx, |this, cx| this.tick(cx)).is_err() {
                    break;
                }
            }
        });
        let subs = vec![
            cx.subscribe(&search, |this, s, ev: &InputEvent, cx| {
                if let InputEvent::Change = ev {
                    this.query = s.read(cx).value().to_string();
                    this.sync_log_filter(cx);
                }
            }),
            cx.subscribe_in(
                &job_select,
                window,
                |this, _, ev: &SelectEvent<Vec<JobOption>>, window, cx| {
                    let SelectEvent::Confirm(job) = ev;
                    this.set_filter(job.clone().flatten(), this.only_failed, window, cx);
                },
            ),
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.refresh(cx);
                }
            }),
            cx.observe(&ops, |_, _, cx| cx.notify()),
            cx.subscribe(&ops, |this, _, ev: &OpsEvent, cx| {
                if let Some(msg) = ev.failure_notice() {
                    this.set_notice(msg, cx);
                }
                this.refresh(cx);
            }),
        ];
        let mut this = Self {
            layout,
            ops,
            back,
            job_filter: job,
            only_failed: false,
            items: vec![],
            jobs: vec![],
            job_select,
            jobs_dirty: true,
            sources: HashMap::new(),
            errors: vec![],
            error_panel: None,
            rows: vec![],
            selected: None,
            initial: Some(select),
            follow_new: None,
            list_scroll: UniformListScrollHandle::new(),
            log: cx.new(|_| LogView::new()),
            log_seq: 0,
            log_reading: false,
            search,
            query: String::new(),
            only_errors: false,
            notice: None,
            loaded_at: now(),
            loaded: false,
            loading: false,
            reload_again: false,
            last_refresh: Instant::now(),
            last_list_tick: Instant::now(),
            _poll: poll,
            _subs: subs,
        };
        this.refresh(cx);
        this
    }

    fn selected_item(&self) -> Option<&TaskItem> {
        let key = self.selected.as_ref()?;
        self.items
            .iter()
            .find(|it| it.job == key.0 && it.id == key.1)
    }

    fn selected_row(&self) -> Option<usize> {
        let key = self.selected.as_ref()?;
        self.rows.iter().position(|r| match r {
            Row::Task(i) => self.items[*i].job == key.0 && self.items[*i].id == key.1,
            Row::Header(_) => false,
        })
    }

    fn busy(&self, cx: &App) -> bool {
        self.ops.read(cx).any_running() || self.items.iter().any(|i| i.state == TaskState::Running)
    }

    /// 每 [`LOG_EVERY`] 一次：選取的任務執行中時重讀 log；列表照總覽的節奏重讀
    /// （有任務執行中每 [`BUSY_REFRESH_EVERY`]，閒置時每 [`REFRESH_EVERY`]）。
    fn tick(&mut self, cx: &mut Context<Self>) {
        if self
            .selected_item()
            .is_some_and(|i| i.state == TaskState::Running)
            && !self.log_reading
        {
            self.load_log(cx);
        }
        if self.last_list_tick.elapsed() < BUSY_REFRESH_EVERY {
            return;
        }
        self.last_list_tick = Instant::now();
        if self.busy(cx) || self.last_refresh.elapsed() >= REFRESH_EVERY {
            self.refresh(cx);
        }
    }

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
            let loaded = cx.background_spawn(async move { load(&layout) }).await;
            this.update(cx, |this, cx| {
                this.loading = false;
                this.loaded_at = at;
                this.apply(loaded, cx);
                if std::mem::take(&mut this.reload_again) {
                    this.refresh(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn apply(&mut self, loaded: Loaded, cx: &mut Context<Self>) {
        let prev_key = self.selected.clone();
        let prev_state = self.selected_item().map(|i| (i.state, i.finished));
        if loaded.errors != self.errors {
            for e in &loaded.errors {
                applog::line(&format!("任務頁：{e}"));
            }
        }
        self.items = loaded.items;
        self.errors = loaded.errors;
        if loaded.jobs != self.jobs {
            self.jobs = loaded.jobs;
            self.jobs_dirty = true;
        }
        self.sources = loaded.sources;
        self.loaded = true;
        self.rebuild_rows();

        if let Some(select) = self.initial.take() {
            let found = select.and_then(|id| {
                self.items
                    .iter()
                    .find(|it| it.id == id && self.job_filter.as_ref().is_none_or(|j| *j == it.job))
                    .map(key_of)
            });
            self.selected = found;
            match self.selected_row() {
                Some(row) => self
                    .list_scroll
                    .scroll_to_item_strict(scroll_target(&self.rows, row), ScrollStrategy::Top),
                None => self.selected = None,
            }
        }
        if let Some((job, kind)) = self.follow_new.clone() {
            let new = self.rows.iter().find_map(|r| match r {
                Row::Task(i) => {
                    let it = &self.items[*i];
                    (it.state == TaskState::Running && it.job == job && it.kind == kind)
                        .then(|| key_of(it))
                }
                Row::Header(_) => None,
            });
            if new.is_some() || self.ops.read(cx).running(&job).is_none() {
                self.follow_new = None;
            }
            if let Some(key) = new {
                self.selected = Some(key);
            }
        }
        self.ensure_selection();
        if self.selected != prev_key {
            self.on_selected(None, cx);
        } else if self.selected_item().map(|i| (i.state, i.finished)) != prev_state {
            // 執行中的任務結束了：重讀一次，捲動位置照舊
            self.load_log(cx);
        }
        cx.notify();
    }

    fn rebuild_rows(&mut self) {
        self.rows = build_rows(
            &self.items,
            self.job_filter.as_deref(),
            self.only_failed,
            self.loaded_at.date(),
        );
    }

    /// 選取的任務不在列表上時改選第一筆（列表空時為 `None`）。
    fn ensure_selection(&mut self) {
        if self.selected_row().is_some() {
            return;
        }
        self.selected = self.rows.iter().find_map(|r| match r {
            Row::Task(i) => Some(key_of(&self.items[*i])),
            Row::Header(_) => None,
        });
    }

    /// 選取改變後重讀 log，依任務狀態決定捲到哪裡。使用者點選（有 `window`）時一併清掉搜尋與
    /// 「僅顯示錯誤」；資料更新造成的改選則保留，輸入框的內容才會與篩選一致。
    fn on_selected(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        if let Some(window) = window {
            self.only_errors = false;
            if !self.query.is_empty() {
                self.query.clear();
                self.search.update(cx, |s, cx| s.set_value("", window, cx));
            }
            self.sync_log_filter(cx);
        }
        let jump = self
            .selected_item()
            .map_or(Jump::Top, |i| jump_for(i.state));
        self.log.update(cx, |l, cx| l.reset(jump, cx));
        self.load_log(cx);
    }

    fn sync_log_filter(&mut self, cx: &mut Context<Self>) {
        let (query, only_errors) = (self.query.clone(), self.only_errors);
        self.log
            .update(cx, |l, cx| l.set_filter(&query, only_errors, cx));
        cx.notify();
    }

    fn select_row(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Row::Task(i)) = self.rows.get(row) else {
            return;
        };
        let key = key_of(&self.items[*i]);
        if self.selected.as_ref() == Some(&key) {
            return;
        }
        self.selected = Some(key);
        self.on_selected(Some(window), cx);
        cx.notify();
    }

    /// 背景讀 log；讀完時若選取已改變則丟掉結果。
    fn load_log(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.selected_item().map(|i| i.log.clone()) else {
            return;
        };
        self.log_seq += 1;
        let seq = self.log_seq;
        self.log_reading = true;
        cx.spawn(async move |this, cx| {
            let res = cx.background_spawn(async move { read_log(&path) }).await;
            this.update(cx, |this, cx| {
                if this.log_seq != seq {
                    return;
                }
                this.log_reading = false;
                this.log.update(cx, |l, cx| l.set(res, cx));
            })
            .ok();
        })
        .detach();
    }

    /// 切換篩選：列表回到頂端（設計 §5.3）。
    fn set_filter(
        &mut self,
        job: Option<String>,
        only_failed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.job_filter = job;
        self.only_failed = only_failed;
        self.rebuild_rows();
        self.list_scroll
            .scroll_to_item_strict(0, ScrollStrategy::Top);
        let prev = self.selected.clone();
        self.ensure_selection();
        if self.selected != prev {
            self.on_selected(Some(window), cx);
        }
        cx.notify();
    }

    fn set_notice(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.notice = Some(text.into());
        cx.notify();
    }

    fn retry(&mut self, cx: &mut Context<Self>) {
        let Some(item) = self.selected_item() else {
            return;
        };
        let (job, task_kind) = (item.job.clone(), item.kind);
        let kind = retry_kind(task_kind);
        let res = self
            .ops
            .update(cx, |ops, cx| ops.start(job.clone(), kind, true, cx));
        match res {
            Ok(()) => {
                self.notice = None;
                self.follow_new = Some((job, task_kind));
                self.refresh(cx);
            }
            Err(e) => self.set_notice(format!("{job}：{}未啟動：{e}", kind.label()), cx),
        }
    }

    fn open_log(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.selected_item().map(|i| i.log.clone()) else {
            return;
        };
        if let Err(e) = super::open_path(&path) {
            let msg = format!("無法開啟 {}：{e}", path.display());
            applog::line(&msg);
            self.set_notice(msg, cx);
        }
    }

    /// 背景讀整個 log 檔（不是畫面上截斷後的內容）再放進剪貼簿。讀不到時剪貼簿內容照樣
    /// 附上原因，並顯示在提示列。
    fn copy(&mut self, cx: &mut Context<Self>) {
        let Some(item) = self.selected_item().cloned() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let path = item.log.clone();
            let log = cx
                .background_spawn(async move { read_full_log(&path) })
                .await;
            this.update(cx, |this, cx| {
                if let Err(e) = &log {
                    let msg = format!("複製時無法讀取完整 log：{e}");
                    applog::line(&format!("{}：{msg}", item.job));
                    this.set_notice(msg, cx);
                }
                cx.write_to_clipboard(ClipboardItem::new_string(copy_text(&item, &log)));
            })
            .ok();
        })
        .detach();
    }

    fn sync_job_select(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.jobs_dirty) {
            return;
        }
        let (options, filter) = (job_options(&self.jobs), self.job_filter.clone());
        self.job_select.update(cx, |s, cx| {
            s.set_items(options, window, cx);
            s.set_selected_value(&filter, window, cx);
        });
    }

    fn sync_error_panel(&mut self, cx: &mut Context<Self>) {
        let Some(text) = errors_text(&self.errors) else {
            self.error_panel = None;
            return;
        };
        if self.error_panel.as_ref().map(|(k, _)| k) != Some(&text) {
            let panel = compact_error_panel(&text, cx);
            self.error_panel = Some((text, panel));
        }
    }

    /// GUI 啟動的備份的進度（百分比）；其他任務為 `None`。
    fn gui_progress(&self, it: &TaskItem, cx: &App) -> Option<f64> {
        if it.state != TaskState::Running || it.kind != TaskKind::Backup {
            return None;
        }
        let run = self.ops.read(cx).running(&it.job)?;
        (run.kind == OpKind::Backup).then_some(run.progress.as_ref()?.percent)
    }

    fn top_bar(&self, cx: &mut Context<Self>) -> Div {
        let back_label = match &self.back {
            Back::Overview => "← 總覽".to_string(),
            Back::Job(j) => format!("← {j}"),
        };
        let back = self.back.screen();
        h_flex()
            .gap_2()
            .px_3()
            .py_2p5()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                Button::new("back")
                    .flex_shrink_0()
                    .small()
                    .label(back_label)
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(NavEvent::Go(back.clone())))),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .font_weight(FontWeight::BOLD)
                    .child("執行紀錄"),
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
            // Select 的最外層是 `size_full()`，`.w()` 只套到內層輸入框，寬度要由外層 div 限制
            .child(
                div().flex_shrink_0().w(rems(12.)).child(
                    Select::new(&self.job_select)
                        .small()
                        .search_placeholder("搜尋任務…")
                        .menu_max_h(rems(20.)),
                ),
            )
            .child(
                Button::new("only-failed")
                    .flex_shrink_0()
                    .small()
                    .label("僅顯示失敗")
                    .selected(self.only_failed)
                    .toggled(self.only_failed)
                    .on_click(cx.listener(|this, _, window, cx| {
                        let job = this.job_filter.clone();
                        this.set_filter(job, !this.only_failed, window, cx)
                    })),
            )
    }

    fn render_row(&self, ix: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        match &self.rows[ix] {
            Row::Header(label) => div()
                .w_full()
                .h(rems(ROW_H))
                .px_3()
                .flex()
                .items_center()
                .bg(theme.muted)
                .border_b_1()
                .border_color(theme.border)
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.muted_foreground)
                .child(label.clone())
                .into_any_element(),
            Row::Task(i) => {
                let it = &self.items[*i];
                let selected = self
                    .selected
                    .as_ref()
                    .is_some_and(|k| k.0 == it.job && k.1 == it.id);
                let (icon, icon_color) = match it.state {
                    TaskState::Running => ("⟳", theme.foreground),
                    TaskState::Ok => ("✔", theme.success),
                    TaskState::Failed | TaskState::Crashed => ("✘", theme.danger),
                    TaskState::Cancelled => ("✘", theme.muted_foreground),
                };
                let result = match self.gui_progress(it, cx) {
                    Some(p) => format!("{p:.0}%"),
                    None => it.result_text(),
                };
                let when = format!(
                    "{:02}:{:02}　{result}",
                    it.started.hour(),
                    it.started.minute()
                );
                let result_color = if is_failure(it.state) {
                    theme.danger
                } else {
                    theme.foreground
                };
                let (list_active, list_hover, border, muted) = (
                    theme.list_active,
                    theme.list_hover,
                    theme.border,
                    theme.muted_foreground,
                );
                let row = h_flex()
                    .id(("task-row", ix))
                    .w_full()
                    .h(rems(ROW_H))
                    .px_3()
                    .gap_2()
                    .border_b_1()
                    .border_color(border)
                    .cursor_pointer();
                let row = if selected {
                    row.bg(list_active)
                } else {
                    hover_fade(
                        row,
                        format!("task-row-{}-{}", it.job, it.id),
                        list_hover,
                        window,
                        cx,
                    )
                };
                row.child(
                    div()
                        .w(rems(0.875))
                        .flex_shrink_0()
                        .text_color(icon_color)
                        .child(icon),
                )
                .child(
                    div()
                        .w(rems(5.))
                        .flex_shrink_0()
                        .truncate()
                        .font_weight(FontWeight::BOLD)
                        .child(it.job.clone()),
                )
                .child(div().w(rems(2.75)).flex_shrink_0().child(it.kind.label()))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(result_color)
                        .child(when),
                )
                .child(
                    div()
                        .w(rems(4.5))
                        .flex_shrink_0()
                        .text_right()
                        .text_color(muted)
                        .child(it.duration_text(self.loaded_at)),
                )
                .on_click(cx.listener(move |this, _, window, cx| this.select_row(ix, window, cx)))
                .into_any_element()
            }
        }
    }

    fn render_list(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.rows.is_empty() {
            let text = if !self.loaded {
                "讀取中…"
            } else if self.items.is_empty() {
                "尚無執行紀錄"
            } else {
                "無符合條件的執行紀錄"
            };
            return div()
                .p_3()
                .text_color(cx.theme().muted_foreground)
                .child(text)
                .into_any_element();
        }
        uniform_list(
            "task-list",
            self.rows.len(),
            cx.processor(|this, range: std::ops::Range<usize>, window, cx| {
                range
                    .map(|ix| this.render_row(ix, window, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.list_scroll)
        .size_full()
        .into_any_element()
    }

    fn render_detail(&self, log: AnyElement, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let Some(it) = self.selected_item() else {
            let text = if self.loaded {
                "無執行紀錄"
            } else {
                "讀取中…"
            };
            return div()
                .p_3()
                .text_color(theme.muted_foreground)
                .child(text)
                .into_any_element();
        };
        let progress = self.gui_progress(it, cx);
        let title_color = match it.state {
            TaskState::Ok => theme.success,
            TaskState::Failed | TaskState::Crashed => theme.danger,
            TaskState::Running => theme.foreground,
            TaskState::Cancelled => theme.muted_foreground,
        };
        let title = match progress {
            Some(p) => format!("{}　{p:.0}%", it.title()),
            None => it.title(),
        };
        let s = it.started;
        let started = format!(
            "{}/{} {:02}:{:02}:{:02}",
            s.month(),
            s.day(),
            s.hour(),
            s.minute(),
            s.second()
        );
        let (source, source_color) = match self.sources.get(&it.job) {
            Some(Ok(s)) => (s.clone(), theme.foreground),
            Some(Err(e)) => (e.clone(), theme.danger),
            None => ("—".to_string(), theme.muted_foreground),
        };
        let result = match it.kind {
            TaskKind::Verify => Some(("結果", it.summary.clone())),
            TaskKind::Backup => Some(("新增資料", it.added.clone())),
            TaskKind::Init | TaskKind::Maintain => None,
        };
        let muted = theme.muted_foreground;
        let pair = |label: &'static str, value: String, color: Hsla| {
            h_flex()
                .flex_1()
                .min_w_0()
                .gap_2()
                .items_start()
                .child(
                    div()
                        .w(rems(3.5))
                        .flex_shrink_0()
                        .text_color(muted)
                        .child(label),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .line_clamp(2)
                        .text_color(color)
                        .child(value),
                )
        };
        let fg = theme.foreground;
        let kv = v_flex()
            .gap_1()
            .text_sm()
            .child(
                h_flex()
                    .gap_4()
                    .child(pair("開始", started, fg))
                    .child(pair("耗時", it.duration_text(now()), fg)),
            )
            .child(
                h_flex()
                    .gap_4()
                    .items_start()
                    .child(pair("來源", source, source_color))
                    .children(
                        result.map(|(label, v)| pair(label, v.unwrap_or_else(|| "—".into()), fg)),
                    ),
            );
        let can_retry = is_failure(it.state);
        // 任務紀錄不知道是哪個程式啟動的；同一個 job 正在跑同種的 GUI 作業，就當成是它。
        let gui_run = it.state == TaskState::Running
            && self
                .ops
                .read(cx)
                .running(&it.job)
                .is_some_and(|r| retry_kind(it.kind) == r.kind);
        let abort = gui_run
            .then(|| OpsState::abort_button(&self.ops, &it.job, cx))
            .flatten();
        let tools = h_flex()
            .gap_2()
            .child(div().w(rems(13.75)).child(Input::new(&self.search).small()))
            .child(
                Button::new("only-errors")
                    .small()
                    .label("僅顯示錯誤")
                    .selected(self.only_errors)
                    .toggled(self.only_errors)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.only_errors = !this.only_errors;
                        this.sync_log_filter(cx);
                    })),
            )
            .child(
                Button::new("copy")
                    .small()
                    .label("複製")
                    .on_click(cx.listener(|this, _, _, cx| this.copy(cx))),
            )
            .child(
                Button::new("open-file")
                    .small()
                    .label("開啟檔案")
                    .on_click(cx.listener(|this, _, _, cx| this.open_log(cx))),
            )
            .when(can_retry, |bar| {
                bar.child(
                    Button::new("retry")
                        .small()
                        .label("重試")
                        .on_click(cx.listener(|this, _, _, cx| this.retry(cx))),
                )
            })
            .children(abort);
        v_flex()
            .size_full()
            .min_w_0()
            .p_3()
            .gap_2()
            .child(
                div()
                    .text_lg()
                    .font_weight(FontWeight::BOLD)
                    .text_color(title_color)
                    .child(title),
            )
            .when_some(progress, |col, p| {
                col.child(Progress::new("task-progress").value(p as f32))
            })
            .child(kv)
            .child(tools)
            .child(log)
            .into_any_element()
    }
}

impl Render for TasksView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_job_select(window, cx);
        self.sync_error_panel(cx);
        let bar = self.top_bar(cx);
        let body: AnyElement = if self.layout.is_none() {
            div()
                .p_3()
                .text_color(cx.theme().danger)
                .child("找不到資料目錄，無法讀取執行紀錄")
                .into_any_element()
        } else {
            let left = v_flex()
                .w(relative(0.45))
                .flex_shrink_0()
                .h_full()
                .border_1()
                .rounded_lg()
                .overflow_hidden()
                .border_color(cx.theme().border)
                .when_some(self.error_panel.as_ref(), |col, (_, panel)| {
                    col.child(div().p_2().child(panel.clone()))
                })
                .child(div().flex_1().min_h_0().child(self.render_list(cx)));
            let detail_id = ElementId::Name(format!("task-detail-{:?}", self.selected).into());
            let log = AnyView::from(self.log.clone())
                .cached(StyleRefinement::default().flex_1().min_h_0().w_full())
                .into_any_element();
            h_flex()
                .size_full()
                .items_start()
                .gap_3()
                .p_3()
                .child(left)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .border_1()
                        .rounded_lg()
                        .overflow_hidden()
                        .border_color(cx.theme().border)
                        .child(crate::ui::fade_in(detail_id, self.render_detail(log, cx))),
                )
                .into_any_element()
        };
        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .text_sm()
            .child(bar)
            .child(div().flex_1().min_h_0().child(body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::{date, datetime};
    use std::path::PathBuf;

    fn item(job: &str, id: &str, state: TaskState, day: i8, hour: i8) -> TaskItem {
        let started = datetime(2026, 11, day, hour, 0, 0, 0);
        TaskItem {
            job: job.into(),
            id: id.into(),
            kind: TaskKind::Backup,
            started,
            finished: (state != TaskState::Running).then_some(started),
            state,
            reason: None,
            error: None,
            log: PathBuf::from("l.log"),
            manual: false,
            added: None,
            snapshot: None,
            summary: None,
        }
    }

    fn sample() -> Vec<TaskItem> {
        vec![
            item("a", "r", TaskState::Running, 10, 9),
            item("a", "t2", TaskState::Ok, 10, 3),
            item("b", "t1", TaskState::Failed, 10, 2),
            item("a", "y1", TaskState::Crashed, 9, 3),
            item("b", "y0", TaskState::Cancelled, 9, 1),
            item("a", "o1", TaskState::Failed, 7, 3),
        ]
    }

    /// 失敗代表列表的日期分組、篩選 job 或「僅顯示失敗」與設計不同
    /// （使用者中止不算失敗；異常中斷算失敗；執行中的任務自成一組）。
    #[::core::prelude::v1::test]
    fn rows_group_and_filter() {
        let items = sample();
        let today = date(2026, 11, 10);
        let h = |s: &str| Row::Header(s.into());
        assert_eq!(
            build_rows(&items, None, false, today),
            [
                h("執行中"),
                Row::Task(0),
                h("今天"),
                Row::Task(1),
                Row::Task(2),
                h("昨天 11/9"),
                Row::Task(3),
                Row::Task(4),
                h("11/7"),
                Row::Task(5),
            ]
        );
        assert_eq!(
            build_rows(&items, Some("b"), false, today),
            [h("今天"), Row::Task(2), h("昨天 11/9"), Row::Task(4)]
        );
        assert_eq!(
            build_rows(&items, None, true, today),
            [
                h("今天"),
                Row::Task(2),
                h("昨天 11/9"),
                Row::Task(3),
                h("11/7"),
                Row::Task(5)
            ]
        );
    }

    /// 失敗代表從其他頁面進入任務頁時，選取的任務沒有連同它的日期標題捲到列表頂端。
    #[::core::prelude::v1::test]
    fn scroll_target_is_date_header() {
        let rows = build_rows(&sample(), None, false, date(2026, 11, 10));
        assert_eq!(scroll_target(&rows, 4), 2);
        assert_eq!(scroll_target(&rows, 7), 5);
        assert_eq!(scroll_target(&rows, 1), 0);
        assert_eq!(scroll_target(&rows, 9), 8);
    }

    /// 失敗代表重試啟動的作業與任務種類不符、失敗的 init 不能從任務頁重試，
    /// 或打開失敗的任務時 log 沒有捲到第一個錯誤行。
    #[::core::prelude::v1::test]
    fn retry_kinds_and_jumps() {
        assert_eq!(retry_kind(TaskKind::Backup), OpKind::Backup);
        assert_eq!(retry_kind(TaskKind::Maintain), OpKind::Maintain);
        assert_eq!(retry_kind(TaskKind::Verify), OpKind::Verify);
        assert_eq!(retry_kind(TaskKind::Init), OpKind::Init);
        assert_eq!(jump_for(TaskState::Failed), Jump::FirstError);
        assert_eq!(jump_for(TaskState::Crashed), Jump::FirstError);
        assert_eq!(jump_for(TaskState::Running), Jump::Bottom);
        assert_eq!(jump_for(TaskState::Ok), Jump::Top);
    }

    /// 失敗代表任務讀取錯誤沒有出現在畫面上（設計 §7：不得靜默），或沒有標明是讀取執行紀錄失敗。
    #[::core::prelude::v1::test]
    fn errors_summary() {
        assert_eq!(errors_text(&[]), None);
        assert_eq!(
            errors_text(&["a：壞了".into()]).unwrap(),
            "讀取執行紀錄失敗：a：壞了"
        );
        let t = errors_text(&["a：壞了\n第二行".into(), "b：也壞了".into()]).unwrap();
        assert_eq!(
            t,
            "讀取執行紀錄失敗（共 2 項）：\na：壞了\n第二行\nb：也壞了"
        );
    }
}
