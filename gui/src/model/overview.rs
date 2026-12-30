//! 首頁總覽：每個 job 一列，含最近 30 天的備份格子、上次成功備份、維護狀態與異常判斷。
//! 規則見設計文件 §4.2.1、§4.3、§5.1–§5.4。所有時間都是本地時間的 civil `DateTime`。

use jiff::Span;
use jiff::civil::{Date, DateTime};
use kurabak_core::history::{self, TaskKind, TaskRecord, TaskResult};
use kurabak_core::job::{self, Every, OVERDUE_GRACE_HOURS, Schedule};
use kurabak_core::paths::Layout;
use kurabak_core::rustic::Status;
use kurabak_core::task::{self, RunningTask};
use kurabak_core::verbs::load_job;
use kurabak_core::verbs::portable::{ExportSource, last_exported};

use super::attention::notes;
use super::card::{maintain_outcome, relative};

const TIME_FORMAT: &str = "%Y-%m-%d %H:%M:%S";

/// 格子天數，最後一格是今天。
pub const DAYS: usize = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DayCell {
    Success,
    Failed,
    Missed,
    NotScheduled,
    NoRecord,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DayInfo {
    pub date: Date,
    pub cell: DayCell,
    /// 當天開始的 backup 紀錄（含使用者中止的），依開始時間排序，供提示框列出。
    pub tasks: Vec<TaskRecord>,
}

pub(crate) fn parse(s: &str) -> Option<DateTime> {
    DateTime::strptime(TIME_FORMAT, s).ok()
}

fn is_backup(r: &TaskRecord) -> bool {
    r.kind == TaskKind::Backup
}

fn is_failure(r: &TaskRecord) -> bool {
    matches!(r.result, TaskResult::Failed | TaskResult::Crashed)
}

/// 最近 [`DAYS`] 天的格子，舊到新。`backups` 裡非 backup 的紀錄會被略過。
/// `running`：執行中的 backup 的開始時間。它們還沒有歷程紀錄（`TaskRun::finish` 才寫入），
/// 算作已執行以免被判為未執行，但不決定任何格子的顏色。
pub fn day_cells(
    backups: &[TaskRecord],
    running: &[DateTime],
    schedule: Option<&Schedule>,
    scheduled: bool,
    history_start: Option<DateTime>,
    now: DateTime,
) -> Vec<DayInfo> {
    let mut recs: Vec<(DateTime, &TaskRecord)> = backups
        .iter()
        .filter(|r| is_backup(r))
        .filter_map(|r| parse(&r.started).map(|t| (t, r)))
        .collect();
    recs.sort_by_key(|(t, _)| *t);
    let mut ran: Vec<DateTime> = recs
        .iter()
        .filter(|(_, r)| r.result != TaskResult::Cancelled)
        .map(|(t, _)| *t)
        .chain(running.iter().copied())
        .collect();
    ran.sort();
    let missed = match (schedule, scheduled, history_start) {
        (Some(s), true, Some(start)) => missed_dates(&ran, s, start, now),
        _ => Vec::new(),
    };

    let first = now.date().saturating_sub(Span::new().days(DAYS as i64 - 1));
    (0..DAYS as i64)
        .map(|i| {
            let date = first.saturating_add(Span::new().days(i));
            let tasks: Vec<TaskRecord> = recs
                .iter()
                .filter(|(t, _)| t.date() == date)
                .map(|(_, r)| (*r).clone())
                .collect();
            let cell = if tasks.iter().any(|r| r.result == TaskResult::Ok) {
                DayCell::Success
            } else if tasks.iter().any(is_failure) {
                DayCell::Failed
            } else if missed.contains(&date) {
                DayCell::Missed
            } else if schedule.is_none() || history_start.is_none_or(|s| date < s.date()) {
                DayCell::NoRecord
            } else {
                DayCell::NotScheduled
            };
            DayInfo { date, cell, tasks }
        })
        .collect()
}

/// 從 `start` 起逐一推算排程時刻；過了寬限仍沒有紀錄的時刻，回傳其日期。
/// `ran`：非中止紀錄的開始時間，已排序。
fn missed_dates(ran: &[DateTime], s: &Schedule, start: DateTime, now: DateTime) -> Vec<Date> {
    let grace = Span::new().hours(OVERDUE_GRACE_HOURS);
    let mut anchor = start;
    let mut out = Vec::new();
    loop {
        let due = s.next_after(anchor);
        let Ok(deadline) = due.checked_add(grace) else {
            break;
        };
        // 與 job::is_overdue 一致：now 超過 deadline 才算沒跑。
        if now <= deadline {
            break;
        }
        match ran.iter().rev().find(|t| **t > anchor && **t <= deadline) {
            Some(t) => anchor = *t,
            None => {
                out.push(due.date());
                anchor = due;
            }
        }
    }
    out
}

/// 點格子要選的任務：有失敗選最晚的失敗，否則最晚的一筆。
pub fn pick_task(day: &DayInfo) -> Option<&TaskRecord> {
    day.tasks
        .iter()
        .filter(|r| is_failure(r))
        .max_by(|a, b| a.started.cmp(&b.started))
        .or_else(|| day.tasks.iter().max_by(|a, b| a.started.cmp(&b.started)))
}

/// 歷程裡最晚一次成功的 backup 的開始時間；歷程沒有成功紀錄時，
/// 用 `status.toml` 的 `last.backup`（exit code 0）的結束時間。
pub fn last_success(history: &[TaskRecord], status: Option<&Status>) -> Option<DateTime> {
    history
        .iter()
        .filter(|r| is_backup(r) && r.result == TaskResult::Ok)
        .filter_map(|r| parse(&r.started))
        .max()
        .or_else(|| {
            let r = status?.last.get("backup").filter(|r| r.exit_code == 0)?;
            parse(&r.finished)
        })
}

/// 最近一次備份失敗。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupFailure {
    pub reason: String,
    /// 上次成功後的失敗次數，不含使用者中止的。
    pub count: usize,
    /// 歷程 id；來自 `status.toml` 時為 `None`。
    pub task: Option<String>,
}

