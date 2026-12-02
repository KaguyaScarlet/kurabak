//! 各畫面共用的操作狀態：[`crate::app::AppState`] 持有一個 [`OpsState`]，交給每個畫面讀取與啟動操作。
//! 它不屬於視窗，關閉主視窗後操作照常執行。

use std::collections::HashMap;
use std::path::PathBuf;

use gpui_kit::component::button::*;
use gpui_kit::component::*;
use gpui_kit::*;
use jiff::civil::DateTime;
use kurabak_core::paths::Layout;
use kurabak_core::process::Cancel;
use smol::channel::Receiver;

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
    Init,
    /// 沿用既有 repository（[`OpsState::start_adopt`]）
    Adopt,
    /// 移除 job（[`OpsState::start_remove`]）。不能中止。
    Remove,
    /// 建立離線保存的備份包（[`OpsState::start_export`]）。不能中止；不佔 [`can_start`] 的
    /// 「一個 job 一個作業」，備份進行中也能做，只和移除、init、沿用互斥。
    Export,
}

impl OpKind {
    pub fn label(self) -> &'static str {
        match self {
            OpKind::Usage => "空間用量",
            OpKind::Backup => "備份",
            OpKind::Maintain => "維護",
            OpKind::Verify => "verify",
            OpKind::Init => "建立 repository",
            OpKind::Adopt => "沿用既有 repository",
            OpKind::Remove => "移除任務",
            OpKind::Export => "離線保存",
        }
    }

    /// 會留下任務紀錄（執行中標記與歷程）的操作。
    pub fn is_task(self) -> bool {
        !matches!(
            self,
            OpKind::Usage | OpKind::Adopt | OpKind::Remove | OpKind::Export
        )
    }
}

/// 能否啟動操作。除了離線保存（[`OpKind::Export`]，不經這裡）之外，同一個 job 同時只有一個
/// 操作（設計 §5.4）：備份與維護會搶同一個 repo 的鎖，init 與沿用會寫密碼檔，移除會刪掉整個
/// job 目錄。`running` 是該 job 正在執行的操作。
pub fn can_start(running: Option<OpKind>) -> Result<(), &'static str> {
    match running {
        Some(_) => Err("此任務正在執行"),
        None => Ok(()),
    }
}

pub struct Running {
    pub kind: OpKind,
    pub progress: Option<BackupProgress>,
    /// 備份等待重試中：下一次嘗試的本地開始時刻。下一次嘗試回報進度後清除。
    pub retry_at: Option<DateTime>,
    started: DateTime,
    /// 空間用量與移除不能中止，為 None。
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

/// init 或沿用進行中，不能離線保存或標記已離線保存的原因（[`OpsState::setup_running`]）。
pub const SETUP_RUNNING: &str = "此任務正在建立或沿用 repository";

/// 更新期間（下載到重新啟動）拒絕啟動任何作業。
pub const UPDATING: &str = "正在更新，無法開始執行";

/// 空間用量的結果與取得時間；失敗時是錯誤全文。
pub type UsageResult = Result<(RepoUsage, DateTime), String>;

#[derive(Default)]
struct Ops {
    running: HashMap<String, Running>,
    usage: HashMap<String, UsageResult>,
    /// 正在建立備份包的 job 與開始時間
    exporting: HashMap<String, DateTime>,
    /// 最近一次成功建立的備份包；下一次開始建立時清掉
    exported: HashMap<String, PathBuf>,
    /// 沿用、移除、離線保存最近一次失敗的全文（[`Self::failures`]）
    failures: HashMap<String, Vec<(OpKind, String)>>,
    /// 更新期間為 true，見 [`UPDATING`]。
    frozen: bool,
}

impl Ops {
    /// `job` 正在 init 或沿用 repository：密碼檔可能剛產生或剛複製進來，失敗時會被撤回或換掉。
    fn setup_running(&self, job: &str) -> bool {
        self.running
            .get(job)
            .is_some_and(|r| matches!(r.kind, OpKind::Init | OpKind::Adopt))
    }

