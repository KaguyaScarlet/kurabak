//! 各畫面共用的操作狀態：[`crate::app::AppState`] 持有一個 [`OpsState`]，交給每個畫面讀取與啟動操作。
//! 它不屬於視窗，關閉主視窗後操作照常執行。

use std::collections::HashMap;

use gpui_kit::component::button::*;
use gpui_kit::component::*;
use gpui_kit::*;
use jiff::civil::DateTime;
use rustic_helper::history::TaskKind;
use rustic_helper::paths::Layout;
use rustic_helper::process::Cancel;
use rustic_helper::task::RunningTask;

use crate::applog;
use crate::model::progress::BackupProgress;
use crate::model::query::RepoUsage;
use crate::ui::actions::{self, OpEvent};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpKind {
    Usage,
    Backup,
    Maintain,
    Verify,
    #[cfg_attr(not(test), expect(dead_code, reason = "尚無畫面入口啟動"))]
    Init,
}

impl OpKind {
    pub fn label(self) -> &'static str {
        match self {
            OpKind::Usage => "空間用量",
            OpKind::Backup => "備份",
            OpKind::Maintain => "維護",
            OpKind::Verify => "verify",
            OpKind::Init => "建立 repository",
        }
    }
}

/// 能否啟動操作。同一個 job 同時只有一個 GUI 操作（設計 §5.4）；備份（含 seed）與維護
/// 會搶同一個 repo 的鎖，CLI 正在跑其中之一時，GUI 不再啟動備份或維護。
/// `cli_running` 是該 job 的 [`rustic_helper::task::running`]。
pub fn can_start(
    _job: &str,
    kind: OpKind,
    gui_running: Option<OpKind>,
    cli_running: &[RunningTask],
) -> Result<(), &'static str> {
    if gui_running.is_some() {
        return Err("此 job 已有作業正在執行");
    }
    let exclusive = matches!(kind, OpKind::Backup | OpKind::Maintain | OpKind::Init);
    let cli_busy = cli_running
        .iter()
        .any(|t| matches!(t.kind, TaskKind::Backup | TaskKind::Seed | TaskKind::Maintain));
    if exclusive && cli_busy {
        return Err("此 job 的備份或維護正在執行");
    }
    Ok(())
}

pub struct Running {
    pub kind: OpKind,
    pub progress: Option<BackupProgress>,
    started: DateTime,
    /// 空間用量不能中止，為 None。
    cancel: Option<Cancel>,
}

impl Running {
    /// 可以按「中止」：可中止的種類，且還沒中止過。
    pub fn can_abort(&self) -> bool {
        self.cancel.as_ref().is_some_and(|c| !c.is_cancelled())
    }

    /// 已按下「中止」，等作業收尾中。
    pub fn aborting(&self) -> bool {
        self.cancel.as_ref().is_some_and(Cancel::is_cancelled)
    }
}

/// 空間用量的結果與取得時間；失敗時是錯誤全文。
pub type UsageResult = Result<(RepoUsage, DateTime), String>;

#[derive(Default)]
struct Ops {
    running: HashMap<String, Running>,
    usage: HashMap<String, UsageResult>,
}

