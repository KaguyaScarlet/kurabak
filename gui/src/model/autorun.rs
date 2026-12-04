//! 內建排程的規則：只做時間判斷，不碰檔案與 UI。

use jiff::Span;
use jiff::civil::DateTime;
use kurabak_core::history::{TaskKind, TaskRecord};
use kurabak_core::job::{OVERDUE_GRACE_HOURS, Schedule};
use kurabak_core::task::RunningTask;

use super::overview::parse;

#[derive(Debug, PartialEq, Eq)]
pub enum Decision {
    /// 還沒到時間；`next` 是下一個要執行的排程時刻。
    Idle { next: DateTime },
    /// 該執行了；`slot` 是對應的排程時刻。
    Due { slot: DateTime },
}

/// `kind` 最近一次開始的時間，手動、排程、執行中的都算。
/// 都沒有時回 `fallback`。
pub fn base_time(
    history: &[TaskRecord],
    running: &[RunningTask],
    kind: TaskKind,
    fallback: DateTime,
) -> DateTime {
    let done = history
        .iter()
        .filter(|r| r.kind == kind)
        .map(|r| &r.started);
    let live = running
        .iter()
        .filter(|r| r.kind == kind)
        .map(|r| &r.started);
    done.chain(live)
        .filter_map(|s| parse(s))
        .max()
        .unwrap_or(fallback)
}

fn within_grace(slot: DateTime, now: DateTime) -> bool {
    match slot.checked_add(Span::new().hours(OVERDUE_GRACE_HOURS)) {
        Ok(deadline) => deadline >= now,
        Err(_) => true,
    }
}

/// `base` 之後第一個不早於 `now` 減寬限、且晚於 `not_before` 的排程時刻；錯過超過寬限的略過。
pub fn first_slot(
    s: &Schedule,
    base: DateTime,
    now: DateTime,
    not_before: Option<DateTime>,
) -> DateTime {
    let mut t = s.next_after(base);
    while !within_grace(t, now) || not_before.is_some_and(|nb| t <= nb) {
        t = s.next_after(t);
    }
    t
}

/// `pending` 是先前被擋下而等待中的排程時刻，晚於 `base` 時不受寬限限制。
/// `not_before` 以前（含）的排程時刻不執行，但週期仍從 `base` 算起。
pub fn decide(
    s: &Schedule,
    base: DateTime,
    now: DateTime,
    pending: Option<DateTime>,
    not_before: Option<DateTime>,
) -> Decision {
    if let Some(p) = pending
        && base < p
    {
        return Decision::Due { slot: p };
    }
    let slot = first_slot(s, base, now, not_before);
    if slot <= now {
        Decision::Due { slot }
    } else {
        Decision::Idle { next: slot }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::datetime;
    use kurabak_core::history::{TaskKind, TaskRecord, TaskResult};
    use kurabak_core::job::Schedule;
    use kurabak_core::task::RunningTask;

    fn sched(s: &str) -> Schedule {
        Schedule::parse(s).unwrap()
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

    fn running(kind: TaskKind, started: &str) -> RunningTask {
        RunningTask {
            id: format!("{}-{started}", kind.as_str()),
            kind,
            started: started.into(),
            log: "logs/x.log".into(),
            manual: true,
        }
    }

    /// 失敗代表 every N days 每次重開程式就往後推，永遠不執行。
    #[::core::prelude::v1::test]
    fn every_n_days_uses_last_run_not_app_start() {
        let s = sched("every 3 days 02:00");
        let base = datetime(2026, 11, 1, 2, 0, 0, 0);
        let now = datetime(2026, 11, 4, 2, 30, 0, 0);
        assert_eq!(
            decide(&s, base, now, None, None),
            Decision::Due {
                slot: datetime(2026, 11, 4, 2, 0, 0, 0)
            }
        );
    }

    /// 失敗代表睡眠或關機錯過超過寬限的排程仍被補跑。
    #[::core::prelude::v1::test]
    fn missed_beyond_grace_is_skipped() {
        let s = sched("daily 03:00");
        let base = datetime(2026, 11, 8, 3, 0, 0, 0);
        let now = datetime(2026, 11, 9, 6, 0, 0, 0);
        assert_eq!(
            decide(&s, base, now, None, None),
            Decision::Idle {
                next: datetime(2026, 11, 10, 3, 0, 0, 0)
            }
        );
    }

    /// 失敗代表醒來時還在寬限內的排程沒有執行。
    #[::core::prelude::v1::test]
    fn within_grace_runs() {
        let s = sched("daily 03:00");
        let base = datetime(2026, 11, 8, 3, 0, 0, 0);
        let now = datetime(2026, 11, 9, 4, 30, 0, 0);
        assert_eq!(
            decide(&s, base, now, None, None),
            Decision::Due {
                slot: datetime(2026, 11, 9, 3, 0, 0, 0)
            }
        );
    }

    /// 失敗代表被互斥擋下、等了超過寬限的那一次被丟掉。
    #[::core::prelude::v1::test]
    fn pending_survives_past_grace() {
        let s = sched("daily 03:00");
        let slot = datetime(2026, 11, 9, 3, 0, 0, 0);
        let now = datetime(2026, 11, 9, 7, 0, 0, 0);
        let base = datetime(2026, 11, 8, 3, 0, 0, 0);
        assert_eq!(
            decide(&s, base, now, Some(slot), None),
            Decision::Due { slot }
        );
        let ran = datetime(2026, 11, 9, 6, 10, 0, 0);
        assert_eq!(
            decide(&s, ran, now, Some(slot), None),
            Decision::Idle {
                next: datetime(2026, 11, 10, 3, 0, 0, 0)
            }
        );
    }

    /// 失敗代表手動執行或執行中的任務沒有被當成「已開始」，排程會重複執行。
    #[::core::prelude::v1::test]
    fn running_task_counts_as_started() {
        let history = [rec(TaskKind::Backup, "2026-11-08 03:00:00")];
        let run = [running(TaskKind::Backup, "2026-11-09 02:50:00")];
        let fallback = datetime(2026, 1, 1, 0, 0, 0, 0);
        assert_eq!(
            base_time(&history, &run, TaskKind::Backup, fallback),
            datetime(2026, 11, 9, 2, 50, 0, 0)
        );
        assert_eq!(
            base_time(&history, &run, TaskKind::Maintain, fallback),
            fallback
        );
        assert_eq!(base_time(&[], &[], TaskKind::Backup, fallback), fallback);
    }
}
