//! job 頁（設計 §5.5）：操作按鈕、唯讀的概況、30 天備份格子與最近任務。資料只讀本機檔案，
//! 空間用量除外（使用者按下「查詢空間用量」才連遠端）。

use std::path::PathBuf;
use std::time::Instant;

use gpui_kit::component::button::*;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::civil::DateTime;
use rustic_helper::history::TaskKind;
use rustic_helper::paths::Layout;

use crate::applog;
use crate::model::job::{
    JobPage, UsageText, load_page, recent_when, usage_text,
};
use crate::model::overview::{MaintLink, maint_text, schedule_text, when_text};
use crate::model::tasks::TaskState;
use crate::ui::error_panel::{ErrorPanel, compact_error_panel};
use crate::ui::grid::{backup_grid, legend, tone_color};
use crate::ui::ops::{OpKind, OpsEvent, OpsState, can_start};
use crate::ui::scheduler::{self, slot_text};
use crate::ui::overview::{
    BUSY_REFRESH_EVERY, Fingerprint, REFRESH_EVERY, backup_run_label, fingerprint, run_button,
    running_backup,
};
use crate::ui::{Back, NavEvent, Screen};

const LABEL_W: f32 = 96.;

impl EventEmitter<NavEvent> for JobView {}

pub struct JobView {
    layout: Option<Layout>,
    name: String,
    ops: Entity<OpsState>,
    page: Option<JobPage>,
    loaded_at: DateTime,
    loading: bool,
    /// 讀取中又被要求重新讀取：讀取開始後才寫入的檔案要再讀一次
    reload_again: bool,
    last_refresh: Instant,
    /// 上一次讀取後的 [`fingerprint`]
    fingerprint: Fingerprint,
    /// 正在背景比對 fingerprint
    checking: bool,
    notice: Option<SharedString>,
    /// 讀檔錯誤的面板與空間用量失敗的面板，以內容為鍵，內容不變就沿用（保留選取狀態）。
    error_view: Option<(String, Entity<ErrorPanel>)>,
    usage_error: Option<(String, Entity<ErrorPanel>)>,
    _poll: Task<()>,
    _subs: Vec<Subscription>,
}

fn now() -> DateTime {
    jiff::Zoned::now().datetime()
}

/// 頁面上方錯誤面板的內容，每項一句；`history_file` 用來指出無法解析的歷程在哪裡。
fn page_errors(page: &JobPage, history_file: Option<PathBuf>) -> Vec<String> {
    let mut items = page.row.errors.clone();
    if page.row.bad_lines > 0 {
        let mut s = format!("歷程有 {} 筆無法解析", page.row.bad_lines);
        if let Some(p) = history_file {
            s.push_str(&format!("：{}", p.display()));
        }
        items.push(s);
    }
    items.extend(page.task_errors.iter().cloned());
    if let Err(e) = &page.settings {
        items.push(format!("rustic profile 讀取失敗：{e}"));
    }
    items
}

/// 錯誤面板的一句話與完整內容；沒有錯誤時為 `None`。
fn errors_text(errors: &[String]) -> Option<(String, String)> {
    let first = errors.first()?.lines().next().unwrap_or_default();
    let summary = match errors.len() {
        1 => first.to_string(),
        n => format!("{first}（共 {n} 項）"),
    };
    Some((summary, errors.join("\n")))
}