/// 最晚一筆非中止的 backup 失敗時的原因與次數；歷程沒有時看 `status.toml`。
fn backup_failure(history: &[TaskRecord], status: Option<&Status>) -> Option<BackupFailure> {
    let mut recs: Vec<(DateTime, &TaskRecord)> = history
        .iter()
        .filter(|r| is_backup(r) && r.result != TaskResult::Cancelled)
        .filter_map(|r| parse(&r.started).map(|t| (t, r)))
        .collect();
    recs.sort_by_key(|(t, _)| *t);
    match recs.last() {
        Some((_, latest)) => is_failure(latest).then(|| BackupFailure {
            reason: record_reason(latest),
            count: recs.iter().rev().take_while(|(_, r)| is_failure(r)).count(),
            task: Some(latest.id.clone()),
        }),
        None => status
            .and_then(|s| s.last.get("backup"))
            .filter(|r| r.exit_code != 0)
            .map(|_| BackupFailure {
                reason: "備份失敗".to_string(),
                count: 1,
                task: None,
            }),
    }
}

/// `last_success` 之後有失敗紀錄或未執行的格子；從未成功過時，有任何一項即成立。
fn stale(history: &[TaskRecord], days: &[DayInfo], last_success: Option<DateTime>) -> bool {
    let failed_after = history
        .iter()
        .filter(|r| is_backup(r) && is_failure(r))
        .filter_map(|r| parse(&r.started))
        .any(|t| last_success.is_none_or(|ls| t > ls));
    failed_after || missed_count(days, last_success) > 0
}

/// `last_success` 那天之後「未執行」的格子數；從未成功過時全部計入。
pub fn missed_count(days: &[DayInfo], last_success: Option<DateTime>) -> usize {
    days.iter()
        .filter(|d| d.cell == DayCell::Missed && last_success.is_none_or(|ls| d.date > ls.date()))
        .count()
}

#[derive(Debug, Clone, PartialEq)]
pub enum MaintState {
    Ok(DateTime),
    /// `task`：歷程 id；來自 `status.toml` 時為 `None`。
    Failed {
        at: DateTime,
        reason: String,
        task: Option<String>,
    },
    Overdue {
        last: DateTime,
        days: i64,
        task: Option<String>,
    },
    Never,
}

fn record_reason(r: &TaskRecord) -> String {
    r.reason
        .clone()
        .or_else(|| r.error.clone())
        .unwrap_or_else(|| {
            match r.result {
                TaskResult::Crashed => "異常中斷",
                TaskResult::Ok | TaskResult::Failed | TaskResult::Cancelled => "失敗",
            }
            .to_string()
        })
}

/// 維護欄。看歷程中最晚一筆非中止的維護；歷程沒有時看 `status.toml` 的 forget／prune／check
/// （合併規則同 [`maintain_outcome`]，此處不讀 log，失敗原因只取 error 欄位或 exit code）。
pub fn maint_state(
    history: &[TaskRecord],
    status: Option<&Status>,
    schedule: Option<&Schedule>,
    scheduled: bool,
    now: DateTime,
) -> MaintState {
    let latest = history
        .iter()
        .filter(|r| r.kind == TaskKind::Maintain && r.result != TaskResult::Cancelled)
        .filter_map(|r| parse(&r.started).map(|t| (t, r)))
        .max_by_key(|(t, _)| *t);
    let (at, failure, task) = match latest {
        Some((t, r)) => (
            t,
            is_failure(r).then(|| record_reason(r)),
            Some(r.id.clone()),
        ),
        None => match status.and_then(|s| maintain_outcome(None, s).ok().flatten()) {
            Some(o) => (
                o.finished,
                (!o.ok).then(|| o.reason.unwrap_or_default()),
                None,
            ),
            None => return MaintState::Never,
        },
    };
    if let Some(reason) = failure {
        return MaintState::Failed { at, reason, task };
    }
    if scheduled
        && let Some(s) = schedule
        && job::is_overdue(s, at, now)
    {
        let days = at
            .date()
            .until(now.date())
            .map_or(0, |sp| i64::from(sp.get_days()));
        return MaintState::Overdue {
            last: at,
            days,
            task,
        };
    }
    MaintState::Ok(at)
}

#[derive(Debug, Clone, PartialEq)]
pub struct JobRow {
    pub name: String,
    /// 讀檔或解析失敗的訊息，每項一句。
    pub errors: Vec<String>,
    pub days: Vec<DayInfo>,
    pub last_success: Option<DateTime>,
    /// `last_success` 之後有失敗或未執行。
    pub stale: bool,
    pub maint: MaintState,
    pub running: Vec<RunningTask>,
    pub backup_failure: Option<BackupFailure>,
    /// 歷程中無法解析而略過的行數。
    pub bad_lines: usize,
    /// kurabak.toml 的備份排程，格式同 [`Schedule::parse`] 的輸入。
    pub backup_schedule: Option<String>,
    /// kurabak.toml 的維護排程，格式同上。
    pub maint_schedule: Option<String>,
    /// repository 密碼檔已存在；GUI 只替已初始化的 job 排程。
    pub initialized: bool,
    /// 密碼檔存在，但 repository 沒建立成功（[`init_failed`]）。
    pub init_failed: bool,
    /// 最近一次離線保存 repo 密碼的時間與來源；沒有紀錄或狀態檔讀不到時為 `None`。
    pub exported: Option<(String, ExportSource)>,
}

