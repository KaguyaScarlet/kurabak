//! job 頁（設計 §5.5、phase 2 §4.2）：操作按鈕、概況、30 天備份格子與最近任務，
//! 加上未完成的設定步驟、檢查與修改設定、離線保存狀態、移除 job。資料只讀本機檔案，
//! 空間用量與檢查設定除外（使用者按下按鈕才連遠端）。

use std::cell::Cell;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use gpui_kit::component::button::*;
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::civil::DateTime;
use rustic_helper::history::TaskKind;
use rustic_helper::paths::Layout;
use rustic_helper::report::{Reporter, Stream};
use rustic_helper::verbs::portable::mark_exported;
use rustic_helper::verbs::run::{adopt_repo, remove_job};

use crate::applog;
use crate::model::job::{
    JobPage, UsageText, export_text, load_page, recent_when, remove_confirmed, usage_text,
};
use crate::model::overview::{MaintLink, maint_text, schedule_text, when_text};
use crate::model::tasks::TaskState;
use crate::ui::checks::ChecksView;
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
    /// 按過「檢查設定」之後的清單
    checks: Option<(Entity<ChecksView>, Subscription)>,
    /// 「沿用既有 repository」正在背景執行
    adopting: bool,
    /// 移除正在背景執行
    removing: bool,
    /// 沿用 repository、標記離線保存、移除失敗的全文；下一次沿用或移除開始、或標記成功時清掉
    action_error: Option<String>,
    action_error_view: Option<(String, Entity<ErrorPanel>)>,
    /// 移除對話框的名稱輸入框變動時重繪對話框
    _remove_input_sub: Option<Subscription>,
    _poll: Task<()>,
    _subs: Vec<Subscription>,
}

fn now() -> DateTime {
    jiff::Zoned::now().datetime()
}

/// 沿用 repository 時不顯示進度；失敗原因（含 rustic 的 stderr 尾巴）在回傳的錯誤裡。
struct Quiet;

impl Reporter for Quiet {
    fn info(&self, _: &str) {}
    fn rustic_line(&self, _: Stream, _: &str) {}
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
            checks: None,
            adopting: false,
            removing: false,
            action_error: None,
            action_error_view: None,
            _remove_input_sub: None,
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

    /// 失敗全文放進錯誤框，第一行放提示列。
    fn action_failed(&mut self, what: &str, err: &str, cx: &mut Context<Self>) {
        let msg = format!("{}：{what}失敗：{err}", self.name);
        applog::line(&msg);
        self.notice = Some(msg.lines().next().unwrap_or_default().to_string().into());
        self.action_error = Some(msg);
        cx.notify();
    }

    /// 用系統預設程式開啟設定檔。
    fn open_file(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        // open_path 只確認開啟程式啟動了；檔案不存在時開啟程式自己失敗，這裡看不到
        let res = if path.is_file() {
            super::open_path(&path).map_err(|e| e.to_string())
        } else {
            Err("檔案不存在".to_string())
        };
        if let Err(e) = res {
            let msg = format!("無法開啟 {}：{e}", path.display());
            applog::line(&msg);
            self.set_notice(msg, cx);
        }
    }

    /// 開啟 rustic profile 或 helper.toml；`helper` 為 true 時是後者。
    fn open_config(&mut self, helper: bool, cx: &mut Context<Self>) {
        let Some(layout) = &self.layout else {
            return self.set_notice("找不到資料目錄，無法開啟設定檔", cx);
        };
        let path = if helper {
            layout.job(&self.name).helper_file()
        } else {
            layout.rustic_profile(&self.name)
        };
        self.open_file(path, cx);
    }

    /// 展開檢查清單並檢查；已展開時重新檢查。
    fn run_checks(&mut self, cx: &mut Context<Self>) {
        let Some(layout) = self.layout.clone() else {
            return self.set_notice("找不到資料目錄，無法檢查設定", cx);
        };
        match &self.checks {
            Some((view, _)) => view.update(cx, |v, cx| {
                if !v.running() {
                    v.rerun(cx);
                }
            }),
            None => {
                let view = cx.new(|cx| ChecksView::new(layout, self.name.clone(), cx));
                let sub = cx.observe(&view, |_, _, cx| cx.notify());
                self.checks = Some((view, sub));
            }
        }
        cx.notify();
    }

