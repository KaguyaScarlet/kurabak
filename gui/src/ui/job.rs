//! 任務頁：狀態與主要按鈕、30 天備份格子、排程與設定、最近執行，
//! 加上未完成的設定步驟、檢查與修改設定、離線保存狀態、移除 job。資料只讀本機檔案，
//! 空間用量與檢查設定除外（使用者按下按鈕才連遠端）。

use std::cell::Cell;
use std::path::PathBuf;
use std::time::Instant;

use gpui_kit::component::button::*;
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::civil::DateTime;
use kurabak_core::history::TaskKind;
use kurabak_core::job::{ChangedOnDisk, JobFile};
use kurabak_core::paths::Layout;
use kurabak_core::verbs::portable::mark_exported;

use crate::applog;
use crate::model::attention::{Note, RightButton, notes, right_button, row_actions};
use crate::model::helper_form::{init_summary, job_edit, max_unused_error};
use crate::model::job::{
    JobPage, UsageText, export_text, load_page, recent_when, remove_confirmed, usage_text,
};
use crate::model::overview::{RowLink, maint_text, schedule_text, when_text};
use crate::model::tasks::TaskState;
use crate::ui::checks::ChecksView;
use crate::ui::error_panel::{ErrorPanel, compact_error_panel};
use crate::ui::grid::{CellSize, backup_grid, date_axis, legend, tone_color};
use crate::ui::ops::{OpKind, OpsEvent, OpsState, SETUP_RUNNING, can_start};
use crate::ui::overview::{BUSY_REFRESH_EVERY, EDGE, REFRESH_EVERY, backup_run_label, run_button};
use crate::ui::roof::{self, Roof};
use crate::ui::schedule_editor::{ScheduleChanged, ScheduleEditor};
use crate::ui::scheduler::{self, slot_text};
use crate::ui::{Back, NavEvent, Screen, seal};

const LABEL_W: f32 = 6.;
const HELPER_BROKEN: &str = "kurabak.toml 內容有誤，請以編輯器修正";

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
    notice: Option<SharedString>,
    /// 讀檔錯誤的面板與空間用量失敗的面板，以內容為鍵，內容不變就沿用（保留選取狀態）。
    error_view: Option<(String, Entity<ErrorPanel>)>,
    usage_error: Option<(String, Entity<ErrorPanel>)>,
    /// 按過「檢查設定」之後的清單
    checks: Option<(Entity<ChecksView>, Subscription)>,
    /// 標記離線保存失敗的全文；下一次在這頁啟動作業、標記成功或關閉錯誤框時清掉
    action_error: Option<String>,
    /// [`Self::action_error`] 加上 [`OpsState::failures`] 的錯誤框
    action_error_view: Option<(String, Entity<ErrorPanel>)>,
    /// 移除對話框的名稱輸入框變動時重繪對話框
    _remove_input_sub: Option<Subscription>,
    /// 「排程與設定」的編輯模式；None = 一般顯示。
    edit: Option<EditState>,
    _poll: Task<()>,
    _subs: Vec<Subscription>,
}

/// 「排程與設定」就地編輯排程與 max-unused 的狀態。
struct EditState {
    /// 進入編輯（或重新載入）時讀的版本，存檔時以它比對檔案是否被改過
    file: JobFile,
    backup: Entity<ScheduleEditor>,
    maintain: Entity<ScheduleEditor>,
    max_unused: Entity<InputState>,
    saving: bool,
    /// 儲存失敗的訊息；第二項為 true（檔案被改過）時另顯示「重新載入」
    error: Option<(String, bool)>,
    _subs: Vec<Subscription>,
}

impl EditState {
    fn new(file: JobFile, window: &mut Window, cx: &mut Context<JobView>) -> Self {
        let job = &file.job;
        let backup = cx.new(|cx| ScheduleEditor::new("b", &job.backup, window, cx));
        let maintain = cx.new(|cx| ScheduleEditor::new("m", &job.maintain, window, cx));
        let max_unused = job.prune.max_unused.clone();
        let max_unused = cx.new(|cx| InputState::new(window, cx).default_value(max_unused));
        let subs = vec![
            cx.subscribe(&backup, |_, _, _: &ScheduleChanged, cx| cx.notify()),
            cx.subscribe(&maintain, |_, _, _: &ScheduleChanged, cx| cx.notify()),
            cx.subscribe(&max_unused, |_, _, _: &InputEvent, cx| cx.notify()),
        ];
        Self {
            file,
            backup,
            maintain,
            max_unused,
            saving: false,
            error: None,
            _subs: subs,
        }
    }

    /// 換成重新讀到的檔案，欄位改成檔案裡的值。
    fn reload(&mut self, file: JobFile, window: &mut Window, cx: &mut Context<JobView>) {
        let job = &file.job;
        self.backup
            .update(cx, |e, cx| e.set(&job.backup, window, cx));
        self.maintain
            .update(cx, |e, cx| e.set(&job.maintain, window, cx));
        let max_unused = job.prune.max_unused.clone();
        self.max_unused
            .update(cx, |s, cx| s.set_value(max_unused, window, cx));
        self.file = file;
        self.error = None;
    }

    fn max_unused_text(&self, cx: &App) -> String {
        self.max_unused.read(cx).value().to_string()
    }
}

