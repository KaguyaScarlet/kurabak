//! 內建排程器（設計 §3.2）：每 [`TICK`] 讀一次所有 job 的 `kurabak.toml`、歷程與執行中的任務，
//! 時間到就經 [`OpsState::start`] 啟動備份或維護（`manual: false`）。只在 Primary 實體建立。

use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui_kit::*;
use jiff::civil::DateTime;
use kurabak_core::history::{self, TaskKind, TaskRecord};
use kurabak_core::job::Job;
use kurabak_core::paths::Layout;
use kurabak_core::task::{self, RunningTask};
use kurabak_core::verbs::load_job;

use crate::app::AppState;
use crate::applog;
use crate::model::autorun::{Decision, base_time, decide, first_slot};
use crate::model::job::recent_when;
use crate::model::overview::Tone;
use crate::ui::ops::{OpKind, OpsState};

/// 排程精度到分鐘即可，30 秒讓「到點」最多晚半分鐘。
pub const TICK: Duration = Duration::from_secs(30);
/// 連續這麼多個 [`TICK`] 沒有完成一次 tick，就算排程器沒有回應。
const STALL_TICKS: u32 = 3;

const KINDS: [TaskKind; 2] = [TaskKind::Backup, TaskKind::Maintain];

/// 一個 job 某種作業（備份或維護）的排程狀態，顯示在 job 頁與按鈕上。
#[derive(Debug, Clone, PartialEq)]
pub enum SlotView {
    Next(DateTime),
    /// 時間已到，但被 [`OpsState::check_start`] 擋下；`reason` 是它的字句。
    Waiting {
        reason: String,
    },
    NotInitialized,
    /// `kurabak.toml` 讀取失敗的第一行。
    Unreadable(String),
}

/// [`plan_tick`] 需要的一個 job 的資料，由背景讀取。
pub struct JobInput {
    pub name: String,
    /// `kurabak.toml`；讀取失敗時是錯誤全文。
    pub schedule: Result<Job, String>,
    /// repository 密碼檔已存在。
    pub initialized: bool,
    pub history: Vec<TaskRecord>,
    pub running: Vec<RunningTask>,
    /// `kurabak.toml` 的修改時間（本機時間）；讀不到時 None。這之前（含）的排程時刻不執行，
    /// 週期仍從上次開始的時間算起（spec §4.4）。
    pub edited: Option<DateTime>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Start {
        job: String,
        kind: TaskKind,
        slot: DateTime,
    },
    Show {
        job: String,
        kind: TaskKind,
        view: SlotView,
    },
    /// 等待中的排程時刻之後已有同種作業開始（手動或排程），取代了那一次。
    ClearPending { job: String, kind: TaskKind },
}

/// 一次 tick 要做的事。`pending` 是先前被擋下而等待中的排程時刻；`since` 是程式啟動時間，
/// 沒有任何紀錄的作業以它為基準。不在 `jobs` 裡的 job 不產生任何 `Action`。
pub fn plan_tick(
    jobs: &[JobInput],
    pending: &HashMap<(String, TaskKind), DateTime>,
    since: DateTime,
    now: DateTime,
) -> Vec<Action> {
    let mut out = Vec::new();
    for j in jobs {
        let show = |kind, view| Action::Show {
            job: j.name.clone(),
            kind,
            view,
        };
        let job = match &j.schedule {
            Ok(job) => job,
            Err(e) => {
                let first = e.lines().next().unwrap_or_default().to_string();
                out.extend(KINDS.map(|k| show(k, SlotView::Unreadable(first.clone()))));
                continue;
            }
        };
        if !j.initialized {
            out.extend(KINDS.map(|k| show(k, SlotView::NotInitialized)));
            continue;
        }
        for kind in KINDS {
            let schedule = if kind == TaskKind::Backup {
                &job.backup
            } else {
                &job.maintain
            };
            let base = base_time(&j.history, &j.running, kind, since);
            let not_before = j.edited.map(|edited| edited.min(now));
            let mut waiting = pending.get(&(j.name.clone(), kind)).copied();
            if waiting.is_some_and(|p| not_before.is_some_and(|nb| p <= nb) || base >= p) {
                out.push(Action::ClearPending {
                    job: j.name.clone(),
                    kind,
                });
                waiting = None;
            }
            out.push(match decide(schedule, base, now, waiting, not_before) {
                Decision::Due { slot } => Action::Start {
                    job: j.name.clone(),
                    kind,
                    slot,
                },
                Decision::Idle { next } => show(kind, SlotView::Next(next)),
            });
        }
    }
    out
}