/// status.toml 最後一次 init 失敗，且之後沒有成功的沿用、匯入或備份：init 會先產生密碼檔再執行
/// `rustic init`，失敗時密碼檔留著，光看密碼檔分不出 repository 有沒有建立。
/// 沒有 init 紀錄（沿用或匯入的 job）不算。
pub fn init_failed(status: &Status) -> bool {
    let Some(init) = status.last.get("init").filter(|r| r.exit_code != 0) else {
        return false;
    };
    // finished 是同一格式的本地時間字串，字串比較即時間先後
    !["adopt", "import", "backup"].iter().any(|k| {
        status
            .last
            .get(*k)
            .is_some_and(|r| r.exit_code == 0 && r.finished > init.finished)
    })
}

/// 總覽列名稱旁的提醒（與紅色 ⚠ 錯誤分開）。
pub fn row_reminder(row: &JobRow) -> Option<String> {
    if !row.initialized || row.init_failed {
        Some("尚未建立 repository".to_string())
    } else if row.exported.is_none() {
        Some("repo 密碼尚未離線保存".to_string())
    } else {
        None
    }
}

impl JobRow {
    /// 設計 §5.1 的「異常」。尚未初始化（`initialized == false`）不算。
    pub fn abnormal(&self) -> bool {
        notes(self).iter().any(|n| n.kind.bad())
    }
}

/// 總覽頂端的摘要；全部正常時為 `None`，不顯示。排程器異常優先於 job 的異常（設計 §3.5）。
pub fn summary_text(scheduler: Result<(), String>, rows: &[JobRow]) -> Option<String> {
    if let Err(e) = scheduler {
        return Some(format!("排程器異常：{e}"));
    }
    match rows.iter().filter(|r| r.abnormal()).count() {
        0 => None,
        bad => Some(format!("{bad} 個任務異常")),
    }
}

/// 畫面文字的語氣，由畫面對應成顏色。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Ok,
    Bad,
    Warn,
    Muted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub tone: Tone,
    pub text: String,
}

const WEEKDAYS_ZH: [&str; 7] = ["日", "一", "二", "三", "四", "五", "六"];

/// kurabak.toml 的排程字串（[`Schedule::parse`] 的格式）轉成畫面用字，例如 `每週日 04:00`、
/// `每週一、四 02:00`、`每 3 天 02:00`、`每月 1 日 02:00`。無法解析時原樣回傳。
pub fn schedule_text(raw: &str) -> String {
    let Ok(s) = Schedule::parse(raw) else {
        return raw.to_string();
    };
    let every = match &s.every {
        Every::Days(1) => "每天".to_string(),
        Every::Days(n) => format!("每 {n} 天"),
        Every::Weekdays(days) => {
            let names: Vec<&str> = days.iter().map(|&d| WEEKDAYS_ZH[d as usize % 7]).collect();
            format!("每週{}", names.join("、"))
        }
        Every::MonthDay(d) => format!("每月 {d} 日"),
    };
    format!("{every} {}", s.at)
}

/// `11/7`
pub fn month_day(d: Date) -> String {
    format!("{}/{}", d.month(), d.day())
}

/// [`RECENT_DAYS`] 天內寫相對時間（「11 小時前」），更早的只寫日期 `M/D`。
pub fn when_text(t: DateTime, now: DateTime) -> String {
    if now.duration_since(t).as_secs() < RECENT_DAYS * 86400 {
        relative(t, now)
    } else {
        month_day(t.date())
    }
}

const RECENT_DAYS: i64 = 3;

/// 格子提示框的標題，例如 `gdrive　11/7`。
pub fn day_tip_title(job: &str, day: &DayInfo) -> String {
    format!("{job}　{}", month_day(day.date))
}

/// 格子提示框的內容：當天每筆任務一行；沒有任務時說明格子為何是這個樣子。
pub fn day_tip(day: &DayInfo) -> Vec<Line> {
    if day.tasks.is_empty() {
        let (tone, text) = match day.cell {
            DayCell::Missed => (Tone::Warn, "⚠ 未執行（已過排程時間）"),
            DayCell::NoRecord => (Tone::Muted, "無紀錄"),
            DayCell::NotScheduled | DayCell::Success | DayCell::Failed => (Tone::Muted, "無排程"),
        };
        return vec![Line {
            tone,
            text: text.to_string(),
        }];
    }
    day.tasks.iter().map(record_line).collect()
}

/// `✔ 03:00 備份 +5.0 MiB`、`✘ 03:00 備份 <原因>`
fn record_line(r: &TaskRecord) -> Line {
    let time =
        parse(&r.started).map_or_else(|| r.started.clone(), |t| t.strftime("%H:%M").to_string());
    let (tone, mark, result) = match r.result {
        TaskResult::Ok => {
            let added = r
                .added
                .as_deref()
                .map(|a| format!("+{a}"))
                .unwrap_or_default();
            let manual = if r.manual { "（手動）" } else { "" };
            (Tone::Ok, "✔", format!("{added}{manual}"))
        }
        TaskResult::Failed | TaskResult::Crashed => (Tone::Bad, "✘", record_reason(r)),
        TaskResult::Cancelled => (Tone::Muted, "✘", "已中止".to_string()),
    };
    let text = format!("{mark} {time} {} {result}", r.kind.label());
    Line {
        tone,
        text: text.trim_end().to_string(),
    }
}

