//! 各畫面共用的操作狀態：[`crate::app::AppState`] 持有一個 [`OpsState`]，交給每個畫面讀取與啟動操作。
//! 它不屬於視窗，關閉主視窗後操作照常執行。

use std::collections::HashMap;

use gpui_kit::*;
use jiff::civil::DateTime;
use rustic_helper::history::TaskKind;
use rustic_helper::paths::Layout;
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
}

impl OpKind {
    pub fn label(self) -> &'static str {
        match self {
            OpKind::Usage => "空間用量",
            OpKind::Backup => "備份",
            OpKind::Maintain => "維護",
            OpKind::Verify => "verify",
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
    let exclusive = matches!(kind, OpKind::Backup | OpKind::Maintain);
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
    fn start(
        &mut self,
        job: &str,
        kind: OpKind,
        cli_running: &[RunningTask],
        started: DateTime,
    ) -> Result<(), &'static str> {
        can_start(job, kind, self.running.get(job).map(|r| r.kind), cli_running)?;
        if kind == OpKind::Usage {
            self.usage.remove(job);
        }
        self.running.insert(
            job.to_string(),
            Running {
                kind,
                progress: None,
                started,
            },
        );
        Ok(())
    }

    /// 操作結束時回傳它的種類、開始時間與結果。`at` 是空間用量結果的取得時間。
    fn apply(
        &mut self,
        job: &str,
        ev: OpEvent,
        at: DateTime,
    ) -> Option<(OpKind, DateTime, Result<(), String>)> {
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
                return Some((run.kind, run.started, res));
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
    },
}

impl OpsEvent {
    /// 備份、維護、verify 失敗時要顯示在提示列的字句。失敗不一定有歷程可看（任務 log 建立
    /// 失敗、執行緒異常結束），所以一律顯示。空間用量的失敗由 job 頁的用量欄顯示，不在此列。
    pub fn failure_notice(&self) -> Option<String> {
        let OpsEvent::Finished { job, kind, result, .. } = self;
        let err = result.as_ref().err()?;
        if *kind == OpKind::Usage {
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
        self.ops.start(&job, kind, cli_running, started).map_err(String::from)?;
        cx.notify();
        let rx = match actions::spawn(layout, job.clone(), kind, manual) {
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
        if let Some((kind, started, result)) = self.ops.apply(job, ev, at) {
            cx.emit(OpsEvent::Finished {
                job: job.to_string(),
                kind,
                result,
                started,
            });
        }
        cx.notify();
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
        assert_eq!(ops.start("a", OpKind::Backup, &[], at), Ok(()));
        assert!(ops.start("a", OpKind::Verify, &[], at).is_err());
        assert_eq!(ops.start("b", OpKind::Usage, &[], at), Ok(()));
        assert!(!ops.running.is_empty());

        assert_eq!(ops.apply("a", OpEvent::Usage(RepoUsage { bytes: 1, snapshots: 1 }), at), None);
        assert_eq!(
            ops.apply("a", OpEvent::Done(Ok(())), at),
            Some((OpKind::Backup, at, Ok(())))
        );
        assert!(!ops.running.contains_key("a"));
        assert!(!ops.running.is_empty());
        assert_eq!(
            ops.apply("b", OpEvent::Done(Err("boom".into())), at),
            Some((OpKind::Usage, at, Err("boom".into())))
        );
        assert!(ops.running.is_empty());
        assert_eq!(ops.start("a", OpKind::Verify, &[], at), Ok(()));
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
        let ev = |kind, result| OpsEvent::Finished { job: "a".into(), kind, result, started };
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