    /// `job` 的沿用、移除、離線保存最近一次失敗的全文，每種最多一筆。這三種沒有任務歷程，
    /// 留在這裡讓 job 頁在作業結束後才打開時也看得到。同種作業成功或 [`Self::dismiss_failures`] 時清掉。
    fn failures(&self, job: &str) -> &[(OpKind, String)] {
        self.failures
            .get(job)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    fn dismiss_failures(&mut self, job: &str) {
        self.failures.remove(job);
    }

    /// 依結果更新 [`Self::failures`]；只記沿用、移除、離線保存，中止不算失敗。
    fn note_result(&mut self, job: &str, kind: OpKind, result: &Result<(), String>, aborted: bool) {
        if !matches!(kind, OpKind::Adopt | OpKind::Remove | OpKind::Export) || aborted {
            return;
        }
        let list = self.failures.entry(job.to_string()).or_default();
        list.retain(|(k, _)| *k != kind);
        if let Err(e) = result {
            list.push((kind, format!("{job}：{}失敗：{e}", kind.label())));
        }
        if list.is_empty() {
            self.failures.remove(job);
        }
    }

    /// `job` 現在能否啟動作業：更新期間一律不行，否則依 [`can_start`]。
    fn check_start(&self, job: &str) -> Result<(), &'static str> {
        if self.frozen {
            return Err(UPDATING);
        }
        can_start(self.running.get(job).map(|r| r.kind))
    }

    /// 執行中與建立備份包中的 job 與作業名稱，依 job 名稱排序。
    fn running_list(&self) -> Vec<(String, &'static str)> {
        let mut list: Vec<_> = self
            .running
            .iter()
            .map(|(job, r)| (job.clone(), r.kind.label()))
            .chain(
                self.exporting
                    .keys()
                    .map(|job| (job.clone(), OpKind::Export.label())),
            )
            .collect();
        list.sort();
        list
    }

    /// 開始建立備份包。和移除互斥：移除會刪掉正要打包的檔案；和 init、沿用互斥：
    /// 它們失敗時密碼檔會被撤回，打包的會是一份不存在的密碼。
    fn start_export(&mut self, job: &str, started: DateTime) -> Result<(), &'static str> {
        if self.frozen {
            return Err(UPDATING);
        }
        if self.exporting.contains_key(job) {
            return Err("此任務正在建立備份包");
        }
        if self
            .running
            .get(job)
            .is_some_and(|r| r.kind == OpKind::Remove)
        {
            return Err("此任務正在移除");
        }
        if self.setup_running(job) {
            return Err(SETUP_RUNNING);
        }
        self.exported.remove(job);
        self.exporting.insert(job.to_string(), started);
        Ok(())
    }

    /// 建立備份包結束；`res` 成功時是備份包路徑。
    fn finish_export(&mut self, job: &str, res: Result<PathBuf, String>) -> Option<OpsEvent> {
        let started = self.exporting.remove(job)?;
        let result = res.map(|path| {
            self.exported.insert(job.to_string(), path);
        });
        self.note_result(job, OpKind::Export, &result, false);
        Some(OpsEvent::Finished {
            job: job.to_string(),
            kind: OpKind::Export,
            result,
            started,
            aborted: false,
        })
    }