/// 點下說明或維護欄要去的地方。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowLink {
    /// 任務頁並選取這筆歷程
    Task(String),
    /// 沒有可選的歷程：任務頁
    Job,
}

impl RowLink {
    /// `task`：歷程 id。
    pub fn to(task: &Option<String>) -> Self {
        task.clone().map_or(Self::Job, Self::Task)
    }
}

/// 維護欄的文字（設計 §5.4）。可點的結尾加 ` ›`。
pub fn maint_text(m: &MaintState, maint_schedule: Option<&str>) -> (Line, Option<RowLink>) {
    match m {
        MaintState::Ok(at) => (
            Line {
                tone: Tone::Ok,
                text: format!("✔ {}", month_day(at.date())),
            },
            None,
        ),
        MaintState::Failed { at, reason, task } => (
            Line {
                tone: Tone::Bad,
                text: format!("✘ {} {reason} ›", month_day(at.date())),
            },
            Some(RowLink::to(task)),
        ),
        MaintState::Overdue { days, task, .. } => {
            let sched = maint_schedule
                .map(|s| format!("（排程：{}）", schedule_text(s)))
                .unwrap_or_default();
            (
                Line {
                    tone: Tone::Warn,
                    text: format!("⚠ 已 {days} 天未執行{sched} ›"),
                },
                Some(RowLink::to(task)),
            )
        }
        MaintState::Never => (
            Line {
                tone: Tone::Muted,
                text: "尚未執行".to_string(),
            },
            None,
        ),
    }
}

/// 每個 job 一列。也會寫入尚未存在的歷程起點，並回收殘留的執行中標記。
pub fn load_rows(layout: &Layout, now: DateTime) -> anyhow::Result<Vec<JobRow>> {
    Ok(layout
        .job_names()?
        .iter()
        .map(|n| build_row(layout, n, now))
        .collect())
}

/// 同 [`load_rows`]，只讀 `name` 這個 job。
pub fn load_row(layout: &Layout, name: &str, now: DateTime) -> JobRow {
    build_row(layout, name, now)
}

