//! 任務需要說明的事、由此決定的「異常」，以及總覽與任務頁的按鈕（設計文件「任務名稱下方的說明」「按鈕」）。

use jiff::civil::DateTime;
use kurabak_core::history::TaskKind;

use super::job::recent_when;
use super::overview::{JobRow, MaintState, RowLink, Tone, missed_count};

/// 說明的種類，依顯示的優先順序排列。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteKind {
    ReadError,
    BackupFailed,
    Missed,
    MaintFailed,
    MaintOverdue,
    BadHistory,
    NoRepository,
    NotExported,
}

impl NoteKind {
    /// 是否算「異常」：為真時蓋朱印，說明用失敗色；否則只是提醒。
    pub fn bad(self) -> bool {
        match self {
            Self::ReadError
            | Self::BackupFailed
            | Self::Missed
            | Self::MaintFailed
            | Self::MaintOverdue => true,
            Self::BadHistory | Self::NoRepository | Self::NotExported => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub kind: NoteKind,
    /// 只有一行。
    pub text: String,
    pub link: RowLink,
}

/// `row` 所有要說明的事，依優先順序；沒有時為空。
pub fn notes(row: &JobRow) -> Vec<Note> {
    let first_line = |s: &str| s.lines().next().unwrap_or_default().to_string();
    let mut out = Vec::new();
    let mut add = |kind, text, link| out.push(Note { kind, text, link });

    for e in &row.errors {
        add(NoteKind::ReadError, first_line(e), RowLink::Job);
    }
    if let Some(f) = &row.backup_failure {
        let mut text = first_line(&f.reason);
        if f.count > 1 {
            text.push_str(&format!("，連續 {} 次", f.count));
        }
        add(NoteKind::BackupFailed, text, RowLink::to(&f.task));
    }
    let missed = missed_count(&row.days, row.last_success);
    if missed > 0 {
        let text = format!("錯過 {missed} 次排程備份");
        add(NoteKind::Missed, text, RowLink::Job);
    }
    match &row.maint {
        MaintState::Failed { reason, task, .. } => {
            let text = format!("維護失敗：{}", first_line(reason));
            add(NoteKind::MaintFailed, text, RowLink::to(task));
        }
        MaintState::Overdue { days, .. } => {
            let text = format!("已 {days} 天未執行維護");
            add(NoteKind::MaintOverdue, text, RowLink::Job);
        }
        MaintState::Ok(_) | MaintState::Never => {}
    }
    if row.bad_lines > 0 {
        let text = format!("歷程有 {} 筆無法解析", row.bad_lines);
        add(NoteKind::BadHistory, text, RowLink::Job);
    }
    if !row.initialized || row.init_failed {
        let text = "尚未建立 repository".to_string();
        add(NoteKind::NoRepository, text, RowLink::Job);
    } else if row.exported.is_none() {
        let text = "密碼尚未離線保存".to_string();
        add(NoteKind::NotExported, text, RowLink::Job);
    }
    out
}

/// 任務的兩個按鈕。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowActions {
    /// 「查看原因」的去處；沒有異常時為 `None`，改放「還原」。
    pub reason: Option<RowLink>,
    /// 右側按鈕啟動的任務：備份或維護。
    pub start: TaskKind,
    /// 右側按鈕是否用主色。
    pub primary: bool,
}

/// `abnormal_jobs`：所有任務中異常的數量；只有一個時才以主色突出該按的按鈕。
pub fn row_actions(notes: &[Note], abnormal_jobs: usize) -> RowActions {
    let bad: Vec<&Note> = notes.iter().filter(|n| n.kind.bad()).collect();
    let maint_only = !bad.is_empty()
        && bad
            .iter()
            .all(|n| matches!(n.kind, NoteKind::MaintFailed | NoteKind::MaintOverdue));
    RowActions {
        reason: bad.first().map(|n| n.link.clone()),
        start: if maint_only {
            TaskKind::Maintain
        } else {
            TaskKind::Backup
        },
        primary: !bad.is_empty() && abnormal_jobs == 1,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RightButton {
    /// 啟動這種任務
    Start(TaskKind),
    /// 這種任務執行中：顯示進度，點下去看執行紀錄
    Running(TaskKind),
}

/// `running`：此任務目前執行中的種類。備份執行中一律顯示其進度。
pub fn right_button(start: TaskKind, running: Option<TaskKind>) -> RightButton {
    match running {
        Some(kind) if kind == start || kind == TaskKind::Backup => RightButton::Running(kind),
        _ => RightButton::Start(start),
    }
}

/// 總覽的大標：上方小字、放大的字，以及其右側的補充。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Headline {
    pub caption: String,
    pub title: String,
    /// `title` 的語氣。
    pub tone: Tone,
    pub aside: Option<String>,
}

/// 依序為：自動備份已停止、異常任務數、最早的下次備份；都沒有時為 `None`。
/// `next`：有下次備份時間的任務，依清單順序。
pub fn headline(
    health: Result<(), String>,
    rows: &[JobRow],
    next: &[(String, DateTime)],
    now: DateTime,
) -> Option<Headline> {
    let abnormal = rows.iter().filter(|r| r.abnormal()).count();
    if let Err(reason) = health {
        return Some(Headline {
            caption: reason,
            title: "自動備份已停止".to_string(),
            tone: Tone::Bad,
            aside: (abnormal > 0).then(|| format!("另有 {abnormal} 個任務需要處理")),
        });
    }
    if abnormal > 0 {
        return Some(Headline {
            caption: "需要處理".to_string(),
            title: format!("{abnormal} 個任務"),
            tone: Tone::Bad,
            aside: None,
        });
    }
    let at = next.iter().map(|(_, t)| *t).min()?;
    let mut names = next.iter().filter(|(_, t)| *t == at).map(|(n, _)| n);
    let first = names.next()?;
    let aside = match names.count() {
        0 => first.clone(),
        rest => format!("{first}等 {} 個任務", rest + 1),
    };
    Some(Headline {
        caption: "下次備份".to_string(),
        title: recent_when(at, now),
        tone: Tone::Ok,
        aside: Some(aside),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::overview::{BackupFailure, DayCell, DayInfo};
    use NoteKind::*;
    use jiff::civil::{date, datetime};
    use kurabak_core::verbs::portable::ExportSource;

    fn at() -> DateTime {
        datetime(2026, 11, 8, 4, 0, 0, 0)
    }

    /// 沒有任何事要說明的任務。
    fn fine() -> JobRow {
        JobRow {
            name: "j".into(),
            errors: vec![],
            days: vec![],
            last_success: Some(at()),
            stale: false,
            maint: MaintState::Ok(at()),
            running: vec![],
            backup_failure: None,
            bad_lines: 0,
            backup_schedule: None,
            maint_schedule: None,
            initialized: true,
            init_failed: false,
            exported: Some(("2026-11-01 10:00:00".into(), ExportSource::Marked)),
        }
    }

    fn failure(reason: &str, count: usize, task: Option<&str>) -> Option<BackupFailure> {
        Some(BackupFailure {
            reason: reason.into(),
            count,
            task: task.map(Into::into),
        })
    }

    fn missed(n: i8) -> Vec<DayInfo> {
        (0..n)
            .map(|i| DayInfo {
                date: date(2026, 11, 9 + i),
                cell: DayCell::Missed,
                tasks: vec![],
            })
            .collect()
    }

    fn maint_failed(reason: &str, task: Option<&str>) -> MaintState {
        MaintState::Failed {
            at: at(),
            reason: reason.into(),
            task: task.map(Into::into),
        }
    }

    fn overdue(task: Option<&str>) -> MaintState {
        MaintState::Overdue {
            last: at(),
            days: 9,
            task: task.map(Into::into),
        }
    }

    fn texts(row: &JobRow) -> Vec<(NoteKind, String)> {
        notes(row).into_iter().map(|n| (n.kind, n.text)).collect()
    }

    /// 失敗代表說明的先後與設計文件不同（任務名稱下方只顯示第一項），或漏掉、寫錯其中一項。
    #[::core::prelude::v1::test]
    fn notes_in_priority_order() {
        let all = JobRow {
            errors: vec!["設定檔讀取失敗：壞了".into(), "歷程讀取失敗：壞了".into()],
            backup_failure: failure("遠端拒絕上傳", 2, None),
            days: missed(3),
            maint: maint_failed("找不到遠端", None),
            bad_lines: 2,
            initialized: false,
            exported: None,
            ..fine()
        };
        assert_eq!(
            texts(&all),
            [
                (ReadError, "設定檔讀取失敗：壞了".into()),
                (ReadError, "歷程讀取失敗：壞了".into()),
                (BackupFailed, "遠端拒絕上傳，連續 2 次".into()),
                (Missed, "錯過 3 次排程備份".into()),
                (MaintFailed, "維護失敗：找不到遠端".into()),
                (BadHistory, "歷程有 2 筆無法解析".into()),
                (NoRepository, "尚未建立 repository".into()),
            ]
        );
        let rest = JobRow {
            maint: overdue(None),
            exported: None,
            ..fine()
        };
        assert_eq!(
            texts(&rest),
            [
                (MaintOverdue, "已 9 天未執行維護".into()),
                (NotExported, "密碼尚未離線保存".into()),
            ]
        );
        let init_failed = JobRow {
            init_failed: true,
            ..fine()
        };
        assert_eq!(
            texts(&init_failed),
            [(NoRepository, "尚未建立 repository".into())]
        );
        assert_eq!(texts(&fine()), []);
    }

    /// 失敗代表只失敗一次時寫出多餘的「連續 1 次」。
    #[::core::prelude::v1::test]
    fn failure_count_is_hidden_when_one() {
        let row = JobRow {
            backup_failure: failure("NAS 連線中斷", 1, None),
            ..fine()
        };
        assert_eq!(notes(&row)[0].text, "NAS 連線中斷");
    }

    /// 失敗代表多行的錯誤整段塞進單行的說明，撐高該列。
    #[::core::prelude::v1::test]
    fn note_uses_first_line() {
        let long = "第一行\n第二行";
        let row = JobRow {
            errors: vec![long.into()],
            backup_failure: failure(long, 2, None),
            maint: maint_failed(long, None),
            ..fine()
        };
        let got: Vec<String> = notes(&row).into_iter().map(|n| n.text).collect();
        assert_eq!(got, ["第一行", "第一行，連續 2 次", "維護失敗：第一行"]);
    }

    /// 失敗代表有朱印卻沒有說明原因，或有失敗語氣的說明卻沒蓋朱印。
    #[::core::prelude::v1::test]
    fn abnormal_matches_bad_notes() {
        let cases = [
            (
                ReadError,
                true,
                JobRow {
                    errors: vec!["壞了".into()],
                    ..fine()
                },
            ),
            (
                BackupFailed,
                true,
                JobRow {
                    backup_failure: failure("壞了", 1, None),
                    ..fine()
                },
            ),
            (
                Missed,
                true,
                JobRow {
                    days: missed(1),
                    ..fine()
                },
            ),
            (
                MaintFailed,
                true,
                JobRow {
                    maint: maint_failed("壞了", None),
                    ..fine()
                },
            ),
            (
                MaintOverdue,
                true,
                JobRow {
                    maint: overdue(None),
                    ..fine()
                },
            ),
            (
                BadHistory,
                false,
                JobRow {
                    bad_lines: 1,
                    ..fine()
                },
            ),
            (
                NoRepository,
                false,
                JobRow {
                    initialized: false,
                    ..fine()
                },
            ),
            (
                NotExported,
                false,
                JobRow {
                    exported: None,
                    ..fine()
                },
            ),
        ];
        for (kind, bad, row) in cases {
            let kinds: Vec<_> = notes(&row).iter().map(|n| n.kind).collect();
            assert_eq!(kinds, [kind]);
            assert_eq!(kind.bad(), bad, "{kind:?}");
            assert_eq!(row.abnormal(), bad, "{kind:?}");
        }
        assert!(!fine().abnormal());
    }

    /// 失敗代表「查看原因」沒有開到失敗的那筆執行紀錄，或維護逾期時開到成功的那筆。
    #[::core::prelude::v1::test]
    fn links() {
        let link = |row: JobRow| notes(&row)[0].link.clone();
        let backup = |task| JobRow {
            backup_failure: failure("壞了", 1, task),
            ..fine()
        };
        let maint = |maint| JobRow { maint, ..fine() };
        let task = |id: &str| RowLink::Task(id.into());
        assert_eq!(link(backup(Some("b1"))), task("b1"));
        assert_eq!(link(backup(None)), RowLink::Job);
        assert_eq!(link(maint(maint_failed("壞了", Some("m1")))), task("m1"));
        assert_eq!(link(maint(maint_failed("壞了", None))), RowLink::Job);
        assert_eq!(link(maint(overdue(Some("m1")))), RowLink::Job);
    }

    /// 失敗代表備份也有問題時按鈕卻是「立即維護」，或只有維護異常時不能直接維護。
    #[::core::prelude::v1::test]
    fn maintain_button_only_when_all_bad_notes_are_maintenance() {
        let only_maint = JobRow {
            maint: maint_failed("壞了", Some("m1")),
            exported: None,
            ..fine()
        };
        let got = row_actions(&notes(&only_maint), 1);
        assert_eq!(got.start, TaskKind::Maintain);
        assert_eq!(got.reason, Some(RowLink::Task("m1".into())));

        let both = JobRow {
            backup_failure: failure("壞了", 1, Some("b1")),
            ..only_maint
        };
        let got = row_actions(&notes(&both), 1);
        assert_eq!(got.start, TaskKind::Backup);
        assert_eq!(got.reason, Some(RowLink::Task("b1".into())));

        let warned = JobRow {
            exported: None,
            ..fine()
        };
        let got = row_actions(&notes(&warned), 1);
        assert_eq!(
            got,
            RowActions {
                reason: None,
                start: TaskKind::Backup,
                primary: false
            }
        );
    }

    /// 失敗代表多個任務異常時每列都是主色按鈕，或只有一個異常時沒有突出該按的按鈕。
    #[::core::prelude::v1::test]
    fn primary_only_for_single_abnormal_job() {
        let row = JobRow {
            maint: overdue(None),
            ..fine()
        };
        assert!(row_actions(&notes(&row), 1).primary);
        assert!(!row_actions(&notes(&row), 2).primary);
    }

    /// 失敗代表維護異常的任務正在備份時，按鈕仍是「立即維護」而看不到備份進度。
    #[::core::prelude::v1::test]
    fn running_backup_wins_over_maintain_button() {
        use RightButton::{Running, Start};
        use TaskKind::{Backup, Maintain};
        assert_eq!(right_button(Maintain, Some(Backup)), Running(Backup));
        assert_eq!(right_button(Maintain, Some(Maintain)), Running(Maintain));
        assert_eq!(right_button(Backup, Some(Maintain)), Start(Backup));
        assert_eq!(right_button(Backup, None), Start(Backup));
    }

    /// 失敗代表大標沒有先說自動備份已停止、異常的數量不對、下次備份不是最早的那個，
    /// 或沒有下次備份時間時顯示空白或錯誤的時間。
    #[::core::prelude::v1::test]
    fn headline_cases() {
        let now = datetime(2026, 11, 9, 14, 0, 0, 0);
        let bad = JobRow {
            days: missed(1),
            ..fine()
        };
        let dead = || Err("排程器沒有回應".to_string());
        let next = |v: &[(&str, i8)]| -> Vec<(String, DateTime)> {
            v.iter()
                .map(|(n, h)| (n.to_string(), datetime(2026, 11, 10, *h, 0, 0, 0)))
                .collect()
        };
        let want = |caption: &str, title: &str, tone, aside: Option<&str>| {
            Some(Headline {
                caption: caption.into(),
                title: title.into(),
                tone,
                aside: aside.map(Into::into),
            })
        };
        let two = next(&[("a", 5), ("b", 2)]);
        assert_eq!(
            headline(dead(), &[fine()], &two, now),
            want("排程器沒有回應", "自動備份已停止", Tone::Bad, None)
        );
        assert_eq!(
            headline(dead(), &[bad.clone(), fine(), bad.clone()], &[], now),
            want(
                "排程器沒有回應",
                "自動備份已停止",
                Tone::Bad,
                Some("另有 2 個任務需要處理")
            )
        );
        assert_eq!(
            headline(Ok(()), &[bad.clone(), bad.clone(), fine(), bad], &two, now),
            want("需要處理", "3 個任務", Tone::Bad, None)
        );
        assert_eq!(
            headline(Ok(()), &[fine()], &two, now),
            want("下次備份", "明天 02:00", Tone::Ok, Some("b"))
        );
        let same = next(&[("a", 5), ("b", 2), ("c", 2)]);
        assert_eq!(
            headline(Ok(()), &[fine()], &same, now),
            want("下次備份", "明天 02:00", Tone::Ok, Some("b等 2 個任務"))
        );
        assert_eq!(headline(Ok(()), &[fine()], &[], now), None);
    }
}