/// 頁首的按鈕是 `start` 時，放在「最近執行」下方的另一種任務。
fn secondary_start(start: TaskKind) -> TaskKind {
    if start == TaskKind::Maintain {
        TaskKind::Backup
    } else {
        TaskKind::Maintain
    }
}

/// 「查看原因」要選取的執行紀錄；異常都沒有對應的紀錄時為 `None`。
fn failed_task(notes: &[Note]) -> Option<&str> {
    notes
        .iter()
        .filter(|n| n.kind.bad())
        .find_map(|n| match &n.link {
            RowLink::Task(id) => Some(id.as_str()),
            RowLink::Job => None,
        })
}

fn now() -> DateTime {
    jiff::ZonedDateTime::now().datetime()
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
            let OpsEvent::Finished {
                job, kind, result, ..
            } = ev;
            // 沿用、移除、離線保存失敗的全文由 OpsState::failures 保留，這頁打開時顯示在錯誤框
            if *job == this.name && *kind == OpKind::Remove && result.is_ok() {
                return cx.emit(NavEvent::Go(Screen::Overview));
            }
            let exported = this
                .ops
                .read(cx)
                .exported(job)
                .filter(|_| *job == this.name && *kind == OpKind::Export && result.is_ok());
            if let Some(path) = exported {
                this.notice = Some(format!("已建立備份包：{}", path.display()).into());
            }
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
            notice: None,
            error_view: None,
            usage_error: None,
            checks: None,
            action_error: None,
            action_error_view: None,
            _remove_input_sub: None,
            edit: None,
            _poll: poll,
            _subs: subs,
        };
        this.refresh(cx);
        this
    }

    fn busy(&self, cx: &App) -> bool {
        self.ops.read(cx).running(&self.name).is_some()
            || self
                .page
                .as_ref()
                .is_some_and(|p| !p.row.running.is_empty())
    }

    /// 與總覽相同：執行中每 [`BUSY_REFRESH_EVERY`] 重讀，閒置時每 [`REFRESH_EVERY`] 重讀。
    fn tick(&mut self, cx: &mut Context<Self>) {
        if self.busy(cx) || self.last_refresh.elapsed() >= REFRESH_EVERY {
            self.refresh(cx);
        }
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
            let page = cx
                .background_spawn(async move { load_page(&layout, &name, at) })
                .await;
            this.update(cx, |this, cx| {
                this.loading = false;
                this.loaded_at = at;
                if std::mem::take(&mut this.reload_again) {
                    this.refresh(cx);
                }
                let errors = page_errors(&page, None);
                let old = this.page.as_ref().map(|p| page_errors(p, None));
                if !errors.is_empty() && old.as_ref() != Some(&errors) {
                    applog::line(&format!(
                        "{}：job 頁讀取錯誤：{}",
                        this.name,
                        errors.join("；")
                    ));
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
        self.start_with(kind, cx, move |ops, job, cx| ops.start(job, kind, true, cx));
    }

    /// 交給 `start` 向 [`OpsState`] 登記並啟動 `kind`。被擋下或無法啟動時，原因顯示在上方的提示列。
    fn start_with(
        &mut self,
        kind: OpKind,
        cx: &mut Context<Self>,
        start: impl FnOnce(&mut OpsState, String, &mut Context<OpsState>) -> Result<(), String>,
    ) {
        let job = self.name.clone();
        let res = self.ops.update(cx, |ops, cx| start(ops, job.clone(), cx));
        match res {
            Ok(()) => {
                self.notice = None;
                self.action_error = None;
                self.refresh(cx);
            }
            Err(e) => self.set_notice(format!("{job}：{}未啟動：{e}", kind.label()), cx),
        }
    }

    /// 這個 job 目前的 GUI 作業。
    fn gui_kind(&self, cx: &App) -> Option<OpKind> {
        self.ops.read(cx).running(&self.name).map(|r| r.kind)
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
    fn show_action_error(&mut self, msg: String, cx: &mut Context<Self>) {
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

    /// 開啟 rustic profile 或 kurabak.toml；`helper` 為 true 時是後者。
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
        self.checks
            .as_ref()
            .is_some_and(|(v, _)| v.read(cx).running())
    }

    /// 在背景讀 kurabak.toml。`reload` 為 false 時進入編輯模式，讀不到時錯誤放提示列；
    /// 為 true 時（「重新載入」）把欄位換成檔案裡的值，讀不到時錯誤顯示在儲存按鈕旁。
    fn load_edit(&mut self, reload: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(layout) = &self.layout else {
            return self.set_notice("找不到資料目錄，無法讀取 kurabak.toml", cx);
        };
        let path = layout.job(&self.name).helper_file();
        let name = self.name.clone();
        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_spawn(async move { JobFile::load(&path, &name) })
                .await;
            this.update_in(cx, |this, window, cx| {
                match (res, this.edit.as_mut()) {
                    (Ok(file), Some(edit)) if reload => edit.reload(file, window, cx),
                    (Ok(file), None) if !reload => {
                        this.edit = Some(EditState::new(file, window, cx));
                    }
                    (Err(e), Some(edit)) if reload => edit.error = Some((format!("{e:#}"), false)),
                    (Err(e), None) if !reload => {
                        this.set_notice(format!("無法編輯排程：{e:#}"), cx)
                    }
                    // 讀取期間已取消或已進入編輯模式
                    _ => {}
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// 在背景把編輯結果寫回 kurabak.toml；成功後離開編輯模式並重讀排程與 job 頁。
    fn save_edit(&mut self, cx: &mut Context<Self>) {
        let Some(state) = self.edit.as_mut() else {
            return;
        };
        let backup = state.backup.read(cx).form(cx);
        let maintain = state.maintain.read(cx).form(cx);
        let Some(edit) = job_edit(&backup, &maintain, &state.max_unused_text(cx)) else {
            return;
        };
        if state.saving {
            return;
        }
        state.saving = true;
        state.error = None;
        let file = state.file.clone();
        let job = self.name.clone();
        cx.spawn(async move |this, cx| {
            let res = cx.background_spawn(async move { file.save(&edit) }).await;
            match &res {
                Ok(_) => applog::line(&format!("{job}：已在 GUI 修改 kurabak.toml")),
                Err(e) => applog::line(&format!("{job}：修改 kurabak.toml 失敗：{e:#}")),
            }
            this.update(cx, |this, cx| {
                match res {
                    Ok(_) => {
                        this.edit = None;
                        scheduler::refresh(cx);
                        this.refresh(cx);
                    }
                    Err(e) => {
                        if let Some(state) = this.edit.as_mut() {
                            state.saving = false;
                            state.error = Some(if e.downcast_ref::<ChangedOnDisk>().is_some() {
                                ("kurabak.toml 已在編輯期間被修改".into(), true)
                            } else {
                                (format!("{e:#}"), false)
                            });
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// 選原本的密碼檔，交給 [`OpsState::start_adopt`]。
    fn adopt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.layout.is_none() {
            return self.set_notice("找不到資料目錄，無法沿用 repository", cx);
        }
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("選擇原有的 repo 密碼檔".into()),
        });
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
            // 選檔期間離開了 job 頁就不啟動：使用者已看不到這個動作
            this.update(cx, |this, cx| {
                this.start_with(OpKind::Adopt, cx, |ops, job, cx| {
                    ops.start_adopt(job, src, cx)
                })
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
            &format!("確認 {job} 的 repo 密碼已離線保存？"),
            Some(
                "僅在已透過其他方式將密碼檔存放至離線位置時使用。\
                 標記後，任務頁與總覽將不再提醒。",
            ),
            &["已保存", "取消"],
            cx,
        );
        let ops = self.ops.clone();
        cx.spawn(async move |this, cx| {
            if answer.await != Ok(0) {
                return;
            }
            // 確認視窗開著時可能已開始 init 或沿用
            if cx.update(|cx| ops.read(cx).setup_running(&job)) {
                applog::line(&format!("{job}：標記離線保存未執行：{SETUP_RUNNING}"));
                this.update(cx, |this, cx| {
                    this.set_notice(format!("{job}：標記離線保存未執行：{SETUP_RUNNING}"), cx)
                })
                .ok();
                return;
            }
            let res = cx
                .background_spawn({
                    let job = job.clone();
                    async move { mark_exported(&layout, &job) }
                })
                .await
                .map_err(|e| format!("{job}：標記離線保存失敗：{e:#}"));
            // 寫 log 放在 update 之外：離開 job 頁後 update 會失敗，結果仍要留下
            match &res {
                Ok(()) => applog::line(&format!("{job}：使用者標記已離線保存")),
                Err(msg) => applog::line(msg),
            }
            this.update(cx, |this, cx| {
                match res {
                    Ok(()) => this.action_error = None,
                    Err(msg) => this.show_action_error(msg, cx),
                }
                this.refresh(cx);
            })
            .ok();
        })
        .detach();
    }

    /// 依 [`can_start`] 判斷不能開始作業的原因。
    fn blocked(&self, cx: &App) -> Option<&'static str> {
        can_start(self.gui_kind(cx)).err()
    }

    /// 不能移除的原因。
    fn remove_blocked(&self, cx: &App) -> Option<&'static str> {
        if self.layout.is_none() {
            Some("找不到資料目錄")
        } else if self.page.is_none() {
            Some("讀取中")
        } else if self.ops.read(cx).exporting(&self.name) {
            Some("此任務正在建立備份包")
        } else {
            self.blocked(cx)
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
        self._remove_input_sub =
            Some(
                cx.subscribe_in(&input, window, |_, _, ev: &InputEvent, window, _| {
                    if matches!(ev, InputEvent::Change) {
                        window.refresh();
                    }
                }),
            );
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
                        .child("將刪除以下本機檔案：")
                        .child(path_line(&job_dir, "· 任務目錄（含密碼檔與快取）"))
                        .child(path_line(&profile, "· rustic profile")),
                )
                .child(div().child("遠端 repository 中的資料不受影響。"))
                .child(div().child(format!(
                    "密碼檔 {} 將一併刪除，此後將無法開啟該 repository。",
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
                                "此任務的 repo 密碼從未離線保存。移除後，\
                                 repository 中的所有備份將永久無法還原。",
                            ),
                    )
                })
                .child(
                    v_flex()
                        .gap_1()
                        .child(format!("輸入任務名稱「{name}」以確認："))
                        .child(Input::new(&input)),
                );
            let this = this.clone();
            dialog
                .title(format!("移除任務：{name}"))
                .w(rems(37.5).to_pixels(window.rem_size()))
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

    /// 交給 [`OpsState::start_remove`]。成功後由 `ops_finished` 回到總覽，失敗時顯示在錯誤框並重讀頁面。
    fn remove(&mut self, cx: &mut Context<Self>) {
        self._remove_input_sub = None;
        if let Some(why) = self.remove_blocked(cx) {
            return self.set_notice(why, cx);
        }
        self.start_with(OpKind::Remove, cx, |ops, job, cx| ops.start_remove(job, cx));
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
    fn sync_error_panels(&mut self, cx: &mut Context<Self>) {
        let errors = match (&self.layout, &self.page) {
            (None, _) => vec!["找不到資料目錄，無法讀取任務".to_string()],
            (Some(l), Some(p)) => page_errors(p, Some(l.job(&self.name).history_file())),
            (Some(_), None) => vec![],
        };
        let text = (!errors.is_empty()).then(|| errors.join("\n"));
        self.error_view = text.map(|text| match self.error_view.take() {
            Some((k, p)) if k == text => (k, p),
            _ => {
                let panel = compact_error_panel(&text, cx);
                (text, panel)
            }
        });

        let action_text = self.action_error_text(cx);
        self.action_error_view = action_text.map(|text| match self.action_error_view.take() {
            Some((k, p)) if k == text => (k, p),
            _ => {
                let panel = compact_error_panel(&text, cx);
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
                    let panel = compact_error_panel(&text, cx);
                    (text, panel)
                }
            }
        });
    }

    /// 沿用、移除、離線保存（[`OpsState::failures`]）與標記離線保存失敗的全文，每項之間空一行。
    fn action_error_text(&self, cx: &App) -> Option<String> {
        let failures = self.ops.read(cx).failures(&self.name);
        let items: Vec<&str> = failures
            .iter()
            .map(|(_, text)| text.as_str())
            .chain(self.action_error.as_deref())
            .collect();
        (!items.is_empty()).then(|| items.join("\n\n"))
    }

    /// 關閉沿用、移除、離線保存與標記的錯誤框。
    fn dismiss_action_errors(&mut self, cx: &mut Context<Self>) {
        self.action_error = None;
        let job = self.name.clone();
        self.ops
            .update(cx, |ops, cx| ops.dismiss_failures(&job, cx));
        cx.notify();
    }

    fn querying(&self, cx: &App) -> bool {
        self.ops
            .read(cx)
            .running(&self.name)
            .is_some_and(|r| r.kind == OpKind::Usage)
    }

    pub fn title_bar(&mut self, _: &mut Window, cx: &mut Context<Self>) -> Roof {
        Roof::new()
            .left(
                roof::button("back", cx)
                    .label("← 總覽")
                    .on_click(cx.listener(Self::go(Screen::Overview))),
            )
            .notice(self.notice.clone())
            .right(
                roof::button("open-logs", cx)
                    .label("開啟 log 資料夾")
                    .on_click(cx.listener(|this, _, _, cx| this.open_logs(cx))),
            )
    }

    /// 可啟動時為一般按鈕；被 [`can_start`] 擋下時停用，滑過顯示原因。
    /// 備份、維護的排程等待中時文字改為 `排程等待中`。
    fn op_button(
        &self,
        kind: OpKind,
        label: &'static str,
        primary: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let blocked = self.blocked(cx);
        let text = match kind {
            OpKind::Backup => scheduler::run_now_label(cx, &self.name, TaskKind::Backup, label),
            OpKind::Maintain => scheduler::run_now_label(cx, &self.name, TaskKind::Maintain, label),
            OpKind::Verify
            | OpKind::Init
            | OpKind::Usage
            | OpKind::Adopt
            | OpKind::Remove
            | OpKind::Export => label,
        };
        Button::new(label)
            .small()
            .when(primary, |b| b.primary())
            .label(text)
            .disabled(blocked.is_some())
            .when_some(blocked, |b, why| b.tooltip(why))
            .on_click(cx.listener(move |this, _, _, cx| this.start_op(kind, cx)))
            .into_any_element()
    }

    /// 執行中時為進度按鈕，點下去進執行紀錄並選取該任務；否則同 [`Self::op_button`]。
    fn task_button(
        &self,
        kind: TaskKind,
        primary: bool,
        page: Option<&JobPage>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (op, idle, id) = match kind {
            TaskKind::Backup => (OpKind::Backup, "立即備份", "backup-run"),
            TaskKind::Maintain => (OpKind::Maintain, "立即維護", "maint-run"),
            TaskKind::Verify => (OpKind::Verify, "驗證", "verify-run"),
            TaskKind::Init => (OpKind::Init, "建立 repository", "init-run"),
        };
        let gui = self.ops.read(cx).running(&self.name);
        let Some(gui) = gui.filter(|r| r.kind == op) else {
            return self.op_button(op, idle, primary, cx);
        };
        let (label, pct) = if kind == TaskKind::Backup {
            backup_run_label(gui.progress, gui.retry_at)
        } else {
            (format!("⟳ {}中", kind.label()), 0.)
        };
        // 執行中標記在作業執行緒建立任務後才出現；頁面還沒重讀到時進執行紀錄不選取
        let task = page
            .and_then(|p| p.row.running.iter().find(|t| t.kind == kind))
            .map(|t| t.id.clone());
        run_button(id, label, pct, self.tasks_screen(task), cx)
    }

    /// 任務目前執行中的備份或維護。
    fn running_task(&self, cx: &App) -> Option<TaskKind> {
        match self.gui_kind(cx)? {
            OpKind::Backup => Some(TaskKind::Backup),
            OpKind::Maintain => Some(TaskKind::Maintain),
            _ => None,
        }
    }

    /// 頁首主要按鈕的任務。
    fn main_task(&self, notes: &[Note], cx: &App) -> TaskKind {
        let start = row_actions(notes, 1).start;
        match right_button(start, self.running_task(cx)) {
            RightButton::Start(kind) | RightButton::Running(kind) => kind,
        }
    }

    /// 頁首：朱印、任務名稱、狀態與主要按鈕。`page`：尚未讀取完成時為 `None`。
    fn header(&self, page: Option<&JobPage>, notes: &[Note], cx: &mut Context<Self>) -> Div {
        let (danger, success, muted) = (
            cx.theme().danger,
            cx.theme().success,
            cx.theme().muted_foreground,
        );
        let bad: Vec<&Note> = notes.iter().filter(|n| n.kind.bad()).collect();
        let status = v_flex().map(|el| match page {
            None => el,
            Some(_) if !bad.is_empty() => el
                .text_color(danger)
                .children(bad.iter().map(|n| div().child(n.text.clone()))),
            Some(p) => match p.row.last_success {
                Some(t) => el.text_color(success).child(format!(
                    "備份正常，上次成功：{}",
                    when_text(t, self.loaded_at)
                )),
                None => el.text_color(muted).child("尚無成功紀錄"),
            },
        });
        let name = self.name.clone();
        let reason = failed_task(notes).map(|id| {
            let screen = self.tasks_screen(Some(id.to_string()));
            Button::new("reason")
                .small()
                .label("查看原因")
                .on_click(cx.listener(Self::go(screen)))
        });
        h_flex()
            .items_start()
            .gap_4()
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .items_start()
                    .gap_3()
                    .when(!bad.is_empty(), |el| el.child(seal::seal(cx)))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .id("job-name")
                                    .truncate()
                                    .text_size(rems(1.65))
                                    .line_height(rems(2.2))
                                    .font_weight(FontWeight::BOLD)
                                    .child(self.name.clone())
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(name.clone()).build(window, cx)
                                    }),
                            )
                            .child(status),
                    ),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .h(rems(2.2))
                    .gap_2()
                    .children(reason)
                    .child(
                        Button::new("restore")
                            .small()
                            .label("還原")
                            .on_click(cx.listener(Self::go(Screen::Restore(self.name.clone())))),
                    )
                    .child(self.task_button(self.main_task(notes, cx), true, page, cx)),
            )
    }

    /// 頁首下方、需要時才出現的一列：建立或沿用 repository，以及中止執行中的作業。
    fn setup_bar(&self, page: Option<&JobPage>, cx: &mut Context<Self>) -> Option<Div> {
        // 還沒有密碼檔，或有密碼檔但 init 失敗：先建立或沿用 repository
        // （進行中時密碼檔已出現，按鈕仍留著顯示進行中）
        let gui = self.gui_kind(cx);
        let gui_init = gui == Some(OpKind::Init);
        let gui_adopt = gui == Some(OpKind::Adopt);
        let setup =
            gui_init || gui_adopt || page.is_some_and(|p| !p.row.initialized || p.row.init_failed);
        let setup_buttons = setup.then(|| {
            let init_button = if gui_init {
                Button::new("init-run")
                    .small()
                    .label("建立 repository")
                    .loading(true)
                    .into_any_element()
            } else {
                self.op_button(OpKind::Init, "建立 repository", false, cx)
            };
            let init_failed = page.is_some_and(|p| p.row.init_failed);
            let blocked = if gui_adopt {
                None
            } else if init_failed {
                // adopt_repo 不覆寫既有的密碼檔
                Some("已有 init 產生的密碼檔；如需沿用其他 repository，請先移除此任務再重新建立")
            } else {
                self.blocked(cx)
            };
            let adopt = Button::new("adopt")
                .small()
                .label("沿用既有 repository…")
                .loading(gui_adopt)
                .disabled(blocked.is_some())
                .when_some(blocked, |b, why| b.tooltip(why))
                .on_click(cx.listener(|this, _, window, cx| this.adopt(window, cx)));
            h_flex()
                .gap_2()
                .when(!gui_init && !gui_adopt, |el| {
                    let text = if init_failed {
                        "repository 建立失敗："
                    } else {
                        "尚未建立 repository："
                    };
                    el.child(div().text_color(cx.theme().warning).child(text))
                })
                .child(init_button)
                .child(adopt)
        });
        let abort = OpsState::abort_button(&self.ops, &self.name, cx);
        (setup_buttons.is_some() || abort.is_some()).then(|| {
            h_flex()
                .gap_2()
                .flex_wrap()
                .children(setup_buttons)
                .children(abort.map(|b| div().ml_auto().child(b)))
        })
    }

    /// 標題與其下的內容。
    fn section(title: impl IntoElement) -> Div {
        v_flex()
            .gap_2()
            .child(h_flex().min_h(rems(1.5)).child(div().w_full().child(title)))
    }

    fn heading(text: &'static str) -> Div {
        div().text_base().font_weight(FontWeight::BOLD).child(text)
    }

    fn kv(label: &'static str, value: impl IntoElement, cx: &App) -> Div {
        h_flex()
            .items_start()
            .gap_4()
            .child(
                div()
                    .w(rems(LABEL_W))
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
        let (warn, muted, danger, fg) = (
            theme.warning,
            theme.muted_foreground,
            theme.danger,
            theme.foreground,
        );

        let last = match row.last_success {
            Some(t) => div()
                .text_color(if row.stale { warn } else { fg })
                .child(when_text(t, now)),
            None => div().text_color(muted).child("尚無成功紀錄"),
        };

        let (maint, link) = maint_text(&row.maint, row.maint_schedule.as_deref());
        let maint_el = div()
            .id("maint")
            .text_color(tone_color(maint.tone, cx))
            .child(maint.text);
        // 結果來自 status.toml（RowLink::Job）時已在 job 頁，不再連結
        let maint_el = match link {
            Some(RowLink::Task(id)) => maint_el
                .cursor_pointer()
                .hover(|s| s.underline())
                .on_click(cx.listener(Self::go(self.tasks_screen(Some(id)))))
                .into_any_element(),
            Some(RowLink::Job) | None => maint_el.into_any_element(),
        };

        let schedule = |raw: Option<&str>| match raw {
            Some(raw) => h_flex().flex_wrap().child(schedule_text(raw)),
            None => h_flex().text_color(danger).child("無法讀取 kurabak.toml"),
        };

        let next_run = |kind: TaskKind| {
            let view = scheduler::slot(cx, &self.name, kind);
            let (tone, text) = slot_text(kind, view.as_ref(), scheduler::health(cx), now);
            let color = tone.map_or(fg, |t| tone_color(t, cx));
            div().text_color(color).child(text)
        };
        let (next_backup, next_maint) = (next_run(TaskKind::Backup), next_run(TaskKind::Maintain));

        let setting = |f: fn(&crate::model::job::Settings) -> &String| match &page.settings {
            Ok(s) => div().child(f(s).clone()),
            Err(_) => div().text_color(danger).child("無法讀取 rustic profile"),
        };

        let usage: AnyElement =
            match usage_text(self.querying(cx), self.ops.read(cx).usage(&self.name)) {
                UsageText::NotQueried => div().text_color(muted).child("未查詢").into_any_element(),
                UsageText::Querying => div().text_color(muted).child("查詢中…").into_any_element(),
                UsageText::Done(t) => div().child(t).into_any_element(),
                UsageText::Failed(_) => match &self.usage_error {
                    Some((_, panel)) => panel.clone().into_any_element(),
                    None => div().into_any_element(),
                },
            };

        // kurabak.toml 讀不到或解析失敗時 backup_schedule 為 None
        let broken = row.backup_schedule.is_none().then_some(HELPER_BROKEN);
        let edit_button = self.edit.is_none().then(|| {
            Button::new("edit-schedule")
                .small()
                .label("編輯排程")
                .disabled(broken.is_some())
                .when_some(broken, |b, why| b.tooltip(why))
                .on_click(cx.listener(|this, _, window, cx| this.load_edit(false, window, cx)))
        });
        let title = h_flex()
            .justify_between()
            .child(Self::heading("排程與設定"))
            .children(edit_button);

        let mut rows = v_flex()
            .gap_2()
            .child(Self::kv("上次成功備份", last, cx))
            .child(Self::kv("維護", maint_el, cx));
        rows = match &self.edit {
            None => rows
                .child(Self::kv(
                    "備份排程",
                    schedule(row.backup_schedule.as_deref()),
                    cx,
                ))
                .child(Self::kv(
                    "維護排程",
                    schedule(row.maint_schedule.as_deref()),
                    cx,
                )),
            Some(edit) => {
                let max_unused = edit.max_unused_text(cx);
                let max_unused_el = v_flex()
                    .gap_1()
                    .child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .child(
                                div()
                                    .w(rems(10.))
                                    .child(Input::new(&edit.max_unused).small()),
                            )
                            .child(
                                div()
                                    .text_color(muted)
                                    .child("例如 20%、100GiB 或 unlimited"),
                            ),
                    )
                    .children(
                        max_unused_error(&max_unused).map(|e| div().text_color(danger).child(e)),
                    );
                rows.child(Self::kv("備份排程", edit.backup.clone(), cx))
                    .child(Self::kv("維護排程", edit.maintain.clone(), cx))
                    .child(Self::kv("max-unused", max_unused_el, cx))
                    .child(Self::kv("init 參數", init_summary(&edit.file.job.init), cx))
            }
        };

        Self::section(title)
            .child(
                rows.child(Self::kv("下次備份", next_backup, cx))
                    .child(Self::kv("下次維護", next_maint, cx))
                    .child(Self::kv("備份來源", setting(|s| &s.sources), cx))
                    .child(Self::kv("Repository", setting(|s| &s.repository), cx))
                    .child(Self::kv("保留策略", setting(|s| &s.keep), cx))
                    .child(Self::kv("頻寬上限", setting(|s| &s.bwlimit), cx))
                    .child(Self::kv("空間用量", usage, cx)),
            )
            .children(self.edit_bar(cx))
            .child(self.config_footer(cx))
    }

    /// 編輯模式的「儲存」「取消」與儲存失敗的訊息。
    fn edit_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        let edit = self.edit.as_ref()?;
        let backup = edit.backup.read(cx).form(cx);
        let maintain = edit.maintain.read(cx).form(cx);
        let valid = job_edit(&backup, &maintain, &edit.max_unused_text(cx)).is_some();
        let theme = cx.theme();
        let (danger, border) = (theme.danger, theme.border);
        let error = edit.error.as_ref().map(|(text, changed)| {
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(div().text_color(danger).child(text.clone()))
                .when(*changed, |el| {
                    el.child(
                        Button::new("reload-helper")
                            .small()
                            .label("重新載入")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.load_edit(true, window, cx)),
                            ),
                    )
                })
        });
        Some(
            v_flex()
                .pt_2()
                .gap_2()
                .border_t_1()
                .border_color(border)
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("save-edit")
                                .small()
                                .primary()
                                .label("儲存")
                                .loading(edit.saving)
                                .disabled(!valid || edit.saving)
                                .on_click(cx.listener(|this, _, _, cx| this.save_edit(cx))),
                        )
                        .child(
                            Button::new("cancel-edit")
                                .small()
                                .label("取消")
                                .disabled(edit.saving)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.edit = None;
                                    cx.notify();
                                })),
                        ),
                )
                .children(error),
        )
    }

    /// 「排程與設定」底部：用編輯器開啟設定檔、「檢查設定」與檢查清單。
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
                    .child(open_link(
                        "open-profile",
                        "用編輯器開啟 rustic profile",
                        false,
                    ))
                    .child(open_link("open-helper", "用編輯器開啟 kurabak.toml", true)),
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
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child("存檔後請按「檢查設定」"),
                    ),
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

    /// 「離線保存」區塊：上次離線保存的時間與來源、「離線保存…」；從沒保存過時提醒並提供「我已經離線保存過」。
    fn export_section(&self, page: &JobPage, cx: &mut Context<Self>) -> Div {
        let exported = page.row.exported.as_ref();
        let exporting = self.ops.read(cx).exporting(&self.name);
        // 密碼檔在 init 或沿用失敗時會被撤回或從未生效，這時打包或標記都會指向錯的密碼
        let setup = self
            .ops
            .read(cx)
            .setup_running(&self.name)
            .then_some(SETUP_RUNNING);
        let theme = cx.theme();
        let (warn, muted, fg) = (theme.warning, theme.muted_foreground, theme.foreground);
        let status = h_flex()
            .gap_1()
            .when(exported.is_none(), |el| {
                el.child(div().text_color(warn).child("⚠"))
            })
            .child(
                div()
                    .text_color(if exported.is_none() { warn } else { fg })
                    .child(export_text(exported)),
            );
        Self::section(Self::heading("離線保存"))
            .child(
                h_flex()
                    .gap_3()
                    .flex_wrap()
                    .child(status)
                    .child(
                        Button::new("export")
                            .small()
                            .label("離線保存…")
                            .disabled(setup.is_some())
                            .when_some(setup, |b, why| b.tooltip(why))
                            .on_click(cx.listener(Self::go(Screen::Export(self.name.clone())))),
                    )
                    .when(exporting, |el| {
                        el.child(div().text_color(muted).child("建立備份包中…"))
                    })
                    .when(exported.is_none(), |el| {
                        el.child(
                            Button::new("mark-exported")
                                .small()
                                .label("標記為已離線保存")
                                .disabled(setup.is_some())
                                .when_some(setup, |b, why| b.tooltip(why))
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
                        .child("repo 密碼檔目前僅存於本機；一旦遺失，將無法再開啟此 repository。"),
                )
            })
    }

    /// 頁面底部的「移除 job…」。
    fn remove_bar(&self, cx: &mut Context<Self>) -> Div {
        let blocked = self.remove_blocked(cx);
        h_flex().child(
            Button::new("remove-job")
                .small()
                .label("移除任務…")
                .loading(self.gui_kind(cx) == Some(OpKind::Remove))
                .disabled(blocked.is_some())
                .when_some(blocked, |b, why| b.tooltip(why))
                .on_click(cx.listener(|this, _, window, cx| this.open_remove_dialog(window, cx))),
        )
    }

    /// 最近執行，以及頁首之外的操作按鈕。
    fn recent_section(&self, page: &JobPage, notes: &[Note], cx: &mut Context<Self>) -> Div {
        let title = h_flex()
            .justify_between()
            .child(Self::heading("最近執行"))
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
        let (list_hover, muted, danger, success, fg) = (
            theme.list_hover,
            theme.muted_foreground,
            theme.danger,
            theme.success,
            theme.foreground,
        );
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
                    .child(
                        div()
                            .w(rems(0.875))
                            .flex_shrink_0()
                            .text_color(icon_color)
                            .child(icon),
                    )
                    .child(
                        div()
                            .w(rems(5.375))
                            .flex_shrink_0()
                            .child(recent_when(it.started, self.loaded_at)),
                    )
                    .child(div().w(rems(2.75)).flex_shrink_0().child(it.kind.label()))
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
                            .w(rems(4.5))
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
            div()
                .text_color(muted)
                .child("尚無執行紀錄")
                .into_any_element()
        } else {
            v_flex().children(rows).into_any_element()
        };
        let usage = if self.querying(cx) {
            Button::new("usage-run")
                .small()
                .label("查詢空間用量")
                .loading(true)
                .into_any_element()
        } else {
            self.op_button(OpKind::Usage, "查詢空間用量", false, cx)
        };
        let other = secondary_start(self.main_task(notes, cx));
        Self::section(title).child(body).child(
            h_flex()
                .pt_2()
                .gap_2()
                .flex_wrap()
                .child(self.task_button(other, false, Some(page), cx))
                .child(self.task_button(TaskKind::Verify, false, Some(page), cx))
                .child(usage),
        )
    }
}