fn build_row(layout: &Layout, name: &str, now: DateTime) -> JobRow {
    let paths = layout.job(name);
    let mut errors = Vec::new();

    let job = load_job(layout, name)
        .map_err(|e| errors.push(format!("設定檔讀取失敗：{e:#}")))
        .ok();
    let status = Status::try_load(&paths)
        .map_err(|e| errors.push(format!("狀態檔讀取失敗：{e:#}")))
        .ok()
        .flatten();
    if let Some(s) = &status {
        for (verb, rec) in &s.last {
            if parse(&rec.finished).is_none() {
                errors.push(format!(
                    "狀態檔中 {verb} 的時間格式無法解析：{}",
                    rec.finished
                ));
            }
        }
    }
    let start = match history::ensure_start(&paths) {
        Ok(s) => parse(&s).or_else(|| {
            errors.push(format!("歷程起點的時間格式無法解析：{s}"));
            None
        }),
        Err(e) => {
            errors.push(format!("歷程起點讀寫失敗：{e:#}"));
            None
        }
    };
    let running = task::running(&paths).unwrap_or_else(|e| {
        errors.push(format!("無法讀取執行狀態：{e:#}"));
        Vec::new()
    });
    // 放在 running() 之後：回收殘留標記時附加的 Crashed 紀錄要一併讀到。
    let hist = history::load(&paths).unwrap_or_else(|e| {
        errors.push(format!("歷程讀取失敗：{e:#}"));
        history::History::default()
    });

    let initialized = paths.password_file().is_file();
    let exported = status.as_ref().and_then(last_exported);
    let scheduled = initialized && job.is_some();

    let records = &hist.records;
    let running_backups: Vec<DateTime> = running
        .iter()
        .filter(|t| t.kind == TaskKind::Backup)
        .filter_map(|t| parse(&t.started))
        .collect();
    let days = day_cells(
        records,
        &running_backups,
        job.as_ref().map(|j| &j.backup),
        scheduled,
        start,
        now,
    );
    let last_success = last_success(records, status.as_ref());
    let mut maint = maint_state(
        records,
        status.as_ref(),
        job.as_ref().map(|j| &j.maintain),
        scheduled,
        now,
    );
    // status.toml 的失敗原因改用讀得到 log 的版本。
    if let MaintState::Failed {
        reason, task: None, ..
    } = &mut maint
        && let Some(Ok(Some(o))) = status.as_ref().map(|s| maintain_outcome(Some(&paths), s))
        && let Some(r) = o.reason
    {
        *reason = r;
    }

    JobRow {
        name: name.to_string(),
        stale: stale(records, &days, last_success),
        backup_failure: backup_failure(records, status.as_ref()),
        errors,
        days,
        last_success,
        maint,
        running,
        bad_lines: hist.bad_lines,
        backup_schedule: job.as_ref().map(|j| j.backup.to_string()),
        maint_schedule: job.as_ref().map(|j| j.maintain.to_string()),
        initialized,
        init_failed: initialized && status.as_ref().is_some_and(init_failed),
        exported,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::{Date, date, datetime};
    use kurabak_core::history::{TaskKind, TaskRecord, TaskResult};
    use kurabak_core::job::Schedule;
    use kurabak_core::rustic::{RunRecord, Status};

    fn now() -> DateTime {
        datetime(2026, 11, 9, 14, 0, 0, 0)
    }

    fn rec(kind: TaskKind, started: &str, result: TaskResult) -> TaskRecord {
        TaskRecord {
            id: format!("{}-{started}", kind.as_str()),
            kind,
            started: started.into(),
            finished: started.into(),
            result,
            reason: (result == TaskResult::Failed).then(|| "NAS 連線中斷".to_string()),
            error: None,
            log: "logs/x.log".into(),
            manual: false,
            added: None,
            snapshot: None,
            summary: None,
            retries: None,
        }
    }

    fn sched(s: &str) -> Schedule {
        Schedule::parse(s).unwrap()
    }

    fn cell(days: &[DayInfo], d: Date) -> DayCell {
        days.iter()
            .find(|i| i.date == d)
            .unwrap_or_else(|| panic!("{d} 不在格子內"))
            .cell
    }

    fn row(maint: MaintState) -> JobRow {
        JobRow {
            name: "j".into(),
            errors: vec![],
            days: vec![],
            last_success: None,
            stale: false,
            maint,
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

    /// 失敗代表當天中間失敗、後來成功的日子沒有畫成成功，或使用者中止被畫成失敗。
    #[::core::prelude::v1::test]
    fn day_success_wins_and_cancelled_is_ignored() {
        let recs = [
            rec(TaskKind::Backup, "2026-11-08 03:00:00", TaskResult::Failed),
            rec(TaskKind::Backup, "2026-11-08 09:40:00", TaskResult::Ok),
            rec(
                TaskKind::Backup,
                "2026-11-07 03:00:00",
                TaskResult::Cancelled,
            ),
        ];
        let s = sched("daily 03:00");
        let days = day_cells(
            &recs,
            &[],
            Some(&s),
            true,
            Some(datetime(2026, 11, 1, 0, 0, 0, 0)),
            now(),
        );
        assert_eq!(days.len(), DAYS);
        assert_eq!(days.last().unwrap().date, date(2026, 11, 9));
        assert_eq!(cell(&days, date(2026, 11, 8)), DayCell::Success);
        assert_eq!(
            days.iter()
                .find(|d| d.date == date(2026, 11, 8))
                .unwrap()
                .tasks
                .len(),
            2
        );
        assert_eq!(cell(&days, date(2026, 11, 7)), DayCell::Missed);
    }

    /// 失敗代表剛升級（歷程是空的）時出現假的「未執行」或「尚無成功紀錄」。
    #[::core::prelude::v1::test]
    fn fresh_upgrade_uses_status_and_no_false_missed() {
        let s = sched("daily 03:00");
        let days = day_cells(
            &[],
            &[],
            Some(&s),
            true,
            Some(datetime(2026, 11, 9, 10, 0, 0, 0)),
            now(),
        );
        assert!(
            days[..DAYS - 1].iter().all(|d| d.cell == DayCell::NoRecord),
            "{days:?}"
        );
        assert_eq!(days[DAYS - 1].cell, DayCell::NotScheduled);

        let mut status = Status::default();
        status.last.insert(
            "backup".into(),
            RunRecord {
                finished: "2026-11-09 03:00:00".into(),
                exit_code: 0,
                log: None,
                error: None,
                reason: None,
            },
        );
        assert_eq!(
            last_success(&[], Some(&status)),
            Some(datetime(2026, 11, 9, 3, 0, 0, 0))
        );
    }

    /// 失敗代表歷程起點之後完全沒跑時，格子不會出現「未執行」（反目標：報喜不報憂）。
    #[::core::prelude::v1::test]
    fn no_runs_after_start_shows_missed() {
        let s = sched("daily 03:00");
        let days = day_cells(
            &[],
            &[],
            Some(&s),
            true,
            Some(datetime(2026, 11, 1, 0, 0, 0, 0)),
            now(),
        );
        for d in &days {
            let want = if d.date >= date(2026, 11, 1) {
                DayCell::Missed
            } else {
                DayCell::NoRecord
            };
            assert_eq!(d.cell, want, "{}", d.date);
        }
    }

    /// 失敗代表 every N days 排程在手動補跑後仍照舊的日子判未執行。
    #[::core::prelude::v1::test]
    fn every_n_days_chains_from_last_run() {
        let recs = [
            rec(TaskKind::Backup, "2026-11-01 02:00:00", TaskResult::Ok),
            rec(TaskKind::Backup, "2026-11-02 10:00:00", TaskResult::Ok),
        ];
        let s = sched("every 3 days 02:00");
        let days = day_cells(
            &recs,
            &[],
            Some(&s),
            true,
            Some(datetime(2026, 10, 31, 0, 0, 0, 0)),
            now(),
        );
        assert_eq!(cell(&days, date(2026, 11, 4)), DayCell::NotScheduled);
        assert_eq!(cell(&days, date(2026, 11, 5)), DayCell::Missed);
    }

    /// 失敗代表週排程的非排程日被畫成未執行，或不排程（尚未 init）時產生未執行。
    #[::core::prelude::v1::test]
    fn weekly_and_not_scheduled() {
        let s = sched("weekly mon,thu 02:00");
        let start = Some(datetime(2026, 10, 20, 0, 0, 0, 0));
        let days = day_cells(&[], &[], Some(&s), true, start, now());
        for d in &days {
            let want = if d.date < date(2026, 10, 20) {
                DayCell::NoRecord
            } else if matches!(
                d.date.weekday(),
                jiff::civil::Weekday::Monday | jiff::civil::Weekday::Thursday
            ) {
                DayCell::Missed
            } else {
                DayCell::NotScheduled
            };
            assert_eq!(d.cell, want, "{}", d.date);
        }
        let days = day_cells(&[], &[], Some(&s), false, start, now());
        for d in &days {
            let want = if d.date < date(2026, 10, 20) {
                DayCell::NoRecord
            } else {
                DayCell::NotScheduled
            };
            assert_eq!(d.cell, want, "{}", d.date);
        }
    }

    /// 失敗代表執行中（尚未寫入歷程）的排程備份過了寬限被判為未執行並計入異常，
    /// 同一列同時顯示「備份中」與「異常」。
    #[::core::prelude::v1::test]
    fn running_backup_is_not_missed() {
        let s = sched("daily 03:00");
        let at = datetime(2026, 11, 9, 5, 1, 0, 0);
        let start = Some(datetime(2026, 11, 9, 0, 0, 0, 0));
        let running = [datetime(2026, 11, 9, 3, 0, 0, 0)];
        let days = day_cells(&[], &running, Some(&s), true, start, at);
        assert_eq!(days.last().unwrap().cell, DayCell::NotScheduled);
        let mut r = row(MaintState::Ok(at));
        r.stale = stale(&[], &days, None);
        r.days = days;
        assert!(!r.abnormal());
    }

    /// 失敗代表點格子選到的不是使用者想看的那一次。
    #[::core::prelude::v1::test]
    fn pick_prefers_latest_failure() {
        let day = DayInfo {
            date: date(2026, 11, 8),
            cell: DayCell::Success,
            tasks: vec![
                rec(TaskKind::Backup, "2026-11-08 03:00:00", TaskResult::Failed),
                rec(TaskKind::Backup, "2026-11-08 09:40:00", TaskResult::Ok),
                rec(TaskKind::Backup, "2026-11-08 12:00:00", TaskResult::Failed),
            ],
        };
        assert_eq!(pick_task(&day).unwrap().started, "2026-11-08 12:00:00");
        let day = DayInfo {
            tasks: vec![
                rec(TaskKind::Backup, "2026-11-08 03:00:00", TaskResult::Ok),
                rec(TaskKind::Backup, "2026-11-08 09:40:00", TaskResult::Ok),
            ],
            ..day
        };
        assert_eq!(pick_task(&day).unwrap().started, "2026-11-08 09:40:00");
        assert!(
            pick_task(&DayInfo {
                tasks: vec![],
                ..day
            })
            .is_none()
        );
    }

    /// 失敗代表維護失敗或逾期沒有被當成異常。
    #[::core::prelude::v1::test]
    fn maint_failed_overdue_and_abnormal() {
        let s = sched("weekly sun 04:00");
        let failed = [
            rec(TaskKind::Maintain, "2026-11-01 04:00:00", TaskResult::Ok),
            rec(
                TaskKind::Maintain,
                "2026-11-08 04:00:00",
                TaskResult::Failed,
            ),
        ];
        let m = maint_state(&failed, None, Some(&s), true, now());
        assert!(
            matches!(&m, MaintState::Failed { at, reason, task: Some(_) }
                if *at == datetime(2026, 11, 8, 4, 0, 0, 0) && reason == "NAS 連線中斷"),
            "{m:?}"
        );
        assert!(row(m).abnormal());

        let old = [rec(
            TaskKind::Maintain,
            "2026-10-25 04:00:00",
            TaskResult::Ok,
        )];
        let m = maint_state(&old, None, Some(&s), true, now());
        assert!(
            matches!(
                m,
                MaintState::Overdue {
                    days: 15,
                    task: Some(_),
                    ..
                }
            ),
            "{m:?}"
        );
        assert!(row(m).abnormal());

        let fine = [rec(
            TaskKind::Maintain,
            "2026-11-08 04:00:00",
            TaskResult::Ok,
        )];
        let m = maint_state(&fine, None, Some(&s), true, now());
        assert_eq!(m, MaintState::Ok(datetime(2026, 11, 8, 4, 0, 0, 0)));
        assert!(!row(m).abnormal());

        assert_eq!(
            maint_state(&[], None, Some(&s), true, now()),
            MaintState::Never
        );
    }

    /// 失敗代表逾期文字裡的排程顯示成 kurabak.toml 的英文原文，或某種排程格式沒有轉換。
    #[::core::prelude::v1::test]
    fn schedule_text_forms() {
        assert_eq!(schedule_text("weekly sun 04:00"), "每週日 04:00");
        assert_eq!(schedule_text("weekly mon,thu 02:00"), "每週一、四 02:00");
        assert_eq!(schedule_text("daily 03:00"), "每天 03:00");
        assert_eq!(schedule_text("every 3 days 02:00"), "每 3 天 02:00");
        assert_eq!(schedule_text("monthly 1 02:00"), "每月 1 日 02:00");
        // JobRow 存的是 Schedule 的 Display，往返後仍要能轉換
        assert_eq!(
            schedule_text(&sched("weekly Sunday 04:00").to_string()),
            "每週日 04:00"
        );
        assert_eq!(schedule_text("不是排程"), "不是排程");
    }

    /// 失敗代表「上次成功備份」在 3 天內沒有只寫相對時間，或滿 3 天後沒有改寫日期。
    #[::core::prelude::v1::test]
    fn when_text_format() {
        assert_eq!(
            when_text(datetime(2026, 11, 9, 3, 0, 0, 0), now()),
            "11 小時前"
        );
        assert_eq!(
            when_text(datetime(2026, 11, 7, 3, 5, 0, 0), now()),
            "2 天前"
        );
        assert_eq!(
            when_text(datetime(2026, 11, 6, 14, 0, 1, 0), now()),
            "2 天前"
        );
        assert_eq!(when_text(datetime(2026, 11, 6, 14, 0, 0, 0), now()), "11/6");
    }

    /// 失敗代表滑過格子時少了某筆任務、失敗原因，或沒有任務的日子沒有說明是未執行、無排程還是無紀錄。
    #[::core::prelude::v1::test]
    fn day_tip_lines() {
        let mut ok = rec(TaskKind::Backup, "2026-11-08 09:40:00", TaskResult::Ok);
        ok.added = Some("412 MiB".into());
        ok.manual = true;
        let day = DayInfo {
            date: date(2026, 11, 8),
            cell: DayCell::Success,
            tasks: vec![
                rec(TaskKind::Backup, "2026-11-08 03:00:00", TaskResult::Failed),
                ok,
            ],
        };
        assert_eq!(day_tip_title("gdrive", &day), "gdrive　11/8");
        assert_eq!(
            day_tip(&day),
            [
                Line {
                    tone: Tone::Bad,
                    text: "✘ 03:00 備份 NAS 連線中斷".into()
                },
                Line {
                    tone: Tone::Ok,
                    text: "✔ 09:40 備份 +412 MiB（手動）".into()
                },
            ]
        );
        let empty = |cell| {
            day_tip(&DayInfo {
                date: date(2026, 11, 8),
                cell,
                tasks: vec![],
            })
        };
        assert_eq!(
            empty(DayCell::Missed)[0],
            Line {
                tone: Tone::Warn,
                text: "⚠ 未執行（已過排程時間）".into()
            }
        );
        assert_eq!(empty(DayCell::NotScheduled)[0].text, "無排程");
        assert_eq!(empty(DayCell::NoRecord)[0].text, "無紀錄");
    }

    /// 失敗代表維護欄的字樣與設計 §5.4 不符，或可點與否、點下去的去處錯了。
    #[::core::prelude::v1::test]
    fn maint_column_text() {
        let at = datetime(2026, 11, 7, 4, 0, 0, 0);
        assert_eq!(
            maint_text(&MaintState::Ok(at), None),
            (
                Line {
                    tone: Tone::Ok,
                    text: "✔ 11/7".into()
                },
                None
            )
        );
        let failed = MaintState::Failed {
            at,
            reason: "prune 階段 NAS 連線中斷".into(),
            task: Some("t1".into()),
        };
        assert_eq!(
            maint_text(&failed, None),
            (
                Line {
                    tone: Tone::Bad,
                    text: "✘ 11/7 prune 階段 NAS 連線中斷 ›".into()
                },
                Some(RowLink::Task("t1".into()))
            )
        );
        let overdue = MaintState::Overdue {
            last: at,
            days: 15,
            task: None,
        };
        assert_eq!(
            maint_text(&overdue, Some("weekly sun 04:00")),
            (
                Line {
                    tone: Tone::Warn,
                    text: "⚠ 已 15 天未執行（排程：每週日 04:00） ›".into()
                },
                Some(RowLink::Job)
            )
        );
        assert_eq!(
            maint_text(&MaintState::Never, None),
            (
                Line {
                    tone: Tone::Muted,
                    text: "尚未執行".into()
                },
                None
            )
        );
    }

    /// 失敗代表沒有離線保存紀錄的 job 不會提醒，或已保存的仍然提醒，或未 init 的沒有提醒。
    #[::core::prelude::v1::test]
    fn reminder_for_missing_export() {
        let ok = MaintState::Ok(datetime(2026, 11, 8, 4, 0, 0, 0));
        let r = JobRow {
            initialized: true,
            exported: None,
            ..row(ok)
        };
        assert!(row_reminder(&r).unwrap().contains("離線保存"));
        let saved = JobRow {
            exported: Some(("2026-11-13 10:00:00".into(), ExportSource::Marked)),
            ..r.clone()
        };
        assert_eq!(row_reminder(&saved), None);
        let fresh = JobRow {
            initialized: false,
            ..r
        };
        assert!(row_reminder(&fresh).unwrap().contains("尚未建立"));
    }

    fn status_of(records: &[(&str, &str, i32)]) -> Status {
        let mut s = Status::default();
        for (verb, finished, exit_code) in records {
            s.last.insert(
                verb.to_string(),
                RunRecord {
                    finished: finished.to_string(),
                    exit_code: *exit_code,
                    log: None,
                    error: None,
                    reason: None,
                },
            );
        }
        s
    }

    /// 失敗代表 init 失敗（密碼檔已留下）之後 job 頁不再提供「建立 repository」，
    /// 或之後已成功沿用、匯入、備份的 job 仍被當成 repository 尚未建立，
    /// 或沒有 init 紀錄的 job（沿用或匯入）被當成 init 失敗。
    #[::core::prelude::v1::test]
    fn init_failed_until_a_later_success() {
        assert!(!init_failed(&Status::default()));
        assert!(!init_failed(&status_of(&[(
            "backup",
            "2026-11-09 03:00:00",
            0
        )])));
        assert!(!init_failed(&status_of(&[(
            "init",
            "2026-11-09 03:00:00",
            0
        )])));

        let failed = ("init", "2026-11-09 03:00:00", -1);
        assert!(init_failed(&status_of(&[failed])));
        assert!(init_failed(&status_of(&[
            failed,
            ("export-mark", "2026-11-09 04:00:00", 0)
        ])));
        assert!(init_failed(&status_of(&[
            failed,
            ("backup", "2026-11-09 04:00:00", 1)
        ])));
        assert!(init_failed(&status_of(&[
            failed,
            ("adopt", "2026-11-08 04:00:00", 0)
        ])));
        for later in ["adopt", "import", "backup"] {
            let s = status_of(&[failed, (later, "2026-11-09 04:00:00", 0)]);
            assert!(!init_failed(&s), "{later}");
        }

        let r = JobRow {
            init_failed: true,
            ..row(MaintState::Never)
        };
        assert!(row_reminder(&r).unwrap().contains("尚未建立"));
    }

    /// 失敗代表連續失敗的次數把使用者中止、或上次成功之前的失敗也算進去，或原因不是最近一次的。
    #[::core::prelude::v1::test]
    fn backup_failure_counts_since_last_success() {
        let mut recs = vec![
            rec(TaskKind::Backup, "2026-11-04 03:00:00", TaskResult::Failed),
            rec(TaskKind::Backup, "2026-11-05 03:00:00", TaskResult::Ok),
            rec(TaskKind::Backup, "2026-11-06 03:00:00", TaskResult::Failed),
            rec(
                TaskKind::Backup,
                "2026-11-07 03:00:00",
                TaskResult::Cancelled,
            ),
            rec(TaskKind::Backup, "2026-11-08 03:00:00", TaskResult::Failed),
        ];
        recs[4].reason = Some("遠端拒絕上傳".into());
        assert_eq!(
            backup_failure(&recs, None),
            Some(BackupFailure {
                reason: "遠端拒絕上傳".into(),
                count: 2,
                task: Some(recs[4].id.clone()),
            })
        );
        recs.push(rec(TaskKind::Backup, "2026-11-09 03:00:00", TaskResult::Ok));
        assert_eq!(backup_failure(&recs, None), None);
    }

    /// 失敗代表歷程是空的、只有 `status.toml` 記下失敗時，任務沒有被當成異常。
    #[::core::prelude::v1::test]
    fn backup_failure_from_status_only() {
        let status = |code| status_of(&[("backup", "2026-11-09 03:00:00", code)]);
        assert_eq!(
            backup_failure(&[], Some(&status(1))),
            Some(BackupFailure {
                reason: "備份失敗".into(),
                count: 1,
                task: None,
            })
        );
        assert_eq!(backup_failure(&[], Some(&status(0))), None);
    }

    /// 失敗代表「錯過 N 次」把上次成功當天或之前的也算進去，或從未成功時少算。
    #[::core::prelude::v1::test]
    fn missed_count_since_last_success() {
        let day = |d, cell| DayInfo {
            date: date(2026, 11, d),
            cell,
            tasks: vec![],
        };
        let days = [
            day(5, DayCell::Missed),
            day(6, DayCell::Missed),
            day(7, DayCell::Missed),
            day(8, DayCell::NotScheduled),
            day(9, DayCell::Missed),
        ];
        assert_eq!(
            missed_count(&days, Some(datetime(2026, 11, 6, 9, 0, 0, 0))),
            2
        );
        assert_eq!(missed_count(&days, None), 4);
    }

    /// 失敗代表尚未 init 的 job 被計入異常，或其格子被畫成未執行。
    #[::core::prelude::v1::test]
    fn not_initialized_is_not_abnormal() {
        let ok = MaintState::Ok(datetime(2026, 11, 8, 4, 0, 0, 0));
        let r = JobRow {
            initialized: false,
            ..row(ok)
        };
        assert!(!r.abnormal());
        let s = sched("daily 03:00");
        let start = Some(datetime(2026, 10, 20, 0, 0, 0, 0));
        let days = day_cells(&[], &[], Some(&s), r.initialized, start, now());
        assert!(days.iter().all(|d| d.cell != DayCell::Missed));
    }

    /// 失敗代表排程器停擺時總覽沒有顯示摘要（設計 §2 反目標）、排程器異常沒有優先於 job 的異常，
    /// 或全部正常時仍顯示摘要。
    #[::core::prelude::v1::test]
    fn scheduler_error_overrides_summary() {
        let ok = row(MaintState::Ok(datetime(2026, 11, 8, 4, 0, 0, 0)));
        let bad = JobRow {
            backup_failure: Some(BackupFailure {
                reason: "壞了".into(),
                count: 1,
                task: None,
            }),
            ..ok.clone()
        };
        assert_eq!(summary_text(Ok(()), std::slice::from_ref(&ok)), None);
        assert_eq!(
            summary_text(Ok(()), &[ok.clone(), bad.clone()]),
            Some("1 個任務異常".into())
        );
        assert_eq!(
            summary_text(Err("排程器沒有回應".into()), std::slice::from_ref(&ok)),
            Some("排程器異常：排程器沒有回應".into())
        );
        assert_eq!(
            summary_text(Err("排程器沒有回應".into()), &[ok, bad]),
            Some("排程器異常：排程器沒有回應".into())
        );
    }
}