impl Ops {
    /// 開始空間用量時清掉該 job 上一次的結果。`started` 是作業開始時間。
    /// 回傳要交給作業的中止開關；空間用量不能中止，為 None。
    fn start(
        &mut self,
        job: &str,
        kind: OpKind,
        cli_running: &[RunningTask],
        started: DateTime,
    ) -> Result<Option<Cancel>, &'static str> {
        can_start(job, kind, self.running.get(job).map(|r| r.kind), cli_running)?;
        if kind == OpKind::Usage {
            self.usage.remove(job);
        }
        let cancel = (kind != OpKind::Usage).then(Cancel::new);
        self.running.insert(
            job.to_string(),
            Running {
                kind,
                progress: None,
                started,
                cancel: cancel.clone(),
            },
        );
        Ok(cancel)
    }

    /// 操作結束時回傳 [`OpsEvent::Finished`]。`at` 是空間用量結果的取得時間。
    fn apply(&mut self, job: &str, ev: OpEvent, at: DateTime) -> Option<OpsEvent> {
        let run = self.running.get_mut(job)?;
        match ev {
            OpEvent::Progress(p) => run.progress = Some(p),
            OpEvent::Usage(u) => {
                self.usage.insert(job.to_string(), Ok((u, at)));
            }
            OpEvent::Done(res) => {
                let run = self.running.remove(job).expect("上面剛取到");
                if let (OpKind::Usage, Err(e)) = (run.kind, &res) {
                    self.usage.insert(job.to_string(), Err(e.clone()));
                }
                return Some(OpsEvent::Finished {
                    job: job.to_string(),
                    kind: run.kind,
                    result: res,
                    started: run.started,
                    aborted: run.aborting(),
                });
            }
        }
        None
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum OpsEvent {
    Finished {
        job: String,
        kind: OpKind,
        result: Result<(), String>,
        /// 作業開始時間
        started: DateTime,
        /// 使用者按了「中止」。不算失敗：不顯示在提示列，也不發通知。
        aborted: bool,
    },
}

impl OpsEvent {
    /// 備份、維護、verify 失敗時要顯示在提示列的字句。失敗不一定有歷程可看（任務 log 建立
    /// 失敗、執行緒異常結束），所以一律顯示。空間用量的失敗由 job 頁的用量欄顯示，不在此列。
    pub fn failure_notice(&self) -> Option<String> {
        let OpsEvent::Finished { job, kind, result, aborted, .. } = self;
        let err = result.as_ref().err()?;
        if *kind == OpKind::Usage || *aborted {
            return None;
        }
        let first = err.lines().next().unwrap_or_default();
        Some(format!("{job}：{}失敗：{first}", kind.label()))
    }
}

/// 空間用量的結果留在這裡給 job 頁顯示；其他操作的失敗經 [`OpsEvent::failure_notice`] 顯示。
pub struct OpsState {
    layout: Option<Layout>,
    ops: Ops,
}

impl EventEmitter<OpsEvent> for OpsState {}

impl OpsState {
    pub fn new(layout: Option<Layout>) -> Self {
        Self {
            layout,
            ops: Ops::default(),
        }
    }

    /// `cli_running` 是該 job 目前由 CLI 執行中的任務。`manual`：GUI 按鈕為 true，排程器為 false。
    /// 被 [`can_start`] 擋下時回傳它的原因。
    pub fn start(
        &mut self,
        job: String,
        kind: OpKind,
        cli_running: &[RunningTask],
        manual: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let Some(layout) = self.layout.clone() else {
            return Err("找不到資料目錄，無法執行".into());
        };
        let started = jiff::Zoned::now().datetime();
        let cancel = self.ops.start(&job, kind, cli_running, started).map_err(String::from)?;
        cx.notify();
        let rx = match actions::spawn(layout, job.clone(), kind, manual, cancel) {
            Ok(rx) => rx,
            Err(e) => {
                let msg = format!("無法建立執行緒：{e}");
                applog::line(&format!("{job}：{}{msg}", kind.label()));
                self.on_event(&job, OpEvent::Done(Err(msg.clone())), cx);
                return Err(msg);
            }
        };
        cx.spawn(async move |this, cx| {
            while let Ok(ev) = rx.recv().await {
                let done = matches!(ev, OpEvent::Done(_));
                if this.update(cx, |this, cx| this.on_event(&job, ev, cx)).is_err() || done {
                    return;
                }
            }
            let msg = "執行緒異常結束，未回報結果（詳見 gui.log）".to_string();
            applog::line(&format!("{job}：{}{msg}", kind.label()));
            this.update(cx, |this, cx| this.on_event(&job, OpEvent::Done(Err(msg)), cx))
                .ok();
        })
        .detach();
        Ok(())
    }

    fn on_event(&mut self, job: &str, ev: OpEvent, cx: &mut Context<Self>) {
        let at = jiff::Zoned::now().datetime();
        if let Some(ev) = self.ops.apply(job, ev, at) {
            cx.emit(ev);
        }
        cx.notify();
    }

    /// 中止 `job` 開始於 `started` 的作業。確認視窗開著時作業可能已經結束、甚至換成了
    /// 下一個作業，所以用開始時間認人。
    pub fn abort(&mut self, job: &str, started: DateTime, cx: &mut Context<Self>) {
        let Some(run) = self.ops.running.get(job).filter(|r| r.started == started) else {
            return;
        };
        let Some(cancel) = run.cancel.clone() else {
            return;
        };
        applog::line(&format!("{job}：使用者中止{}", run.kind.label()));
        // job 建立失敗時 cancel 會等 taskkill，不能卡住 UI；做完再重繪，按鈕才會變成「中止中…」。
        let task = cx.background_executor().spawn(async move { cancel.cancel() });
        cx.spawn(async move |this, cx| {
            task.await;
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
    }

    /// 詢問後中止 `job` 目前的作業。
    pub fn confirm_abort(ops: &Entity<Self>, job: &str, window: &mut Window, cx: &mut App) {
        let Some(run) = ops.read(cx).running(job) else {
            return;
        };
        let (kind, started) = (run.kind, run.started);
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("中止 {job} 的{}？", kind.label()),
            Some("目前的進度會捨棄，下次執行會重新開始。"),
            &["中止", "取消"],
            cx,
        );
        let (ops, job) = (ops.clone(), job.to_string());
        cx.spawn(async move |cx| {
            if answer.await == Ok(0) {
                cx.update(|cx| ops.update(cx, |ops, cx| ops.abort(&job, started, cx)));
            }
        })
        .detach();
    }

    /// `job` 正在執行可中止的作業時的「中止」按鈕；已按過時停用並顯示「中止中…」。
    pub fn abort_button(ops: &Entity<Self>, job: &str, cx: &App) -> Option<AnyElement> {
        let run = ops.read(cx).running(job)?;
        if run.aborting() {
            let b = Button::new("abort").small().label("中止中…").disabled(true);
            return Some(b.into_any_element());
        }
        if !run.can_abort() {
            return None;
        }
        let (ops, job) = (ops.clone(), job.to_string());
        Some(
            Button::new("abort")
                .small()
                .danger()
                .outline()
                .label("中止")
                .on_click(move |_, window, cx| Self::confirm_abort(&ops, &job, window, cx))
                .into_any_element(),
        )
    }

    pub fn running(&self, job: &str) -> Option<&Running> {
        self.ops.running.get(job)
    }

    pub fn usage(&self, job: &str) -> Option<&UsageResult> {
        self.ops.usage.get(job)
    }

    /// 為 true 時結束程式要先確認（設計 §3.1）。
    pub fn any_running(&self) -> bool {
        !self.ops.running.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::datetime;

    fn cli(kind: TaskKind) -> RunningTask {
        RunningTask {
            id: "t".into(),
            kind,
            started: "2026-11-10 03:00:00".into(),
            log: "logs/x.log".into(),
            manual: false,
        }
    }

    /// 失敗代表 init 和備份或維護可以同時對同一個 repo 執行。
    #[::core::prelude::v1::test]
    fn init_is_exclusive() {
        assert!(can_start("j", OpKind::Init, None, &[cli(TaskKind::Maintain)]).is_err());
        assert!(can_start("j", OpKind::Init, None, &[cli(TaskKind::Backup)]).is_err());
    }

    /// 失敗代表同一個 job 的備份與維護能同時執行（會搶 repo 鎖），或 CLI 正在跑備份或維護時 GUI 還能再啟動。
    #[::core::prelude::v1::test]
    fn backup_and_maintain_are_exclusive() {
        use OpKind::*;
        assert_eq!(
            can_start("a", Maintain, Some(Backup), &[]),
            Err("此 job 已有作業正在執行")
        );
        assert_eq!(
            can_start("a", Backup, None, &[cli(TaskKind::Maintain)]),
            Err("此 job 的備份或維護正在執行")
        );
        assert_eq!(
            can_start("a", Maintain, None, &[cli(TaskKind::Seed)]),
            Err("此 job 的備份或維護正在執行")
        );
        assert_eq!(
            can_start("a", Verify, Some(Usage), &[]),
            Err("此 job 已有作業正在執行")
        );
        assert_eq!(can_start("a", Verify, None, &[cli(TaskKind::Backup)]), Ok(()));
        assert_eq!(can_start("a", Usage, None, &[cli(TaskKind::Seed)]), Ok(()));
        assert_eq!(can_start("a", Backup, None, &[cli(TaskKind::Verify)]), Ok(()));
        assert_eq!(can_start("a", Backup, None, &[]), Ok(()));
    }

    /// 失敗代表同一個 job 能同時跑兩個操作、不同 job 互相擋住，
    /// 或有操作在跑時結束程式不會要求確認。
    #[::core::prelude::v1::test]
    fn one_op_per_job_and_quit_needs_confirm() {
        let at = datetime(2026, 11, 10, 9, 0, 0, 0);
        let mut ops = Ops::default();
        assert!(ops.running.is_empty());
        assert!(ops.start("a", OpKind::Backup, &[], at).is_ok());
        assert!(ops.start("a", OpKind::Verify, &[], at).is_err());
        assert!(ops.start("b", OpKind::Usage, &[], at).is_ok());
        assert!(!ops.running.is_empty());

        assert_eq!(ops.apply("a", OpEvent::Usage(RepoUsage { bytes: 1, snapshots: 1 }), at), None);
        assert_eq!(
            ops.apply("a", OpEvent::Done(Ok(())), at),
            Some(finished("a", OpKind::Backup, at, Ok(()), false))
        );
        assert!(!ops.running.contains_key("a"));
        assert!(!ops.running.is_empty());
        assert_eq!(
            ops.apply("b", OpEvent::Done(Err("boom".into())), at),
            Some(finished("b", OpKind::Usage, at, Err("boom".into()), false))
        );
        assert!(ops.running.is_empty());
        assert!(ops.start("a", OpKind::Verify, &[], at).is_ok());
    }

    fn finished(
        job: &str,
        kind: OpKind,
        started: DateTime,
        result: Result<(), String>,
        aborted: bool,
    ) -> OpsEvent {
        OpsEvent::Finished { job: job.into(), kind, result, started, aborted }
    }

    /// 失敗代表按了「中止」的作業被當成失敗（提示列與通知會報錯），中止後按鈕還能再按，
    /// 或空間用量也出現「中止」按鈕。
    #[::core::prelude::v1::test]
    fn aborted_op_is_not_a_failure() {
        let at = datetime(2026, 11, 10, 9, 0, 0, 0);
        let mut ops = Ops::default();
        let cancel = ops.start("a", OpKind::Maintain, &[], at).unwrap().unwrap();
        assert!(ops.running["a"].can_abort());
        cancel.cancel();
        assert!(!ops.running["a"].can_abort());
        assert!(ops.running["a"].aborting());
        let ev = ops.apply("a", OpEvent::Done(Err("操作已中止".into())), at).unwrap();
        assert_eq!(ev, finished("a", OpKind::Maintain, at, Err("操作已中止".into()), true));
        assert_eq!(ev.failure_notice(), None);

        assert!(ops.start("a", OpKind::Usage, &[], at).unwrap().is_none());
        assert!(!ops.running["a"].can_abort());
    }

    /// 失敗代表空間用量的結果或失敗原因沒有留給畫面顯示、其他操作的失敗被當成空間用量的失敗，
    /// 或重新查詢時舊的結果沒清掉。
    #[::core::prelude::v1::test]
    fn usage_result_kept_until_next_usage() {
        let at = datetime(2026, 11, 10, 9, 0, 0, 0);
        let mut ops = Ops::default();
        ops.start("a", OpKind::Usage, &[], at).unwrap();
        ops.apply("a", OpEvent::Done(Err("無法連線".into())), at);
        assert!(matches!(ops.usage.get("a"), Some(Err(e)) if e == "無法連線"));

        ops.start("a", OpKind::Verify, &[], at).unwrap();
        ops.apply("a", OpEvent::Done(Err("不一致".into())), at);
        assert!(matches!(ops.usage.get("a"), Some(Err(e)) if e == "無法連線"));

        ops.start("a", OpKind::Usage, &[], at).unwrap();
        assert!(!ops.usage.contains_key("a"));
        ops.apply("a", OpEvent::Usage(RepoUsage { bytes: 1, snapshots: 2 }), at);
        ops.apply("a", OpEvent::Done(Ok(())), at);
        assert!(matches!(ops.usage.get("a"), Some(Ok((u, t))) if u.snapshots == 2 && *t == at));
    }

    /// 失敗代表沒有任務紀錄的備份、維護、verify 失敗（任務 log 建立失敗、執行緒異常結束）
    /// 在畫面上不顯示，或提示列塞進整段錯誤而非第一行。
    #[::core::prelude::v1::test]
    fn failure_notice_shows_first_line_of_error() {
        let started = datetime(2026, 11, 10, 9, 0, 0, 0);
        let ev = |kind, result| finished("a", kind, started, result, false);
        assert_eq!(
            ev(OpKind::Backup, Err("無法建立任務 log：權限不足\n詳細".into())).failure_notice(),
            Some("a：備份失敗：無法建立任務 log：權限不足".into())
        );
        assert_eq!(
            ev(OpKind::Maintain, Err("執行緒異常結束，未回報結果（詳見 gui.log）".into()))
                .failure_notice(),
            Some("a：維護失敗：執行緒異常結束，未回報結果（詳見 gui.log）".into())
        );
        assert_eq!(ev(OpKind::Verify, Ok(())).failure_notice(), None);
        assert_eq!(ev(OpKind::Usage, Err("無法連線".into())).failure_notice(), None);
    }
}