    /// 開始空間用量時清掉該 job 上一次的結果。`started` 是作業開始時間。
    /// 回傳要交給作業的中止開關；空間用量與移除不能中止，為 None。
    fn start(
        &mut self,
        job: &str,
        kind: OpKind,
        started: DateTime,
    ) -> Result<Option<Cancel>, &'static str> {
        self.check_start(job)?;
        if kind == OpKind::Remove && self.exporting.contains_key(job) {
            return Err("此任務正在建立備份包");
        }
        if kind == OpKind::Usage {
            self.usage.remove(job);
        }
        let cancel = (!matches!(kind, OpKind::Usage | OpKind::Remove)).then(Cancel::new);
        self.running.insert(
            job.to_string(),
            Running {
                kind,
                progress: None,
                retry_at: None,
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
            OpEvent::Progress(p) => {
                run.progress = Some(p);
                run.retry_at = None;
            }
            OpEvent::RetryWait(t) => run.retry_at = Some(t),
            OpEvent::RetryStart => {
                run.retry_at = None;
                run.progress = None;
            }
            OpEvent::Exported(_) => {}
            OpEvent::Usage(u) => {
                self.usage.insert(job.to_string(), Ok((u, at)));
            }
            OpEvent::Done(res) => {
                let run = self.running.remove(job).expect("上面剛取到");
                match (run.kind, &res) {
                    (OpKind::Usage, Err(e)) => {
                        self.usage.insert(job.to_string(), Err(e.clone()));
                    }
                    (OpKind::Remove, Ok(())) => {
                        self.usage.remove(job);
                        self.exported.remove(job);
                        self.failures.remove(job);
                    }
                    _ => {}
                }
                let aborted = run.aborting();
                self.note_result(job, run.kind, &res, aborted);
                return Some(OpsEvent::Finished {
                    job: job.to_string(),
                    kind: run.kind,
                    result: res,
                    started: run.started,
                    aborted,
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
    /// 備份、維護、verify、init、沿用、移除、離線保存失敗時要顯示在提示列的字句。失敗不一定有歷程可看
    /// （任務 log 建立失敗、執行緒異常結束、沿用、移除與離線保存本來就沒有任務），所以一律顯示；
    /// 離開 job 頁之後，總覽與任務頁的提示列也會顯示。沿用、移除、離線保存的全文另由
    /// [`OpsState::failures`] 留給 job 頁。空間用量的失敗由 job 頁的用量欄顯示，不在此列。
    pub fn failure_notice(&self) -> Option<String> {
        let OpsEvent::Finished {
            job,
            kind,
            result,
            aborted,
            ..
        } = self;
        let err = result.as_ref().err()?;
        if *kind == OpKind::Usage || *aborted {
            return None;
        }
        let first = err.lines().next().unwrap_or_default();
        Some(format!("{job}：{}失敗：{first}", kind.label()))
    }
}

/// 留在這裡給 job 頁顯示的有：空間用量的結果、最近一次建立的備份包路徑（[`Self::exported`]）、
/// 沿用／移除／離線保存失敗的全文（[`Self::failures`]）。各操作失敗的第一行另經
/// [`OpsEvent::failure_notice`] 顯示在當時所在畫面的提示列。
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

    /// `manual`：GUI 按鈕為 true，排程器為 false。被 [`can_start`] 擋下時回傳它的原因。
    pub fn start(
        &mut self,
        job: String,
        kind: OpKind,
        manual: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if matches!(kind, OpKind::Adopt | OpKind::Remove | OpKind::Export) {
            return Err(format!("{}需要經專用的入口啟動", kind.label()));
        }
        self.launch(job, kind, cx, move |layout, job, cancel| {
            actions::spawn(layout, job, kind, manual, cancel)
        })
    }

    /// 沿用既有 repository：把 `password_src` 複製成 job 的密碼檔並確認打得開。可中止。
    pub fn start_adopt(
        &mut self,
        job: String,
        password_src: PathBuf,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        self.launch(job, OpKind::Adopt, cx, move |layout, job, cancel| {
            actions::spawn_adopt(layout, job, password_src, cancel)
        })
    }

    /// 移除 job。執行期間這個 job 的其他作業（含排程）都會被 [`can_start`] 擋下。
    pub fn start_remove(&mut self, job: String, cx: &mut Context<Self>) -> Result<(), String> {
        self.launch(job, OpKind::Remove, cx, |layout, job, _| {
            actions::spawn_remove(layout, job)
        })
    }

    /// 把 job 的設定與 repo 密碼打包成 zip 放到 `dir`。
    /// 結束時送出 kind 為 [`OpKind::Export`] 的 [`OpsEvent::Finished`]，成功時備份包路徑
    /// 由 [`Self::exported`] 取得。
    pub fn start_export(
        &mut self,
        job: String,
        dir: PathBuf,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let Some(layout) = self.layout.clone() else {
            return Err("找不到資料目錄，無法執行".into());
        };
        let started = jiff::ZonedDateTime::now().datetime();
        self.ops.start_export(&job, started).map_err(String::from)?;
        cx.notify();
        let rx = match actions::spawn_export(layout, job.clone(), dir) {
            Ok(rx) => rx,
            Err(e) => {
                let msg = format!("無法建立執行緒：{e}");
                applog::line(&format!("{job}：{}{msg}", OpKind::Export.label()));
                self.finish_export(&job, Err(msg.clone()), cx);
                return Err(msg);
            }
        };
        cx.spawn(async move |this, cx| {
            let mut path = None;
            let res = loop {
                match rx.recv().await {
                    Ok(OpEvent::Exported(p)) => path = Some(p),
                    Ok(OpEvent::Done(Ok(()))) => {
                        break path.ok_or_else(|| "未回報備份包路徑（詳見 gui.log）".to_string());
                    }
                    Ok(OpEvent::Done(Err(e))) => break Err(e),
                    Ok(
                        OpEvent::Progress(_)
                        | OpEvent::RetryWait(_)
                        | OpEvent::RetryStart
                        | OpEvent::Usage(_),
                    ) => {}
                    Err(_) => {
                        let msg = "執行緒異常結束，未回報結果（詳見 gui.log）".to_string();
                        applog::line(&format!("{job}：{}{msg}", OpKind::Export.label()));
                        break Err(msg);
                    }
                }
            };
            this.update(cx, |this, cx| this.finish_export(&job, res, cx))
                .ok();
        })
        .detach();
        Ok(())
    }

    fn finish_export(&mut self, job: &str, res: Result<PathBuf, String>, cx: &mut Context<Self>) {
        if let Some(ev) = self.ops.finish_export(job, res) {
            cx.emit(ev);
        }
        cx.notify();
    }

    /// `job` 正在建立備份包。
    pub fn exporting(&self, job: &str) -> bool {
        self.ops.exporting.contains_key(job)
    }

    /// `job` 最近一次成功建立的備份包。
    pub fn exported(&self, job: &str) -> Option<&PathBuf> {
        self.ops.exported.get(job)
    }

    /// `job` 正在 init 或沿用 repository；這時不能離線保存，也不能標記已離線保存。
    pub fn setup_running(&self, job: &str) -> bool {
        self.ops.setup_running(job)
    }

    /// `job` 的沿用、移除、離線保存最近一次失敗的全文（[`OpKind`] 與文字）。
    pub fn failures(&self, job: &str) -> &[(OpKind, String)] {
        self.ops.failures(job)
    }

    /// 使用者關掉 job 頁的錯誤框。
    pub fn dismiss_failures(&mut self, job: &str, cx: &mut Context<Self>) {
        self.ops.dismiss_failures(job);
        cx.notify();
    }

    /// 登記作業後用 `spawn` 開執行緒，把它的事件轉給 [`Self::on_event`]。
    fn launch(
        &mut self,
        job: String,
        kind: OpKind,
        cx: &mut Context<Self>,
        spawn: impl FnOnce(Layout, String, Option<Cancel>) -> std::io::Result<Receiver<OpEvent>>,
    ) -> Result<(), String> {
        let Some(layout) = self.layout.clone() else {
            return Err("找不到資料目錄，無法執行".into());
        };
        let started = jiff::ZonedDateTime::now().datetime();
        let cancel = self.ops.start(&job, kind, started).map_err(String::from)?;
        cx.notify();
        let rx = match spawn(layout, job.clone(), cancel) {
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
                if this
                    .update(cx, |this, cx| this.on_event(&job, ev, cx))
                    .is_err()
                    || done
                {
                    return;
                }
            }
            let msg = "執行緒異常結束，未回報結果（詳見 gui.log）".to_string();
            applog::line(&format!("{job}：{}{msg}", kind.label()));
            this.update(cx, |this, cx| {
                this.on_event(&job, OpEvent::Done(Err(msg)), cx)
            })
            .ok();
        })
        .detach();
        Ok(())
    }

    fn on_event(&mut self, job: &str, ev: OpEvent, cx: &mut Context<Self>) {
        let at = jiff::ZonedDateTime::now().datetime();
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
        let task = cx
            .background_executor()
            .spawn(async move { cancel.cancel() });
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
            Some("目前的進度將被捨棄，下次執行時重新開始。"),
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

    /// 更新期間凍結：排程器與按鈕都經 `Ops::start`／`Ops::start_export`，在那裡被擋下。
    pub fn set_frozen(&mut self, frozen: bool, cx: &mut Context<Self>) {
        self.ops.frozen = frozen;
        cx.notify();
    }

    /// 排程器在標記時段已執行之前先問：被擋下時記為等待中，之後每次 tick 重試。
    pub fn check_start(&self, job: &str) -> Result<(), &'static str> {
        self.ops.check_start(job)
    }

    /// 更新前詢問時列出的作業。
    pub fn running_list(&self) -> Vec<(String, &'static str)> {
        self.ops.running_list()
    }

    /// 為 true 時結束程式要先確認（設計 §3.1）。
    pub fn any_running(&self) -> bool {
        !self.ops.running.is_empty() || !self.ops.exporting.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::datetime;

    /// 失敗代表下一次嘗試開始後，按鈕仍停在「等待重試」，看不到進度。
    #[::core::prelude::v1::test]
    fn progress_clears_retry_wait() {
        let at = datetime(2026, 12, 2, 2, 0, 0, 0);
        let t = datetime(2026, 12, 2, 2, 10, 0, 0);
        let mut ops = Ops::default();
        ops.start("j", OpKind::Backup, at).unwrap();
        ops.apply("j", OpEvent::RetryWait(t), at);
        assert_eq!(ops.running.get("j").unwrap().retry_at, Some(t));
        let p = BackupProgress {
            percent: 1.0,
            bytes_done: 1,
            total_bytes: 100,
        };
        ops.apply("j", OpEvent::Progress(p), at);
        assert_eq!(ops.running.get("j").unwrap().retry_at, None);
    }

    /// 失敗代表下一次嘗試在回報進度前（開啟 repo、讀取雲端 index）或回報前就失敗時，
    /// 按鈕仍顯示已過的重試時刻或上一次嘗試的進度。
    #[::core::prelude::v1::test]
    fn retry_start_clears_wait_and_old_progress() {
        let at = datetime(2026, 12, 2, 2, 0, 0, 0);
        let mut ops = Ops::default();
        ops.start("j", OpKind::Backup, at).unwrap();
        let p = BackupProgress {
            percent: 37.0,
            bytes_done: 37,
            total_bytes: 100,
        };
        ops.apply("j", OpEvent::Progress(p), at);
        ops.apply(
            "j",
            OpEvent::RetryWait(datetime(2026, 12, 2, 2, 10, 0, 0)),
            at,
        );
        ops.apply("j", OpEvent::RetryStart, at);
        let run = ops.running.get("j").unwrap();
        assert_eq!(run.retry_at, None);
        assert!(run.progress.is_none());
    }

    /// 失敗代表移除 job 進行中時，排程器或按鈕還能對同一個 job 啟動作業（會重建剛刪掉的 job 目錄），
    /// 同一個 job 有作業時還能移除，移除可以被中止（刪到一半），或移除成功後還留著該 job 的空間用量。
    #[::core::prelude::v1::test]
    fn remove_excludes_everything() {
        let at = datetime(2026, 11, 13, 9, 0, 0, 0);
        let mut ops = Ops::default();
        ops.start("a", OpKind::Usage, at).unwrap();
        ops.apply(
            "a",
            OpEvent::Usage(RepoUsage {
                bytes: 1,
                snapshots: 1,
            }),
            at,
        );
        ops.apply("a", OpEvent::Done(Ok(())), at);

        assert!(matches!(ops.start("a", OpKind::Remove, at), Ok(None)));
        for kind in [
            OpKind::Backup,
            OpKind::Maintain,
            OpKind::Verify,
            OpKind::Usage,
            OpKind::Init,
            OpKind::Adopt,
            OpKind::Remove,
        ] {
            assert!(ops.start("a", kind, at).is_err(), "{kind:?}");
        }
        assert!(ops.start("b", OpKind::Backup, at).is_ok());

        let ev = ops.apply("a", OpEvent::Done(Ok(())), at).unwrap();
        assert_eq!(ev, finished("a", OpKind::Remove, at, Ok(()), false));
        assert!(!ops.usage.contains_key("a"));

        ops.start("a", OpKind::Usage, at).unwrap();
        assert!(ops.start("a", OpKind::Remove, at).is_err());
    }

    /// 失敗代表更新下載期間排程或按鈕仍能啟動作業（替換時會在未經同意的情況下被終止），
    /// 或更新取消後作業仍無法啟動。
    #[::core::prelude::v1::test]
    fn frozen_rejects_every_start() {
        let at = datetime(2026, 11, 30, 9, 0, 0, 0);
        let mut ops = Ops {
            frozen: true,
            ..Ops::default()
        };
        assert_eq!(ops.start("a", OpKind::Backup, at).err(), Some(UPDATING));
        assert_eq!(ops.start_export("a", at), Err(UPDATING));
        ops.frozen = false;
        assert!(ops.start("a", OpKind::Backup, at).is_ok());
        assert!(ops.start_export("b", at).is_ok());
    }

    /// 失敗代表排程器在更新下載期間看不到凍結：時段被當成已執行而跳過，更新取消或失敗後也不補跑。
    #[::core::prelude::v1::test]
    fn check_start_reports_frozen_for_scheduler() {
        let at = datetime(2026, 11, 30, 9, 0, 0, 0);
        let mut ops = Ops::default();
        assert_eq!(ops.check_start("a"), Ok(()));
        ops.frozen = true;
        assert_eq!(ops.check_start("a"), Err(UPDATING));
        ops.frozen = false;
        ops.start("a", OpKind::Backup, at).unwrap();
        assert!(ops.check_start("a").is_err());
    }

    /// 失敗代表更新前的詢問漏列建立備份包中的 job，或列出順序不固定。
    #[::core::prelude::v1::test]
    fn running_list_includes_exports_sorted() {
        let at = datetime(2026, 11, 30, 9, 0, 0, 0);
        let mut ops = Ops::default();
        ops.start("b", OpKind::Backup, at).unwrap();
        ops.start_export("a", at).unwrap();
        assert_eq!(
            ops.running_list(),
            vec![
                ("a".to_string(), OpKind::Export.label()),
                ("b".to_string(), OpKind::Backup.label()),
            ]
        );
    }

    /// 失敗代表沿用既有 repository 能和備份、維護、init 同時執行，不能中止，
    /// 或沿用、移除失敗時提示列不顯示（離開 job 頁後就沒有其他地方看得到）。
    #[::core::prelude::v1::test]
    fn adopt_is_exclusive_abortable_and_reported() {
        let at = datetime(2026, 11, 13, 9, 0, 0, 0);
        assert!(can_start(Some(OpKind::Backup)).is_err());
        assert!(can_start(Some(OpKind::Init)).is_err());

        let mut ops = Ops::default();
        assert!(ops.start("j", OpKind::Adopt, at).unwrap().is_some());
        assert!(ops.running["j"].can_abort());

        let failed = |kind| {
            finished(
                "j",
                kind,
                at,
                Err("rustic cat config 失敗\n詳細".into()),
                false,
            )
        };
        assert_eq!(
            failed(OpKind::Adopt).failure_notice(),
            Some("j：沿用既有 repository失敗：rustic cat config 失敗".into())
        );
        assert_eq!(
            failed(OpKind::Remove).failure_notice(),
            Some("j：移除任務失敗：rustic cat config 失敗".into())
        );
        assert!(!OpKind::Adopt.is_task() && !OpKind::Remove.is_task() && OpKind::Init.is_task());
    }

    /// 失敗代表備份進行中不能離線保存（init 後排程隨時開始首次備份，那時正需要保存密碼）、
    /// 離線保存能和移除同時進行（打包到一半檔案被刪）、同一個 job 能同時建兩個備份包、
    /// 或結果沒有留給畫面（路徑）或提示列（失敗）。
    #[::core::prelude::v1::test]
    fn export_runs_beside_backup_but_not_remove() {
        let at = datetime(2026, 11, 13, 9, 0, 0, 0);
        let mut ops = Ops::default();
        ops.start("j", OpKind::Backup, at).unwrap();
        assert!(ops.start_export("j", at).is_ok());
        assert!(ops.start_export("j", at).is_err());

        let ok = ops
            .finish_export("j", Ok(PathBuf::from("/x/a.zip")))
            .unwrap();
        assert_eq!(ok, finished("j", OpKind::Export, at, Ok(()), false));
        assert_eq!(ops.exported.get("j"), Some(&PathBuf::from("/x/a.zip")));
        assert_eq!(ops.finish_export("j", Ok(PathBuf::new())), None);

        ops.start_export("j", at).unwrap();
        assert!(!ops.exported.contains_key("j"));
        let err = ops
            .finish_export("j", Err("寫入失敗\n詳細".into()))
            .unwrap();
        assert_eq!(
            err.failure_notice(),
            Some("j：離線保存失敗：寫入失敗".into())
        );
        assert!(!ops.exported.contains_key("j"));

        ops.apply("j", OpEvent::Done(Ok(())), at);
        ops.start_export("j", at).unwrap();
        assert_eq!(
            ops.start("j", OpKind::Remove, at).err(),
            Some("此任務正在建立備份包")
        );
        ops.finish_export("j", Err("x".into()));
        ops.start("j", OpKind::Remove, at).unwrap();
        assert_eq!(ops.start_export("j", at), Err("此任務正在移除"));
        assert!(!OpKind::Export.is_task());
    }

    /// 失敗代表沿用或 init 進行中還能離線保存或標記：沿用失敗會撤回密碼檔，備份包與紀錄卻留著，
    /// 指向一份已不存在的密碼。
    #[::core::prelude::v1::test]
    fn export_refused_while_setup_runs() {
        let at = datetime(2026, 11, 13, 9, 0, 0, 0);
        for kind in [OpKind::Adopt, OpKind::Init] {
            let mut ops = Ops::default();
            ops.start("j", kind, at).unwrap();
            assert!(ops.setup_running("j"), "{kind:?}");
            assert_eq!(
                ops.start_export("j", at),
                Err("此任務正在建立或沿用 repository")
            );
            assert!(ops.start_export("k", at).is_ok());
            ops.apply("j", OpEvent::Done(Err("x".into())), at);
            assert!(!ops.setup_running("j"));
            assert!(ops.start_export("j", at).is_ok());
        }
    }

    /// 失敗代表沿用、移除、離線保存失敗後，離開 job 頁再回來就看不到原因（這三種沒有任務歷程），
    /// 中止被當成失敗留下，同種作業成功或使用者關閉後錯誤還在，或任務類作業的失敗也被留在這裡。
    #[::core::prelude::v1::test]
    fn failures_kept_until_success_or_dismissed() {
        let at = datetime(2026, 11, 13, 9, 0, 0, 0);
        let mut ops = Ops::default();
        ops.start("j", OpKind::Adopt, at).unwrap();
        ops.apply(
            "j",
            OpEvent::Done(Err("rustic cat config 失敗\n詳細".into())),
            at,
        );
        ops.start_export("j", at).unwrap();
        ops.finish_export("j", Err("寫入失敗".into()));
        ops.start("j", OpKind::Backup, at).unwrap();
        ops.apply("j", OpEvent::Done(Err("備份失敗".into())), at);
        assert_eq!(
            ops.failures("j"),
            [
                (
                    OpKind::Adopt,
                    "j：沿用既有 repository失敗：rustic cat config 失敗\n詳細".to_string()
                ),
                (OpKind::Export, "j：離線保存失敗：寫入失敗".to_string()),
            ]
        );
        assert!(ops.failures("k").is_empty());

        ops.start("j", OpKind::Adopt, at).unwrap();
        ops.apply("j", OpEvent::Done(Ok(())), at);
        assert_eq!(ops.failures("j").len(), 1);
        ops.dismiss_failures("j");
        assert!(ops.failures("j").is_empty());

        let cancel = ops.start("j", OpKind::Adopt, at).unwrap().unwrap();
        cancel.cancel();
        ops.apply("j", OpEvent::Done(Err("操作已中止".into())), at);
        assert!(ops.failures("j").is_empty());

        ops.start("j", OpKind::Remove, at).unwrap();
        ops.apply("j", OpEvent::Done(Err("刪不掉".into())), at);
        assert_eq!(ops.failures("j").len(), 1);
        ops.start_export("j", at).unwrap();
        ops.finish_export("j", Ok(PathBuf::from("/x/a.zip")));
        ops.start("j", OpKind::Remove, at).unwrap();
        ops.apply("j", OpEvent::Done(Ok(())), at);
        assert!(ops.failures("j").is_empty());
        assert!(!ops.exported.contains_key("j"));
    }

    /// 失敗代表同一個 job 能同時跑兩個操作、不同 job 互相擋住，
    /// 或有操作在跑時結束程式不會要求確認。
    #[::core::prelude::v1::test]
    fn one_op_per_job_and_quit_needs_confirm() {
        let at = datetime(2026, 11, 10, 9, 0, 0, 0);
        let mut ops = Ops::default();
        assert!(ops.running.is_empty());
        assert!(ops.start("a", OpKind::Backup, at).is_ok());
        assert!(ops.start("a", OpKind::Verify, at).is_err());
        assert!(ops.start("b", OpKind::Usage, at).is_ok());
        assert!(!ops.running.is_empty());

        assert_eq!(
            ops.apply(
                "a",
                OpEvent::Usage(RepoUsage {
                    bytes: 1,
                    snapshots: 1
                }),
                at
            ),
            None
        );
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
        assert!(ops.start("a", OpKind::Verify, at).is_ok());
    }

    fn finished(
        job: &str,
        kind: OpKind,
        started: DateTime,
        result: Result<(), String>,
        aborted: bool,
    ) -> OpsEvent {
        OpsEvent::Finished {
            job: job.into(),
            kind,
            result,
            started,
            aborted,
        }
    }

    /// 失敗代表按了「中止」的作業被當成失敗（提示列與通知會報錯），中止後按鈕還能再按，
    /// 或空間用量也出現「中止」按鈕。
    #[::core::prelude::v1::test]
    fn aborted_op_is_not_a_failure() {
        let at = datetime(2026, 11, 10, 9, 0, 0, 0);
        let mut ops = Ops::default();
        let cancel = ops.start("a", OpKind::Maintain, at).unwrap().unwrap();
        assert!(ops.running["a"].can_abort());
        cancel.cancel();
        assert!(!ops.running["a"].can_abort());
        assert!(ops.running["a"].aborting());
        let ev = ops
            .apply("a", OpEvent::Done(Err("操作已中止".into())), at)
            .unwrap();
        assert_eq!(
            ev,
            finished("a", OpKind::Maintain, at, Err("操作已中止".into()), true)
        );
        assert_eq!(ev.failure_notice(), None);

        assert!(ops.start("a", OpKind::Usage, at).unwrap().is_none());
        assert!(!ops.running["a"].can_abort());
    }

    /// 失敗代表空間用量的結果或失敗原因沒有留給畫面顯示、其他操作的失敗被當成空間用量的失敗，
    /// 或重新查詢時舊的結果沒清掉。
    #[::core::prelude::v1::test]
    fn usage_result_kept_until_next_usage() {
        let at = datetime(2026, 11, 10, 9, 0, 0, 0);
        let mut ops = Ops::default();
        ops.start("a", OpKind::Usage, at).unwrap();
        ops.apply("a", OpEvent::Done(Err("無法連線".into())), at);
        assert!(matches!(ops.usage.get("a"), Some(Err(e)) if e == "無法連線"));

        ops.start("a", OpKind::Verify, at).unwrap();
        ops.apply("a", OpEvent::Done(Err("不一致".into())), at);
        assert!(matches!(ops.usage.get("a"), Some(Err(e)) if e == "無法連線"));

        ops.start("a", OpKind::Usage, at).unwrap();
        assert!(!ops.usage.contains_key("a"));
        ops.apply(
            "a",
            OpEvent::Usage(RepoUsage {
                bytes: 1,
                snapshots: 2,
            }),
            at,
        );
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
            ev(
                OpKind::Backup,
                Err("無法建立執行 log：權限不足\n詳細".into())
            )
            .failure_notice(),
            Some("a：備份失敗：無法建立執行 log：權限不足".into())
        );
        assert_eq!(
            ev(
                OpKind::Maintain,
                Err("執行緒異常結束，未回報結果（詳見 gui.log）".into())
            )
            .failure_notice(),
            Some("a：維護失敗：執行緒異常結束，未回報結果（詳見 gui.log）".into())
        );
        assert_eq!(ev(OpKind::Verify, Ok(())).failure_notice(), None);
        assert_eq!(
            ev(OpKind::Usage, Err("無法連線".into())).failure_notice(),
            None
        );
    }
}