/// job 頁「下次備份」「下次維護」與總覽「下次備份」欄的文字與語氣（`None` 為一般文字色）。
/// `view` 是 [`Scheduler::slot`]；沒有時看 `health`：排程器異常時寫出 `kind` 已停止與原因，否則還在第一次讀取。
pub fn slot_text(
    kind: TaskKind,
    view: Option<&SlotView>,
    health: Result<(), String>,
    now: DateTime,
) -> (Option<Tone>, String) {
    match (view, health) {
        (Some(SlotView::Next(t)), _) => (None, recent_when(*t, now)),
        (Some(SlotView::Waiting { reason }), _) => {
            (Some(Tone::Warn), format!("排程等待中：{reason}"))
        }
        (Some(SlotView::NotInitialized), _) => (Some(Tone::Muted), "尚未 init，不排程".to_string()),
        (Some(SlotView::Unreadable(e)), _) => {
            (Some(Tone::Bad), format!("kurabak.toml 無法讀取：{e}"))
        }
        (None, Err(e)) => (Some(Tone::Bad), format!("自動{}已停止：{e}", kind.label())),
        (None, Ok(())) => (Some(Tone::Muted), "讀取中…".to_string()),
    }
}

fn op_kind(kind: TaskKind) -> OpKind {
    if kind == TaskKind::Backup {
        OpKind::Backup
    } else {
        OpKind::Maintain
    }
}

fn now() -> DateTime {
    jiff::ZonedDateTime::now().datetime()
}

/// `kurabak.toml` 的修改時間（本機時間）；任一步讀不到時 None。
fn helper_mtime(paths: &kurabak_core::paths::JobPaths) -> Option<DateTime> {
    let modified = std::fs::metadata(paths.helper_file())
        .ok()?
        .modified()
        .ok()?;
    let ts = jiff::Timestamp::try_from(modified).ok()?;
    Some(
        ts.to_zoned_datetime(jiff::tz::TimeZone::system())
            .datetime(),
    )
}

/// 一次 tick 在背景讀到的資料。
struct Inputs {
    /// 目前所有 job 的名稱，包含讀檔失敗而不在 `jobs` 裡的。
    names: Vec<String>,
    jobs: Vec<JobInput>,
    /// 讀不到歷程或執行中任務的 job，每項一句；這些 job 這次不排程。
    errors: Vec<String>,
}

/// 讀 job 清單失敗時回 Err。`task::running` 會順便回收殘留的執行中標記。
fn read_inputs(layout: &Layout) -> Result<Inputs, String> {
    let names = layout
        .job_names()
        .map_err(|e| format!("讀取任務清單失敗：{e:#}"))?;
    let mut jobs = Vec::new();
    let mut errors = Vec::new();
    for name in &names {
        let paths = layout.job(name);
        let running = match task::running(&paths) {
            Ok(r) => r,
            Err(e) => {
                errors.push(format!("{name}：無法讀取執行狀態：{e:#}"));
                continue;
            }
        };
        // 放在 running() 之後：回收殘留標記時附加的 Crashed 紀錄要一併讀到。
        let history = match history::load(&paths) {
            Ok(h) => h.records,
            Err(e) => {
                errors.push(format!("{name}：歷程讀取失敗：{e:#}"));
                continue;
            }
        };
        jobs.push(JobInput {
            name: name.clone(),
            schedule: load_job(layout, name).map_err(|e| format!("{e:#}")),
            initialized: paths.password_file().is_file(),
            history,
            running,
            edited: helper_mtime(&paths),
        });
    }
    Ok(Inputs {
        names,
        jobs,
        errors,
    })
}