    fn checks_running(&self, cx: &App) -> bool {
        self.checks.as_ref().is_some_and(|(v, _)| v.read(cx).running())
    }

    /// 選原本的密碼檔，在背景執行 [`adopt_repo`]。
    fn adopt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(layout) = self.layout.clone() else {
            return self.set_notice("找不到資料目錄，無法沿用 repository", cx);
        };
        if self.adopting {
            return;
        }
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("選擇原本的 repo 密碼檔".into()),
        });
        let job = self.name.clone();
        cx.spawn_in(window, async move |this, cx| {
            let src = match picked.await {
                Ok(Ok(Some(files))) => files.into_iter().next(),
                Ok(Err(e)) => {
                    let msg = format!("無法開啟檔案選擇視窗：{e:#}");
                    applog::line(&msg);
                    this.update(cx, |this, cx| this.set_notice(msg, cx)).ok();
                    None
                }
                _ => None,
            };
            let Some(src) = src else {
                return;
            };
            let started = this.update(cx, |this, cx| {
                if let Some(why) = this.setup_blocked(cx) {
                    this.set_notice(format!("{job}：未沿用 repository：{why}"), cx);
                    return false;
                }
                this.adopting = true;
                this.action_error = None;
                this.notice = None;
                cx.notify();
                true
            });
            if !matches!(started, Ok(true)) {
                return;
            }
            applog::line(&format!("{job}：沿用既有 repository，密碼檔 {}", src.display()));
            let res = cx
                .background_spawn({
                    let job = job.clone();
                    async move { adopt_repo(&layout, &job, &src, None, Arc::new(Quiet)) }
                })
                .await;
            this.update(cx, |this, cx| {
                this.adopting = false;
                match res {
                    Ok(()) => applog::line(&format!("{job}：已沿用既有 repository")),
                    Err(e) => this.action_failed("沿用既有 repository ", &format!("{e:#}"), cx),
                }
                this.refresh(cx);
            })
            .ok();
        })
        .detach();
    }

    /// 「我已經離線保存過」：確認後寫入 status.toml。
    fn confirm_mark_exported(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(layout) = self.layout.clone() else {
            return self.set_notice("找不到資料目錄，無法標記", cx);
        };
        let job = self.name.clone();
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("確定已經把 {job} 的 repo 密碼離線保存了？"),
            Some(
                "只在已經用其他方式（例如 CLI 的 export）把密碼檔存到離線位置時才按。\
                 標記之後，job 頁與總覽不再提醒。",
            ),
            &["已經保存過", "取消"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await != Ok(0) {
                return;
            }
            let res = cx
                .background_spawn({
                    let job = job.clone();
                    async move { mark_exported(&layout, &job) }
                })
                .await;
            this.update(cx, |this, cx| {
                match res {
                    Ok(()) => {
                        applog::line(&format!("{job}：使用者標記已離線保存"));
                        this.action_error = None;
                    }
                    Err(e) => this.action_failed("標記離線保存", &format!("{e:#}"), cx),
                }
                this.refresh(cx);
            })
            .ok();
        })
        .detach();
    }

    /// 建立或沿用 repository 不能開始的原因。
    fn setup_blocked(&self, cx: &App) -> Option<&'static str> {
        if self.adopting {
            Some("正在沿用既有 repository")
        } else if self.removing {
            Some("正在移除 job")
        } else if self.busy(cx) {
            Some("此 job 已有作業正在執行")
        } else {
            None
        }
    }

    /// 不能移除的原因：GUI 或 CLI 有作業正在執行，或正在沿用、移除。
    fn remove_blocked(&self, cx: &App) -> Option<&'static str> {
        if self.layout.is_none() {
            Some("找不到資料目錄")
        } else if self.setup_blocked(cx).is_some() {
            Some("此 job 有作業正在執行，不能移除")
        } else {
            None
        }
    }

    fn open_remove_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(why) = self.remove_blocked(cx) {
            return self.set_notice(why, cx);
        }
        let (Some(layout), Some(page)) = (&self.layout, &self.page) else {
            return;
        };
        let name = self.name.clone();
        let job_dir = layout.job(&name).dir().to_path_buf();
        let password = layout.job(&name).password_file();
        let profile = layout.rustic_profile(&name);
        let never_saved = page.row.initialized && page.row.exported.is_none();

        let input = cx.new(|cx| InputState::new(window, cx));
        self._remove_input_sub = Some(cx.subscribe_in(
            &input,
            window,
            |_, _, ev: &InputEvent, window, _| {
                if matches!(ev, InputEvent::Change) {
                    window.refresh();
                }
            },
        ));
        let this = cx.entity().downgrade();
        let focus_once = Cell::new(true);
        window.open_dialog(cx, move |dialog, window, cx| {
            if focus_once.replace(false) {
                input.focus_handle(cx).focus(window, cx);
            }
            let ok = remove_confirmed(&name, &input.read(cx).value());
            let theme = cx.theme();
            let (danger, muted) = (theme.danger, theme.muted_foreground);
            let path_line = |p: &PathBuf, what: &'static str| {
                v_flex()
                    .child(div().text_color(muted).child(what))
                    .child(div().pl_3().child(p.display().to_string()))
            };
            let body = v_flex()
                .gap_3()
                .text_sm()
                .child(
                    v_flex()
                        .gap_1()
                        .child("會刪掉以下本機檔案：")
                        .child(path_line(&job_dir, "· job 目錄（含密碼檔與快取）"))
                        .child(path_line(&profile, "· rustic profile")),
                )
                .child(div().child("遠端 repository 裡的資料不會動。"))
                .child(div().child(format!(
                    "密碼檔 {} 會一起刪掉，之後再也打不開那個 repository。",
                    password.display()
                )))
                .when(never_saved, |el| {
                    el.child(
                        div()
                            .p_2()
                            .border_1()
                            .rounded_md()
                            .border_color(danger)
                            .text_color(danger)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(
                                "這個 job 的 repo 密碼從沒離線保存過。移除之後，\
                                 repository 裡的所有備份將永遠無法還原。",
                            ),
                    )
                })
                .child(
                    v_flex()
                        .gap_1()
                        .child(format!("輸入 job 名稱「{name}」以確認："))
                        .child(Input::new(&input)),
                );
            let this = this.clone();
            dialog
                .title(format!("移除 job：{name}"))
                .w(px(600.))
                .child(body)
                .footer(
                    DialogFooter::new()
                        .child(
                            Button::new("remove-cancel")
                                .label("取消")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("remove-confirm")
                                .danger()
                                .label("移除")
                                .disabled(!ok)
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    this.update(cx, |this, cx| this.remove(cx)).ok();
                                }),
                        ),
                )
        });
    }

    /// 在背景執行 [`remove_job`]，成功後回到總覽。
    fn remove(&mut self, cx: &mut Context<Self>) {
        self._remove_input_sub = None;
        if let Some(why) = self.remove_blocked(cx) {
            return self.set_notice(why, cx);
        }
        let Some(layout) = self.layout.clone() else {
            return;
        };
        let job = self.name.clone();
        // 頁面上的 CLI 任務最晚是上一次輪詢的結果，移除前再讀一次
        match rustic_helper::task::running(&layout.job(&job)) {
            Ok(cli) if cli.is_empty() => {}
            Ok(_) => return self.set_notice("此 job 有作業正在執行，不能移除", cx),
            Err(e) => return self.action_failed("讀取執行中的任務", &format!("{e:#}"), cx),
        }
        self.removing = true;
        self.action_error = None;
        self.notice = None;
        cx.notify();
        applog::line(&format!("{job}：移除 job"));
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_spawn({
                    let job = job.clone();
                    async move { remove_job(&layout, &job) }
                })
                .await;
            this.update(cx, |this, cx| {
                this.removing = false;
                match res {
                    Ok(removed) => {
                        for p in removed {
                            applog::line(&format!("{job}：已刪除 {}", p.display()));
                        }
                        cx.emit(NavEvent::Go(Screen::Overview));
                    }
                    Err(e) => this.action_failed("移除 job ", &format!("{e:#}"), cx),
                }
            })
            .ok();
        })
        .detach();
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
        let text = (!errors.is_empty()).then(|| errors.join("\n"));
        self.error_view = text.map(|text| match self.error_view.take() {
            Some((k, p)) if k == text => (k, p),
            _ => {
                let panel = compact_error_panel(&text, window, cx);
                (text, panel)
            }
        });

        self.action_error_view = self.action_error.clone().map(|text| match self.action_error_view.take() {
            Some((k, p)) if k == text => (k, p),
            _ => {
                let panel = compact_error_panel(&text, window, cx);
                (text, panel)
            }
        });

        let querying = self.querying(cx);
        let failed = match usage_text(querying, self.ops.read(cx).usage(&self.name)) {
            UsageText::Failed(e) => Some(e),
            _ => None,
        };
        self.usage_error = failed.map(|detail| {
            let text = format!("查詢空間用量失敗：{detail}");
            match self.usage_error.take() {
                Some((k, p)) if k == text => (k, p),
                _ => {
                    let panel = compact_error_panel(&text, window, cx);
                    (text, panel)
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
        let blocked = if self.adopting {
            Some("正在沿用既有 repository")
        } else if self.removing {
            Some("正在移除 job")
        } else {
            can_start(&self.name, kind, gui, cli).err()
        };
        let text = match kind {
            OpKind::Backup => scheduler::run_now_label(cx, &self.name, TaskKind::Backup, label),
            OpKind::Maintain => scheduler::run_now_label(cx, &self.name, TaskKind::Maintain, label),
            OpKind::Verify | OpKind::Init | OpKind::Usage => label,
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

        // 還沒有密碼檔：先建立或沿用 repository（init 進行中時密碼檔已出現，按鈕仍留著顯示進行中）
        let gui_init = gui.is_some_and(|(k, _)| k == OpKind::Init);
        let setup = gui_init || self.page.as_ref().is_some_and(|p| !p.row.initialized);
        let setup_buttons = setup.then(|| {
            let init_button = if gui_init {
                Button::new("init-run")
                    .small()
                    .label("建立 repository")
                    .loading(true)
                    .into_any_element()
            } else {
                self.op_button(OpKind::Init, "建立 repository", cx)
            };
            let blocked = if self.adopting { None } else { self.setup_blocked(cx) };
            let adopt = Button::new("adopt")
                .small()
                .label("沿用既有 repository…")
                .loading(self.adopting)
                .disabled(blocked.is_some())
                .when_some(blocked, |b, why| b.tooltip(why))
                .on_click(cx.listener(|this, _, window, cx| this.adopt(window, cx)));
            h_flex()
                .gap_2()
                .pr_2()
                .mr_1()
                .border_r_1()
                .border_color(cx.theme().border)
                .when(!gui_init, |el| {
                    el.child(div().text_color(cx.theme().warning).child("尚未建立 repository："))
                })
                .child(init_button)
                .child(adopt)
        });

        h_flex()
            .gap_2()
            .px_3()
            .py_2()
            .flex_wrap()
            .border_b_1()
            .border_color(cx.theme().border)
            .children(setup_buttons)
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
            .child(self.config_footer(cx))
    }

    /// 概況區塊底部：用編輯器開啟設定檔、「檢查設定」與檢查清單。
    fn config_footer(&self, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let (link, muted, border) = (theme.link, theme.muted_foreground, theme.border);
        let open_link = |id: &'static str, text: &'static str, helper: bool| {
            div()
                .id(id)
                .text_color(link)
                .underline()
                .cursor_pointer()
                .child(text)
                .on_click(cx.listener(move |this, _, _, cx| this.open_config(helper, cx)))
        };
        let checking = self.checks_running(cx);
        v_flex()
            .pt_2()
            .gap_2()
            .border_t_1()
            .border_color(border)
            .child(
                h_flex()
                    .gap_4()
                    .flex_wrap()
                    .child(open_link("open-profile", "用編輯器開啟 rustic profile", false))
                    .child(open_link("open-helper", "用編輯器開啟 helper.toml", true)),
            )
            .child(
                h_flex()
                    .gap_3()
                    .child(
                        Button::new("run-checks")
                            .small()
                            .label("檢查設定")
                            .loading(checking)
                            .on_click(cx.listener(|this, _, _, cx| this.run_checks(cx))),
                    )
                    .child(div().text_xs().text_color(muted).child("存檔後按『檢查設定』")),
            )
            .children(self.checks.as_ref().map(|(view, _)| {
                div()
                    .p_2()
                    .border_1()
                    .rounded_md()
                    .border_color(border)
                    .child(view.clone())
            }))
    }

    /// 「離線保存」區塊：上次離線保存的時間與來源；從沒保存過時提醒並提供「我已經離線保存過」。
    fn export_section(&self, page: &JobPage, cx: &mut Context<Self>) -> Div {
        let exported = page.row.exported.as_ref();
        let theme = cx.theme();
        let (warn, muted, fg) = (theme.warning, theme.muted_foreground, theme.foreground);
        let status = h_flex()
            .gap_1()
            .when(exported.is_none(), |el| el.child(div().text_color(warn).child("⚠")))
            .child(
                div()
                    .text_color(if exported.is_none() { warn } else { fg })
                    .child(export_text(exported)),
            );
        Self::section(Self::heading("離線保存"), cx)
            .child(
                h_flex()
                    .gap_3()
                    .flex_wrap()
                    .child(status)
                    .when(exported.is_none(), |el| {
                        el.child(
                            Button::new("mark-exported")
                                .small()
                                .label("我已經離線保存過")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.confirm_mark_exported(window, cx)
                                })),
                        )
                    }),
            )
            .when(exported.is_none(), |el| {
                el.child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child("repo 密碼檔目前只存在這台電腦；遺失就再也打不開這個 repository。"),
                )
            })
    }

    /// 頁面底部的「移除 job…」。
    fn remove_bar(&self, cx: &mut Context<Self>) -> Div {
        let blocked = self.remove_blocked(cx);
        h_flex().px_3().pb_3().child(
            Button::new("remove-job")
                .small()
                .danger()
                .outline()
                .label("移除 job…")
                .loading(self.removing)
                .disabled(blocked.is_some())
                .when_some(blocked, |b, why| b.tooltip(why))
                .on_click(cx.listener(|this, _, window, cx| this.open_remove_dialog(window, cx))),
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
                let mut left = v_flex().gap_3().child(self.overview_section(&page, cx));
                if page.row.initialized {
                    left = left.child(self.export_section(&page, cx));
                }
                let grid = Self::section(Self::heading("備份紀錄（近 30 天）"), cx)
                    .child(backup_grid(&self.name, &page.row.days, Back::Job(self.name.clone()), cx))
                    .child(legend(cx));
                let recent = self.recent_section(&page, cx);
                self.page = Some(page);
                v_flex()
                    .child(
                        h_flex()
                            .items_start()
                            .gap_3()
                            .p_3()
                            .child(div().flex_1().min_w_0().child(left))
                            .child(v_flex().flex_1().min_w_0().gap_3().child(grid).child(recent)),
                    )
                    .child(self.remove_bar(cx))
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
                    .when_some(self.action_error_view.as_ref(), |el, (_, panel)| {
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
                exported: None,
            },
            recent: vec![],
            settings: Err("找不到 profile\n第二行".into()),
            task_errors: vec![],
        }
    }

    /// 失敗代表 job 頁的讀檔錯誤（設定檔、歷程、任務、rustic profile）有一項沒顯示在錯誤面板上
    /// （設計 §7：不得靜默）。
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
    }
}