impl Render for JobView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_error_panels(cx);

        let page = self.page.take();
        let notes = page.as_ref().map(|p| notes(&p.row)).unwrap_or_default();
        let header = self.header(page.as_ref(), &notes, cx);
        let setup = self.setup_bar(page.as_ref(), cx);
        let body = page.as_ref().map(|page| {
            let mut left = v_flex().gap_6().child(self.overview_section(page, cx));
            if page.row.initialized {
                left = left.child(self.export_section(page, cx));
            }
            let days = &page.row.days;
            let grid = v_flex()
                .gap_1()
                .child(backup_grid(
                    &self.name,
                    days,
                    Back::Job(self.name.clone()),
                    CellSize::Fill(2.2),
                    cx,
                ))
                .child(date_axis(days, cx))
                .child(legend(cx).pt_1());
            let recent = self.recent_section(page, &notes, cx);
            v_flex().gap_6().child(grid).child(
                h_flex()
                    .items_start()
                    .gap(rems(2.2))
                    .child(div().flex_1().min_w_0().child(left))
                    .child(div().flex_1().min_w_0().child(recent)),
            )
        });
        self.page = page;
        let body = match body {
            Some(body) => body.child(self.remove_bar(cx)),
            None => div()
                .text_color(cx.theme().muted_foreground)
                .when(self.layout.is_some(), |el| el.child("讀取中…")),
        };
        let action_error = self.action_error_view.as_ref().map(|(_, panel)| {
            h_flex()
                .items_start()
                .gap_2()
                .child(div().flex_1().min_w_0().child(panel.clone()))
                .child(
                    Button::new("dismiss-action-error")
                        .flex_shrink_0()
                        .small()
                        .label("關閉")
                        .on_click(cx.listener(|this, _, _, cx| this.dismiss_action_errors(cx))),
                )
        });

        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .text_sm()
            .child(
                div()
                    .id("job-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(
                        v_flex()
                            .px(rems(EDGE))
                            .py_4()
                            .gap_4()
                            .child(header)
                            .children(setup)
                            .children(self.error_view.as_ref().map(|(_, panel)| panel.clone()))
                            .children(action_error)
                            .child(body),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::attention::NoteKind;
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
                backup_failure: None,
                bad_lines: 0,
                backup_schedule: None,
                maint_schedule: None,
                initialized: true,
                init_failed: false,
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
        p.task_errors = vec!["j：執行紀錄 x 的開始時間無法解析：?".into()];
        let errors = page_errors(&p, Some(PathBuf::from("h.jsonl")));
        assert_eq!(
            errors,
            vec![
                "設定檔讀取失敗：壞了".to_string(),
                "歷程有 2 筆無法解析：h.jsonl".into(),
                "j：執行紀錄 x 的開始時間無法解析：?".into(),
                "rustic profile 讀取失敗：找不到 profile\n第二行".into(),
            ]
        );
    }

    /// 失敗代表右上已是「立即維護」時「立即備份」從任務頁消失，或反過來。
    #[::core::prelude::v1::test]
    fn secondary_start_is_the_other_task() {
        assert_eq!(secondary_start(TaskKind::Maintain), TaskKind::Backup);
        assert_eq!(secondary_start(TaskKind::Backup), TaskKind::Maintain);
    }

    /// 失敗代表沒有失敗的執行紀錄時仍出現「查看原因」，或有紀錄時沒有出現。
    #[::core::prelude::v1::test]
    fn failed_task_needs_a_record() {
        let note = |kind, link| Note {
            kind,
            text: String::new(),
            link,
        };
        let overdue = note(NoteKind::MaintOverdue, RowLink::Job);
        let unreadable = note(NoteKind::ReadError, RowLink::Job);
        let failed = note(NoteKind::MaintFailed, RowLink::Task("m1".into()));
        assert_eq!(failed_task(&[unreadable.clone(), overdue]), None);
        assert_eq!(failed_task(&[unreadable, failed]), Some("m1"));
        assert_eq!(failed_task(&[]), None);
    }
}