type Key = (String, TaskKind);

pub struct Scheduler {
    layout: Option<Layout>,
    ops: Entity<OpsState>,
    /// 程式啟動時間，見 [`plan_tick`] 的 `since`。
    since: DateTime,
    pending: HashMap<Key, DateTime>,
    /// 每種作業最近一次由排程啟動的時刻。任務 log 建立失敗時作業不留下紀錄、基準不會前進，
    /// 靠它避免同一個時刻每個 [`TICK`] 重新啟動一次。
    fired: HashMap<Key, DateTime>,
    views: HashMap<Key, SlotView>,
    /// 最近一次 tick 讀取失敗的原因。
    error: Option<String>,
    /// 上一次 tick 的背景讀取還沒回來。
    reading: bool,
    last_done: Instant,
    _loop: Task<()>,
}

impl Scheduler {
    /// 立即做第一次 tick，之後每 [`TICK`] 一次。`layout` 為 None 時不排程，[`Self::health`] 回報原因。
    pub fn new(layout: Option<Layout>, ops: Entity<OpsState>, cx: &mut Context<Self>) -> Self {
        let r#loop = cx.spawn(async move |this, cx| {
            loop {
                if this.update(cx, |this, cx| this.tick(cx)).is_err() {
                    break;
                }
                cx.background_executor().timer(TICK).await;
            }
        });
        Self {
            layout,
            ops,
            since: now(),
            pending: HashMap::new(),
            fired: HashMap::new(),
            views: HashMap::new(),
            error: None,
            reading: false,
            last_done: Instant::now(),
            _loop: r#loop,
        }
    }

    pub fn slot(&self, job: &str, kind: TaskKind) -> Option<&SlotView> {
        self.views.get(&(job.to_string(), kind))
    }

    pub fn health(&self) -> Result<(), String> {
        if self.layout.is_none() {
            return Err("找不到資料目錄".into());
        }
        if let Some(e) = &self.error {
            return Err(e.clone());
        }
        if self.last_done.elapsed() > TICK * STALL_TICKS {
            return Err("排程器沒有回應".into());
        }
        Ok(())
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        let Some(layout) = self.layout.clone() else {
            return;
        };
        if self.reading {
            return;
        }
        self.reading = true;
        cx.spawn(async move |this, cx| {
            let read = cx
                .background_spawn(async move { read_inputs(&layout) })
                .await;
            this.update(cx, |this, cx| {
                this.reading = false;
                this.apply(read, cx);
            })
            .ok();
        })
        .detach();
    }

    fn set_error(&mut self, error: Option<String>) {
        if error == self.error {
            return;
        }
        match &error {
            Some(e) => applog::line(&format!("排程器：{e}")),
            None => applog::line("排程器：讀取恢復正常"),
        }
        self.error = error;
    }

    fn apply(&mut self, read: Result<Inputs, String>, cx: &mut Context<Self>) {
        self.last_done = Instant::now();
        let inputs = match read {
            Ok(i) => i,
            Err(e) => {
                self.set_error(Some(e));
                return cx.notify();
            }
        };
        self.set_error((!inputs.errors.is_empty()).then(|| inputs.errors.join("；")));
        let listed = |k: &Key| inputs.names.contains(&k.0);
        self.pending.retain(|k, _| listed(k));
        self.fired.retain(|k, _| listed(k));
        let readable = |k: &Key| inputs.jobs.iter().any(|j| j.name == k.0);
        self.views.retain(|k, _| readable(k));

        let now = now();
        for action in plan_tick(&inputs.jobs, &self.pending, self.since, now) {
            match action {
                Action::Show { job, kind, view } => {
                    self.views.insert((job, kind), view);
                }
                Action::ClearPending { job, kind } => {
                    self.pending.remove(&(job, kind));
                }
                Action::Start { job, kind, slot } => {
                    if let Some(input) = inputs.jobs.iter().find(|j| j.name == job) {
                        self.start(input, kind, slot, now, cx);
                    }
                }
            }
        }
        cx.notify();
    }

    /// 被 [`OpsState::check_start`]（作業中或更新中）擋下時記為等待中，之後每次 tick 重試。
    fn start(
        &mut self,
        input: &JobInput,
        kind: TaskKind,
        slot: DateTime,
        now: DateTime,
        cx: &mut Context<Self>,
    ) {
        // plan_tick 只對 kurabak.toml 讀取成功的 job 產生 Start
        let Ok(j) = &input.schedule else {
            return;
        };
        let schedule = if kind == TaskKind::Backup {
            &j.backup
        } else {
            &j.maintain
        };
        let job = input.name.clone();
        let key = (job.clone(), kind);
        if self.fired.get(&key) == Some(&slot) {
            return;
        }
        let op = op_kind(kind);
        let at = slot.strftime("%Y-%m-%d %H:%M");
        if let Err(reason) = self.ops.read(cx).check_start(&job) {
            if self.pending.insert(key.clone(), slot) != Some(slot) {
                applog::line(&format!(
                    "排程：{job} {at} 的{}等待中：{reason}",
                    op.label()
                ));
            }
            self.views.insert(
                key,
                SlotView::Waiting {
                    reason: reason.to_string(),
                },
            );
            return;
        }
        self.pending.remove(&key);
        self.fired.insert(key.clone(), slot);
        // 作業以現在為新基準；不必等下一次 tick 才把等待中或已過的時刻換掉
        self.views
            .insert(key, SlotView::Next(first_slot(schedule, now, now, None)));
        applog::line(&format!("排程：{job} 開始 {at} 的{}", op.label()));
        let res = self
            .ops
            .update(cx, |ops, cx| ops.start(job.clone(), op, false, cx));
        if let Err(e) = res {
            applog::line(&format!("排程：{job} {at} 的{}無法啟動：{e}", op.label()));
        }
    }
}