impl JobView {
    pub fn new(
        layout: Option<Layout>,
        name: String,
        ops: Entity<OpsState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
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
            name,
            ops,
            page: None,
            loaded_at: now(),
            loading: false,
            reload_again: false,
            last_refresh: Instant::now(),
            fingerprint: Fingerprint::default(),
            checking: false,
            notice: None,
            error_view: None,
            usage_error: None,
            _poll: poll,
            _subs: subs,
        };
        this.refresh(cx);
        this
    }

    fn busy(&self, cx: &App) -> bool {
        self.ops.read(cx).running(&self.name).is_some()
            || self.page.as_ref().is_some_and(|p| !p.row.running.is_empty())
    }

    /// 與總覽相同：執行中每 [`BUSY_REFRESH_EVERY`] 重讀，閒置時只比對 [`fingerprint`]，
    /// 最久 [`REFRESH_EVERY`] 重讀一次。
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

    /// 重讀這個 job 的本機狀態，在背景執行。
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
        let name = self.name.clone();
        cx.spawn(async move |this, cx| {
            let at = now();
            let (page, fp) = cx
                .background_spawn(async move {
                    // 放在 load_page 之前：讀取期間開始或結束的任務，下一次 tick 比對會不同而重讀
                    let fp = fingerprint(&layout);
                    (load_page(&layout, &name, at), fp)
                })
                .await;
            this.update(cx, |this, cx| {
                this.fingerprint = fp;
                this.loading = false;
                this.loaded_at = at;
                if std::mem::take(&mut this.reload_again) {
                    this.refresh(cx);
                }
                let errors = page_errors(&page, None);
                let old = this.page.as_ref().map(|p| page_errors(p, None));
                if !errors.is_empty() && old.as_ref() != Some(&errors) {
                    applog::line(&format!("{}：job 頁讀取錯誤：{}", this.name, errors.join("；")));
                }
                this.page = Some(page);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn set_notice(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.notice = Some(text.into());
        cx.notify();
    }

    /// 被擋下或無法啟動時，原因顯示在上方的提示列。
    fn start_op(&mut self, kind: OpKind, cx: &mut Context<Self>) {
        let job = self.name.clone();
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
            Ok(()) => {
                self.notice = None;
                self.refresh(cx);
            }
            Err(e) => self.set_notice(format!("{job}：{}未啟動：{e}", kind.label()), cx),
        }
    }

    fn open_logs(&mut self, cx: &mut Context<Self>) {
        let Some(layout) = &self.layout else {
            return self.set_notice("找不到資料目錄，無法開啟 log 資料夾", cx);
        };
        let path = layout.job(&self.name).logs_dir();
        if let Err(e) = super::open_path(&path) {
            let msg = format!("無法開啟 {}：{e}", path.display());
            applog::line(&msg);
            self.set_notice(msg, cx);
        }
    }

    fn go(screen: Screen) -> impl Fn(&mut Self, &ClickEvent, &mut Window, &mut Context<Self>) {
        move |_, _, _, cx| cx.emit(NavEvent::Go(screen.clone()))
    }

    fn tasks_screen(&self, select: Option<String>) -> Screen {
        Screen::Tasks {
            job: Some(self.name.clone()),
            select,
            back: Back::Job(self.name.clone()),
        }
    }

    /// 錯誤面板依目前的資料建立或沿用。
    fn sync_error_panels(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let errors = match (&self.layout, &self.page) {
            (None, _) => vec!["找不到資料目錄，無法讀取 job".to_string()],
            (Some(l), Some(p)) => page_errors(p, Some(l.job(&self.name).history_file())),
            (Some(_), None) => vec![],
        };
        self.error_view = errors_text(&errors).map(|(summary, detail)| {
            let key = format!("{summary}\n{detail}");
            match self.error_view.take() {
                Some((k, p)) if k == key => (k, p),
                _ => (key, compact_error_panel(&summary, &detail, window, cx)),
            }
        });

        let querying = self.querying(cx);
        let failed = match usage_text(querying, self.ops.read(cx).usage(&self.name)) {
            UsageText::Failed(e) => Some(e),
            _ => None,
        };
        self.usage_error = failed.map(|detail| {
            let first = detail.lines().next().unwrap_or_default();
            let summary = format!("查詢失敗：{first}");
            match self.usage_error.take() {
                Some((k, p)) if k == detail => (k, p),
                _ => {
                    let panel = compact_error_panel(&summary, &detail, window, cx);
                    (detail, panel)
                }
            }
        });
    }

    fn querying(&self, cx: &App) -> bool {
        self.ops.read(cx).running(&self.name).is_some_and(|r| r.kind == OpKind::Usage)
    }

    fn top_bar(&self, cx: &mut Context<Self>) -> Div {
        h_flex()
            .gap_2()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                Button::new("back")
                    .flex_shrink_0()
                    .small()
                    .label("← 總覽")
                    .on_click(cx.listener(Self::go(Screen::Overview))),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .font_weight(FontWeight::BOLD)
                    .child(self.name.clone()),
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
                Button::new("open-logs")
                    .flex_shrink_0()
                    .small()
                    .label("開啟 log 資料夾")
                    .on_click(cx.listener(|this, _, _, cx| this.open_logs(cx))),
            )
    }

    /// 可啟動時為一般按鈕；被 [`can_start`] 擋下時停用，滑過顯示原因。
    /// 備份、維護的排程等待中時文字改為 `排程等待中`。
    fn op_button(&self, kind: OpKind, label: &'static str, cx: &mut Context<Self>) -> AnyElement {
        let gui = self.ops.read(cx).running(&self.name).map(|r| r.kind);
        let cli = self.page.as_ref().map(|p| p.row.running.as_slice()).unwrap_or_default();
        let blocked = can_start(&self.name, kind, gui, cli).err();
        let text = match kind {
            OpKind::Backup => scheduler::run_now_label(cx, &self.name, TaskKind::Backup, label),
            OpKind::Maintain => scheduler::run_now_label(cx, &self.name, TaskKind::Maintain, label),
            OpKind::Verify | OpKind::Usage => label,
        };
        Button::new(label)
            .small()
            .label(text)
            .disabled(blocked.is_some())
            .when_some(blocked, |b, why| b.tooltip(why))
            .on_click(cx.listener(move |this, _, _, cx| this.start_op(kind, cx)))
            .into_any_element()
    }

    fn ops_bar(&self, cx: &mut Context<Self>) -> Div {
        let gui = self.ops.read(cx).running(&self.name).map(|r| (r.kind, r.progress));
        let cli = self.page.as_ref().map(|p| p.row.running.clone()).unwrap_or_default();
        let cli_of = |kind: TaskKind| cli.iter().find(|t| t.kind == kind).map(|t| t.id.clone());

        let gui_backup = gui.filter(|(k, _)| *k == OpKind::Backup).map(|(_, p)| p);
        let cli_backup = running_backup(&cli).map(|t| t.id.clone());
        let backup = if gui_backup.is_some() || cli_backup.is_some() {
            let (label, pct) = backup_run_label(gui_backup);
            run_button("backup-run", label, pct, self.tasks_screen(cli_backup), cx)
        } else {
            self.op_button(OpKind::Backup, "立即備份", cx)
        };

        let cli_maint = cli_of(TaskKind::Maintain);
        let maint = if gui.is_some_and(|(k, _)| k == OpKind::Maintain) || cli_maint.is_some() {
            run_button("maint-run", "⟳ 維護中".into(), 0., self.tasks_screen(cli_maint), cx)
        } else {
            self.op_button(OpKind::Maintain, "立即維護", cx)
        };

        let cli_verify = cli_of(TaskKind::Verify);
        let verify = if gui.is_some_and(|(k, _)| k == OpKind::Verify) || cli_verify.is_some() {
            run_button("verify-run", "⟳ verify 中".into(), 0., self.tasks_screen(cli_verify), cx)
        } else {
            self.op_button(OpKind::Verify, "verify", cx)
        };

        let usage = if self.querying(cx) {
            Button::new("usage-run")
                .small()
                .label("查詢空間用量")
                .loading(true)
                .into_any_element()
        } else {
            self.op_button(OpKind::Usage, "查詢空間用量", cx)
        };

        h_flex()
            .gap_2()
            .px_3()
            .py_2()
            .flex_wrap()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(backup)
            .child(maint)
            .child(verify)
            .child(usage)
            .child(
                Button::new("restore")
                    .small()
                    .label("還原")
                    .on_click(cx.listener(Self::go(Screen::Restore(self.name.clone())))),
            )
            .children(
                OpsState::abort_button(&self.ops, &self.name, cx)
                    .map(|b| div().ml_auto().child(b)),
            )
    }

    fn section(title: impl IntoElement, cx: &App) -> Div {
        v_flex()
            .gap_2()
            .p_3()
            .border_1()
            .rounded_md()
            .border_color(cx.theme().border)
            .child(title)
    }

    fn heading(text: &'static str) -> Div {
        div().font_weight(FontWeight::SEMIBOLD).child(text)
    }

    fn kv(label: &'static str, value: impl IntoElement, cx: &App) -> Div {
        h_flex()
            .items_start()
            .gap_4()
            .child(
                div()
                    .w(px(LABEL_W))
                    .flex_shrink_0()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(cx.theme().muted_foreground)
                    .child(label),
            )
            .child(div().flex_1().min_w_0().child(value))
    }

    fn overview_section(&self, page: &JobPage, cx: &mut Context<Self>) -> Div {
        let row = &page.row;
        let now = self.loaded_at;
        let theme = cx.theme();
        let (warn, muted, danger, fg) =
            (theme.warning, theme.muted_foreground, theme.danger, theme.foreground);

        let last = match row.last_success {
            Some(t) => div().text_color(if row.stale { warn } else { fg }).child(when_text(t, now)),
            None => div().text_color(muted).child("尚無成功紀錄"),
        };

        let (maint, link) = maint_text(&row.maint, row.maint_schedule.as_deref());
        let maint_el = div()
            .id("maint")
            .text_color(tone_color(maint.tone, cx))
            .child(maint.text);
        // 結果來自 status.toml（MaintLink::Job）時已在 job 頁，不再連結
        let maint_el = match link {
            Some(MaintLink::Task(id)) => maint_el
                .cursor_pointer()
                .hover(|s| s.underline())
                .on_click(cx.listener(Self::go(self.tasks_screen(Some(id)))))
                .into_any_element(),
            _ => maint_el.into_any_element(),
        };

        let schedule = |raw: Option<&str>| match raw {
            Some(raw) => h_flex().flex_wrap().child(schedule_text(raw)),
            None => h_flex().text_color(danger).child("無法讀取 helper.toml"),
        };

        let next_run = |kind: TaskKind| {
            let view = scheduler::slot(cx, &self.name, kind);
            let (tone, text) = slot_text(view.as_ref(), scheduler::health(cx), now);
            let color = tone.map_or(fg, |t| tone_color(t, cx));
            div().text_color(color).child(text)
        };
        let (next_backup, next_maint) = (next_run(TaskKind::Backup), next_run(TaskKind::Maintain));

        let setting = |f: fn(&crate::model::job::Settings) -> &String| match &page.settings {
            Ok(s) => div().child(f(s).clone()),
            Err(_) => div().text_color(danger).child("無法讀取 rustic profile"),
        };

        let usage: AnyElement = match usage_text(self.querying(cx), self.ops.read(cx).usage(&self.name)) {
            UsageText::NotQueried => div().text_color(muted).child("未查詢").into_any_element(),
            UsageText::Querying => div().text_color(muted).child("查詢中…").into_any_element(),
            UsageText::Done(t) => div().child(t).into_any_element(),
            UsageText::Failed(_) => match &self.usage_error {
                Some((_, panel)) => panel.clone().into_any_element(),
                None => div().into_any_element(),
            },
        };

        Self::section(Self::heading("概況"), cx)
            .child(
                v_flex()
                    .gap_2()
                    .child(Self::kv("上次成功備份", last, cx))
                    .child(Self::kv("維護", maint_el, cx))
                    .child(Self::kv("備份排程", schedule(row.backup_schedule.as_deref()), cx))
                    .child(Self::kv("維護排程", schedule(row.maint_schedule.as_deref()), cx))
                    .child(Self::kv("下次備份", next_backup, cx))
                    .child(Self::kv("下次維護", next_maint, cx))
                    .child(Self::kv("備份來源", setting(|s| &s.sources), cx))
                    .child(Self::kv("Repository", setting(|s| &s.repository), cx))
                    .child(Self::kv("保留策略", setting(|s| &s.keep), cx))
                    .child(Self::kv("頻寬上限", setting(|s| &s.bwlimit), cx))
                    .child(Self::kv("空間用量", usage, cx)),
            )
            .child(
                div()
                    .pt_1()
                    .text_xs()
                    .text_color(muted)
                    .child("設定的修改將於第二階段提供。"),
            )
    }

    fn recent_section(&self, page: &JobPage, cx: &mut Context<Self>) -> Div {
        let title = h_flex()
            .justify_between()
            .child(Self::heading("最近任務"))
            .child(
                div()
                    .id("view-all")
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .cursor_pointer()
                    .hover(|s| s.underline())
                    .child("檢視全部 ›")
                    .on_click(cx.listener(Self::go(self.tasks_screen(None)))),
            );
        let theme = cx.theme();
        let (list_hover, muted, danger, success, fg) =
            (theme.list_hover, theme.muted_foreground, theme.danger, theme.success, theme.foreground);
        let rows: Vec<AnyElement> = page
            .recent
            .iter()
            .enumerate()
            .map(|(ix, it)| {
                let (icon, icon_color) = match it.state {
                    TaskState::Running => ("⟳", fg),
                    TaskState::Ok => ("✔", success),
                    TaskState::Failed | TaskState::Crashed => ("✘", danger),
                    TaskState::Cancelled => ("✘", muted),
                };
                let failed = matches!(it.state, TaskState::Failed | TaskState::Crashed);
                h_flex()
                    .id(("recent", ix))
                    .w_full()
                    .px_1()
                    .py_1()
                    .gap_2()
                    .rounded_sm()
                    .cursor_pointer()
                    .hover(move |s| s.bg(list_hover))
                    .child(div().w(px(14.)).flex_shrink_0().text_color(icon_color).child(icon))
                    .child(div().w(px(86.)).flex_shrink_0().child(recent_when(it.started, self.loaded_at)))
                    .child(div().w(px(44.)).flex_shrink_0().child(it.kind.label()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .when(failed, |d| d.text_color(danger))
                            .child(it.result_text()),
                    )
                    .child(
                        div()
                            .w(px(72.))
                            .flex_shrink_0()
                            .text_right()
                            .text_color(muted)
                            .child(it.duration_text(self.loaded_at)),
                    )
                    .on_click(cx.listener(Self::go(self.tasks_screen(Some(it.id.clone())))))
                    .into_any_element()
            })
            .collect();
        let body = if rows.is_empty() {
            div().text_color(muted).child("尚無任務紀錄").into_any_element()
        } else {
            v_flex().children(rows).into_any_element()
        };
        Self::section(title, cx).child(body)
    }
}

impl Render for JobView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_error_panels(window, cx);

        let body: AnyElement = match self.page.take() {
            None => {
                let text = if self.layout.is_some() { "讀取中…" } else { "" };
                div()
                    .p_3()
                    .text_color(cx.theme().muted_foreground)
                    .child(text)
                    .into_any_element()
            }
            Some(page) => {
                let left = self.overview_section(&page, cx);
                let grid = Self::section(Self::heading("備份紀錄（近 30 天）"), cx)
                    .child(backup_grid(&self.name, &page.row.days, Back::Job(self.name.clone()), cx))
                    .child(legend(cx));
                let recent = self.recent_section(&page, cx);
                self.page = Some(page);
                h_flex()
                    .items_start()
                    .gap_3()
                    .p_3()
                    .child(div().flex_1().min_w_0().child(left))
                    .child(v_flex().flex_1().min_w_0().gap_3().child(grid).child(recent))
                    .into_any_element()
            }
        };

        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .text_sm()
            .child(self.top_bar(cx))
            .child(self.ops_bar(cx))
            .child(
                div()
                    .id("job-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .when_some(self.error_view.as_ref(), |el, (_, panel)| {
                        el.child(div().px_3().pt_3().child(panel.clone()))
                    })
                    .child(body),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::overview::{JobRow, MaintState};

    fn page() -> JobPage {
        JobPage {
            row: JobRow {
                name: "j".into(),
                errors: vec![],
                days: vec![],
                last_success: None,
                stale: false,
                maint: MaintState::Never,
                running: vec![],
                latest_failed: false,
                bad_lines: 0,
                backup_schedule: None,
                maint_schedule: None,
                initialized: true,
            },
            recent: vec![],
            settings: Err("找不到 profile\n第二行".into()),
            task_errors: vec![],
        }
    }

    /// 失敗代表 job 頁的讀檔錯誤（設定檔、歷程、任務、rustic profile）有一項沒顯示在錯誤面板上
    /// （設計 §7：不得靜默），或多行錯誤整段塞進面板的那一句話。
    #[::core::prelude::v1::test]
    fn page_errors_cover_every_source() {
        let mut p = page();
        p.row.errors = vec!["設定檔讀取失敗：壞了".into()];
        p.row.bad_lines = 2;
        p.task_errors = vec!["j：任務 x 的開始時間無法解析：?".into()];
        let errors = page_errors(&p, Some(PathBuf::from("h.jsonl")));
        assert_eq!(
            errors,
            vec![
                "設定檔讀取失敗：壞了".to_string(),
                "歷程有 2 筆無法解析：h.jsonl".into(),
                "j：任務 x 的開始時間無法解析：?".into(),
                "rustic profile 讀取失敗：找不到 profile\n第二行".into(),
            ]
        );
        let (summary, detail) = errors_text(&errors).unwrap();
        assert_eq!(summary, "設定檔讀取失敗：壞了（共 4 項）");
        assert_eq!(detail, errors.join("\n"));

        let (summary, _) = errors_text(&errors[3..]).unwrap();
        assert_eq!(summary, "rustic profile 讀取失敗：找不到 profile");
        assert_eq!(errors_text(&[]), None);
    }
}