/// 排程器的健康狀態；沒有排程器（非 Primary 實體）時是原因。
pub fn health(cx: &App) -> Result<(), String> {
    match cx.try_global::<AppState>().map(|s| &s.scheduler) {
        Some(Ok(s)) => s.read(cx).health(),
        Some(Err(e)) => Err(e.clone()),
        None => Err("排程器未建立".into()),
    }
}

/// `job` 的 `kind` 目前的排程狀態。
pub fn slot(cx: &App, job: &str, kind: TaskKind) -> Option<SlotView> {
    match cx.try_global::<AppState>().map(|s| &s.scheduler) {
        Some(Ok(s)) => s.read(cx).slot(job, kind).cloned(),
        _ => None,
    }
}

/// 立刻做一次 tick，不等下一個 [`TICK`]。上一次的讀取還沒回來時不做事。
pub fn refresh(cx: &mut App) {
    let Some(Ok(s)) = cx.try_global::<AppState>().map(|s| s.scheduler.clone()) else {
        return;
    };
    s.update(cx, |s, cx| s.tick(cx));
}

/// 「立即備份」「立即維護」按鈕的文字：該作業的排程等待中時為 `排程等待中`。總覽的按鈕仍可按（按下即手動執行）；job 頁在 `can_start` 擋下時停用按鈕。
pub fn run_now_label(cx: &App, job: &str, kind: TaskKind, idle: &'static str) -> &'static str {
    match slot(cx, job, kind) {
        Some(SlotView::Waiting { .. }) => "排程等待中",
        Some(SlotView::Next(_) | SlotView::NotInitialized | SlotView::Unreadable(_)) | None => idle,
    }
}

/// 畫面要在排程狀態改變時重繪。
pub fn observe<V: 'static>(cx: &mut Context<V>) -> Option<Subscription> {
    let s = cx
        .try_global::<AppState>()?
        .scheduler
        .as_ref()
        .ok()?
        .clone();
    Some(cx.observe(&s, |_, _, cx| cx.notify()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::datetime;
    use kurabak_core::history::TaskResult;

    fn job(name: &str, backup: &str) -> Job {
        let text = format!("backup = '{backup}'\nmaintain = 'weekly sun 04:00'\n");
        Job::parse(&text, name).unwrap()
    }

    fn rec(kind: TaskKind, started: &str) -> TaskRecord {
        TaskRecord {
            id: format!("{}-{started}", kind.as_str()),
            kind,
            started: started.into(),
            finished: started.into(),
            result: TaskResult::Ok,
            reason: None,
            error: None,
            log: "logs/x.log".into(),
            manual: false,
            added: None,
            snapshot: None,
            summary: None,
            retries: None,
        }
    }

    fn input(name: &str, schedule: Result<Job, String>, history: Vec<TaskRecord>) -> JobInput {
        JobInput {
            name: name.into(),
            schedule,
            initialized: true,
            history,
            running: vec![],
            edited: None,
        }
    }

    /// 前一天 02:00 開始的成功備份，與 09:00 的每日排程搭配。
    fn edit_case() -> (DateTime, DateTime, Vec<TaskRecord>) {
        let since = datetime(2026, 11, 9, 0, 0, 0, 0);
        let now = datetime(2026, 11, 17, 10, 30, 0, 0);
        (
            since,
            now,
            vec![rec(TaskKind::Backup, "2026-11-16 02:00:00")],
        )
    }

    fn for_job<'a>(actions: &'a [Action], name: &str) -> Vec<&'a Action> {
        actions
            .iter()
            .filter(|a| match a {
                Action::Start { job, .. }
                | Action::Show { job, .. }
                | Action::ClearPending { job, .. } => job == name,
            })
            .collect()
    }

    fn show(job: &str, kind: TaskKind, view: SlotView) -> Action {
        Action::Show {
            job: job.into(),
            kind,
            view,
        }
    }

    /// 失敗代表排程時間到了沒有啟動，或未 init、kurabak.toml 壞掉的 job 被排程。
    #[::core::prelude::v1::test]
    fn plan_tick_starts_due_and_skips_unready() {
        let since = datetime(2026, 11, 9, 0, 0, 0, 0);
        let now = datetime(2026, 11, 9, 3, 0, 20, 0);
        let a = input(
            "a",
            Ok(job("a", "daily 03:00")),
            vec![rec(TaskKind::Backup, "2026-11-08 03:00:00")],
        );
        let mut b = input("b", Ok(job("b", "daily 03:00")), vec![]);
        b.initialized = false;
        let c = input(
            "c",
            Err("kurabak.toml 有問題: 看不懂排程\n詳細".into()),
            vec![],
        );
        let actions = plan_tick(&[a, b, c], &HashMap::new(), since, now);

        assert_eq!(
            for_job(&actions, "a"),
            [
                &Action::Start {
                    job: "a".into(),
                    kind: TaskKind::Backup,
                    slot: datetime(2026, 11, 9, 3, 0, 0, 0),
                },
                &show(
                    "a",
                    TaskKind::Maintain,
                    SlotView::Next(datetime(2026, 11, 15, 4, 0, 0, 0))
                ),
            ]
        );
        assert_eq!(
            for_job(&actions, "b"),
            [
                &show("b", TaskKind::Backup, SlotView::NotInitialized),
                &show("b", TaskKind::Maintain, SlotView::NotInitialized),
            ]
        );
        let bad = SlotView::Unreadable("kurabak.toml 有問題: 看不懂排程".into());
        assert_eq!(
            for_job(&actions, "c"),
            [
                &show("c", TaskKind::Backup, bad.clone()),
                &show("c", TaskKind::Maintain, bad)
            ]
        );
    }

    /// 失敗代表改了排程一存檔就立刻補跑剛過去的時刻（spec §4.4）。
    #[::core::prelude::v1::test]
    fn edit_does_not_trigger_slot_before_save() {
        let (since, now, hist) = edit_case();
        let untouched = input("a", Ok(job("a", "daily 09:00")), hist.clone());
        let actions = plan_tick(&[untouched], &HashMap::new(), since, now);
        assert!(actions.iter().any(|x| matches!(
            x,
            Action::Start {
                kind: TaskKind::Backup,
                ..
            }
        )));

        let mut a = input("a", Ok(job("a", "daily 09:00")), hist);
        a.edited = Some(datetime(2026, 11, 17, 10, 0, 0, 0));
        let actions = plan_tick(&[a], &HashMap::new(), since, now);
        assert!(
            !actions.iter().any(|x| matches!(x, Action::Start { .. })),
            "{actions:?}"
        );
        let next = SlotView::Next(datetime(2026, 11, 18, 9, 0, 0, 0));
        assert!(
            actions.contains(&show("a", TaskKind::Backup, next)),
            "{actions:?}"
        );
    }

    /// 失敗代表任何存檔（即使只改 max-unused）都讓 every N days 從存檔時重新起算週期。
    #[::core::prelude::v1::test]
    fn edit_keeps_every_n_days_cycle() {
        let (since, now, _) = edit_case();
        let hist = vec![rec(TaskKind::Backup, "2026-11-11 02:00:00")];
        let mut a = input("a", Ok(job("a", "every 7 days 02:00")), hist);
        a.edited = Some(datetime(2026, 11, 17, 10, 0, 0, 0));
        let actions = plan_tick(&[a], &HashMap::new(), since, now);
        let next = SlotView::Next(datetime(2026, 11, 18, 2, 0, 0, 0));
        assert!(
            actions.contains(&show("a", TaskKind::Backup, next)),
            "{actions:?}"
        );
    }

    /// 失敗代表修改時間在未來的檔案讓排程無限期延後。
    #[::core::prelude::v1::test]
    fn future_mtime_is_capped_at_now() {
        let (since, now, hist) = edit_case();
        let mut a = input("a", Ok(job("a", "daily 09:00")), hist);
        a.edited = Some(datetime(2027, 1, 1, 0, 0, 0, 0));
        let actions = plan_tick(&[a], &HashMap::new(), since, now);
        let next = SlotView::Next(datetime(2026, 11, 18, 9, 0, 0, 0));
        assert!(
            actions.contains(&show("a", TaskKind::Backup, next)),
            "{actions:?}"
        );
    }

    /// 失敗代表改檔前被擋下而等待中的時刻，改檔後仍會起跑。
    #[::core::prelude::v1::test]
    fn edit_clears_pending_slot_before_it() {
        let (since, now, hist) = edit_case();
        let key = ("a".to_string(), TaskKind::Backup);
        let pending = HashMap::from([(key, datetime(2026, 11, 17, 9, 0, 0, 0))]);
        let mut a = input("a", Ok(job("a", "daily 09:00")), hist);
        a.edited = Some(datetime(2026, 11, 17, 10, 0, 0, 0));
        let actions = plan_tick(&[a], &pending, since, now);
        assert!(
            !actions.iter().any(|x| matches!(x, Action::Start { .. })),
            "{actions:?}"
        );
        let clear = Action::ClearPending {
            job: "a".into(),
            kind: TaskKind::Backup,
        };
        assert!(actions.contains(&clear), "{actions:?}");
    }

    /// 失敗代表程式開著時改了排程或刪了 job，排程器仍照舊執行或 panic。
    #[::core::prelude::v1::test]
    fn plan_tick_follows_edits_and_removed_jobs() {
        let since = datetime(2026, 11, 9, 0, 0, 0, 0);
        let now = datetime(2026, 11, 9, 3, 30, 0, 0);
        let hist = vec![rec(TaskKind::Backup, "2026-11-08 05:00:00")];
        let before = plan_tick(
            &[input("a", Ok(job("a", "daily 03:00")), hist.clone())],
            &HashMap::new(),
            since,
            now,
        );
        assert!(before.iter().any(|x| matches!(x, Action::Start { .. })));

        let a = input("a", Ok(job("a", "daily 05:00")), hist);
        let pending = HashMap::from([(
            ("gone".to_string(), TaskKind::Backup),
            datetime(2026, 11, 9, 3, 0, 0, 0),
        )]);
        let actions = plan_tick(&[a], &pending, since, now);
        assert!(!actions.iter().any(|x| matches!(x, Action::Start { .. })));
        assert!(actions.contains(&show(
            "a",
            TaskKind::Backup,
            SlotView::Next(datetime(2026, 11, 9, 5, 0, 0, 0))
        )));
        assert!(for_job(&actions, "gone").is_empty());
    }

    /// 失敗代表 job 頁的下次執行時間、等待原因、不排程的原因或排程器異常沒有照實顯示。
    #[::core::prelude::v1::test]
    fn slot_text_wording() {
        let now = datetime(2026, 11, 9, 3, 30, 0, 0);
        let text = |v: Option<SlotView>, h: Result<(), String>| {
            slot_text(TaskKind::Backup, v.as_ref(), h, now)
        };
        assert_eq!(
            text(
                Some(SlotView::Next(datetime(2026, 11, 9, 5, 0, 0, 0))),
                Ok(())
            ),
            (None, "今天 05:00".into())
        );
        assert_eq!(
            text(
                Some(SlotView::Next(datetime(2026, 11, 15, 4, 0, 0, 0))),
                Ok(())
            ),
            (None, "11/15 04:00".into())
        );
        assert_eq!(
            text(
                Some(SlotView::Waiting {
                    reason: "此任務正在執行".into()
                }),
                Ok(())
            ),
            (Some(Tone::Warn), "排程等待中：此任務正在執行".into())
        );
        assert_eq!(
            text(Some(SlotView::NotInitialized), Ok(())),
            (Some(Tone::Muted), "尚未 init，不排程".into())
        );
        assert_eq!(
            text(Some(SlotView::Unreadable("壞了".into())), Ok(())),
            (Some(Tone::Bad), "kurabak.toml 無法讀取：壞了".into())
        );
        assert_eq!(
            text(None, Err("排程器沒有回應".into())),
            (Some(Tone::Bad), "自動備份已停止：排程器沒有回應".into())
        );
        assert_eq!(
            slot_text(TaskKind::Maintain, None, Err("排程器沒有回應".into()), now),
            (Some(Tone::Bad), "自動維護已停止：排程器沒有回應".into())
        );
    }

    /// 失敗代表被執行中的作業擋下的排程被丟掉或執行兩次。
    #[::core::prelude::v1::test]
    fn blocked_slot_waits_then_runs_once() {
        let since = datetime(2026, 11, 9, 0, 0, 0, 0);
        let slot = datetime(2026, 11, 9, 3, 0, 0, 0);
        let now = datetime(2026, 11, 9, 3, 30, 0, 0);
        let pending = HashMap::from([(("a".to_string(), TaskKind::Backup), slot)]);
        let mut a = input(
            "a",
            Ok(job("a", "daily 03:00")),
            vec![rec(TaskKind::Backup, "2026-11-08 03:00:00")],
        );
        a.running = vec![RunningTask {
            id: "backup-1".into(),
            kind: TaskKind::Backup,
            started: "2026-11-09 02:50:00".into(),
            log: "logs/x.log".into(),
            manual: true,
        }];
        let actions = plan_tick(&[a], &pending, since, now);
        assert!(actions.contains(&Action::Start {
            job: "a".into(),
            kind: TaskKind::Backup,
            slot
        }));

        let later = datetime(2026, 11, 9, 4, 0, 0, 0);
        let hist = vec![
            rec(TaskKind::Backup, "2026-11-08 03:00:00"),
            rec(TaskKind::Backup, "2026-11-09 02:50:00"),
            rec(TaskKind::Backup, "2026-11-09 03:40:00"),
        ];
        let a = input("a", Ok(job("a", "daily 03:00")), hist);
        let actions = plan_tick(&[a], &pending, since, later);
        assert!(!actions.iter().any(|x| matches!(x, Action::Start { .. })));
        assert!(actions.contains(&Action::ClearPending {
            job: "a".into(),
            kind: TaskKind::Backup
        }));
        assert!(actions.contains(&show(
            "a",
            TaskKind::Backup,
            SlotView::Next(datetime(2026, 11, 10, 3, 0, 0, 0))
        )));
    }
}
