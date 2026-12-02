//! 任務頁的資料：彙整所有 job 的歷程與執行中任務，並讀取、判讀任務 log。

use std::path::{Path, PathBuf};

use jiff::civil::{Date, DateTime};
use kurabak_core::history::{self, TaskKind, TaskRecord, TaskResult};
use kurabak_core::paths::Layout;
use kurabak_core::task::{self, RunningTask};

use super::overview::parse;

/// 讀取 log 時最多取檔案最後這麼多位元組。
pub(crate) const LOG_TAIL_BYTES: u64 = 256 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskState {
    Running,
    Ok,
    Failed,
    Cancelled,
    Crashed,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TaskItem {
    pub job: String,
    pub id: String,
    pub kind: TaskKind,
    pub started: DateTime,
    /// 執行中為 `None`。
    pub finished: Option<DateTime>,
    pub state: TaskState,
    pub reason: Option<String>,
    pub error: Option<String>,
    pub log: PathBuf,
    pub manual: bool,
    pub added: Option<String>,
    pub snapshot: Option<String>,
    pub summary: Option<String>,
    pub retries: Option<u32>,
}

impl TaskItem {
    /// 列表與詳細共用的一句結果；成功時為備份的新增量或 verify 的摘要，
    /// 後接括號註明「手動」「重試 N 次」。
    pub fn result_text(&self) -> String {
        match self.state {
            TaskState::Ok => {
                let detail = match self.kind {
                    TaskKind::Backup => self.added.as_deref(),
                    TaskKind::Verify => self.summary.as_deref(),
                    TaskKind::Init | TaskKind::Maintain => None,
                };
                let mut notes = Vec::new();
                if self.manual {
                    notes.push("手動".to_string());
                }
                if let Some(n) = self.retries {
                    notes.push(format!("重試 {n} 次"));
                }
                let notes = if notes.is_empty() {
                    String::new()
                } else {
                    format!("（{}）", notes.join("，"))
                };
                format!("{}{notes}", detail.unwrap_or(""))
            }
            TaskState::Failed => self.failure_text().unwrap_or_default(),
            TaskState::Running => "執行中".to_string(),
            TaskState::Cancelled => "已中止".to_string(),
            TaskState::Crashed => "異常中斷".to_string(),
        }
    }

    fn failure_text(&self) -> Option<String> {
        let why = self.reason.clone().or_else(|| self.error.clone())?;
        Some(match self.retries {
            Some(n) => format!("{why}（已重試 {n} 次）"),
            None => why,
        })
    }

    pub fn title(&self) -> String {
        let head = format!("{} {}", self.job, self.kind.label());
        match self.state {
            TaskState::Ok => format!("✔ {head}成功"),
            TaskState::Failed => match self.failure_text() {
                Some(why) => format!("✘ {head}失敗：{why}"),
                None => format!("✘ {head}失敗"),
            },
            TaskState::Running => format!("⟳ {head}中"),
            TaskState::Cancelled => format!("✘ {head}已中止"),
            TaskState::Crashed => format!("✘ {head}異常中斷"),
        }
    }

    /// 已結束的任務算到結束時刻，執行中的算到 `now`。
    pub fn duration_text(&self, now: DateTime) -> String {
        let end = self.finished.unwrap_or(now);
        let minutes = end.duration_since(self.started).as_secs().max(0) / 60;
        if minutes < 1 {
            "未滿 1 分鐘".to_string()
        } else {
            format!("{minutes} 分鐘")
        }
    }
}

fn state_of(r: TaskResult) -> TaskState {
    match r {
        TaskResult::Ok => TaskState::Ok,
        TaskResult::Failed => TaskState::Failed,
        TaskResult::Cancelled => TaskState::Cancelled,
        TaskResult::Crashed => TaskState::Crashed,
    }
}

fn finished_item(layout: &Layout, job: &str, r: TaskRecord) -> Result<TaskItem, String> {
    let time = |label: &str, s: &str| {
        parse(s).ok_or_else(|| format!("執行紀錄 {} 的{label}時間無法解析：{s}", r.id))
    };
    let started = time("開始", &r.started)?;
    let finished = time("結束", &r.finished)?;
    Ok(TaskItem {
        job: job.to_string(),
        log: layout.job(job).resolve_log(&r.log),
        id: r.id,
        kind: r.kind,
        started,
        finished: Some(finished),
        state: state_of(r.result),
        reason: r.reason,
        error: r.error,
        manual: r.manual,
        added: r.added,
        snapshot: r.snapshot,
        summary: r.summary,
        retries: r.retries,
    })
}

fn running_item(layout: &Layout, job: &str, r: RunningTask) -> Result<TaskItem, String> {
    let started = parse(&r.started)
        .ok_or_else(|| format!("執行紀錄 {} 的開始時間無法解析：{}", r.id, r.started))?;
    Ok(TaskItem {
        job: job.to_string(),
        log: layout.job(job).resolve_log(&r.log),
        id: r.id,
        kind: r.kind,
        started,
        finished: None,
        state: TaskState::Running,
        reason: None,
        error: None,
        manual: r.manual,
        added: None,
        snapshot: None,
        summary: None,
        retries: None,
    })
}

/// 執行中的排最前，其餘新到舊；各組內以開始時間由新到舊。
fn sort_items(items: &mut [TaskItem]) {
    items.sort_by(|a, b| {
        (b.state == TaskState::Running)
            .cmp(&(a.state == TaskState::Running))
            .then(b.started.cmp(&a.started))
    });
}

/// 所有 job 的任務。第二個值是讀取錯誤，每項一句：時間無法解析的紀錄只略過該筆；
/// 執行中標記或歷程讀不到時，略過的是該 job 的那一部分。
pub fn load_items(layout: &Layout) -> (Vec<TaskItem>, Vec<String>) {
    let mut items = Vec::new();
    let mut errors = Vec::new();
    let names = match layout.job_names() {
        Ok(n) => n,
        Err(e) => return (items, vec![format!("無法列出任務：{e:#}")]),
    };
    for name in names {
        push_job_items(layout, &name, &mut items, &mut errors);
    }
    sort_items(&mut items);
    (items, errors)
}

/// 同 [`load_items`]，只讀 `name` 這個 job。
pub fn load_job_items(layout: &Layout, name: &str) -> (Vec<TaskItem>, Vec<String>) {
    let mut items = Vec::new();
    let mut errors = Vec::new();
    push_job_items(layout, name, &mut items, &mut errors);
    sort_items(&mut items);
    (items, errors)
}

fn push_job_items(
    layout: &Layout,
    name: &str,
    items: &mut Vec<TaskItem>,
    errors: &mut Vec<String>,
) {
    let paths = layout.job(name);
    match task::running(&paths) {
        Ok(list) => {
            for r in list {
                match running_item(layout, name, r) {
                    Ok(i) => items.push(i),
                    Err(e) => errors.push(format!("{name}：{e}")),
                }
            }
        }
        Err(e) => errors.push(format!("{name}：{e:#}")),
    }
    match history::load(&paths) {
        Ok(h) => {
            for r in h.records {
                match finished_item(layout, name, r) {
                    Ok(i) => items.push(i),
                    Err(e) => errors.push(format!("{name}：{e}")),
                }
            }
        }
        Err(e) => errors.push(format!("{name}：{e:#}")),
    }
}

/// 今天 → `今天`；昨天 → `昨天 11/8`；其他 → `11/7`。
pub fn group_label(day: Date, today: Date) -> String {
    if day == today {
        return "今天".to_string();
    }
    let md = format!("{}/{}", day.month(), day.day());
    if today.yesterday().is_ok_and(|y| y == day) {
        format!("昨天 {md}")
    } else {
        md
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LogText {
    pub lines: Vec<String>,
    /// 檔案超過 [`LOG_TAIL_BYTES`]，只讀了最後一段。
    pub truncated: bool,
}

fn log_error(e: std::io::Error) -> String {
    if e.kind() == std::io::ErrorKind::NotFound {
        "log 已清除（每個任務僅保留最近 50 個）".to_string()
    } else {
        format!("無法讀取 log：{e}")
    }
}

/// 檔案最後 [`LOG_TAIL_BYTES`]，畫面顯示用。
pub fn read_log(path: &Path) -> Result<LogText, String> {
    let (text, truncated) = read_tail(path, LOG_TAIL_BYTES).map_err(log_error)?;
    split_log(&text, truncated)
}

/// 整個檔案，不截斷；「複製」用。錯誤訊息與 [`read_log`] 相同。
pub fn read_full_log(path: &Path) -> Result<LogText, String> {
    let bytes = std::fs::read(path).map_err(log_error)?;
    split_log(&String::from_utf8_lossy(&bytes), false)
}

fn split_log(text: &str, truncated: bool) -> Result<LogText, String> {
    if text.trim().is_empty() {
        return Err("log 無內容".to_string());
    }
    let mut lines: Vec<String> = text
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l).to_string())
        .collect();
    if text.ends_with('\n') {
        lines.pop();
    }
    if truncated && lines.len() > 1 {
        lines.remove(0);
    }
    Ok(LogText { lines, truncated })
}

/// 檔案最後 `cap` 位元組；有截斷時第二個值為 true。截斷處可能切在 UTF-8 字元中間，
/// 以 lossy 轉換處理。
pub(crate) fn read_tail(path: &Path, cap: u64) -> std::io::Result<(String, bool)> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();
    let truncated = len > cap;
    if truncated {
        file.seek(SeekFrom::Start(len - cap))?;
    }
    let mut bytes = Vec::new();
    file.take(cap).read_to_end(&mut bytes)?;
    Ok((String::from_utf8_lossy(&bytes).into_owned(), truncated))
}

/// 含 `[ERROR]`，或去掉行首 `HH:MM:SS ` 後以 `✘` 開頭。
pub fn is_error_line(line: &str) -> bool {
    if line.contains("[ERROR]") {
        return true;
    }
    let b = line.as_bytes();
    let rest = if b.len() >= 9
        && [0, 1, 3, 4, 6, 7].iter().all(|&i| b[i].is_ascii_digit())
        && b[2] == b':'
        && b[5] == b':'
        && b[8] == b' '
    {
        &line[9..]
    } else {
        line
    };
    rest.starts_with('✘')
}

/// 複製到剪貼簿的內容：標題、log 路徑、空行，然後是 log 全文或讀取錯誤。
pub fn copy_text(item: &TaskItem, log: &Result<LogText, String>) -> String {
    let body = match log {
        Ok(t) => t.lines.join("\n"),
        Err(e) => e.clone(),
    };
    format!("{}\nlog：{}\n\n{}", item.title(), item.log.display(), body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::{date, datetime};

    fn item(job: &str, kind: TaskKind, state: TaskState, started: DateTime) -> TaskItem {
        TaskItem {
            job: job.into(),
            id: "x".into(),
            kind,
            started,
            finished: (state != TaskState::Running).then_some(started),
            state,
            reason: None,
            error: None,
            log: PathBuf::from("l.log"),
            manual: false,
            added: None,
            snapshot: None,
            summary: None,
            retries: None,
        }
    }

    /// 失敗代表空的 log 讓任務頁留白，而不是說明原因。
    #[::core::prelude::v1::test]
    fn empty_log_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("e.log");
        std::fs::write(&p, "").unwrap();
        assert_eq!(read_log(&p), Err("log 無內容".to_string()));
        std::fs::write(&p, "\n  \n").unwrap();
        assert_eq!(read_log(&p), Err("log 無內容".to_string()));
    }

    /// 失敗代表一筆時間壞掉的紀錄讓同 job 其他任務一起消失，或壞紀錄沒有被回報。
    #[::core::prelude::v1::test]
    fn bad_time_record_skips_only_itself() {
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout::new(dir.path().join("root"), dir.path().join("cfg"));
        let p = layout.job("j");
        p.create_dirs().unwrap();
        std::fs::write(p.helper_file(), "").unwrap();
        let rec = |id: &str, started: &str| {
            format!(
                r#"{{"id":"{id}","kind":"backup","started":"{started}","finished":"2026-11-09 03:05:00","result":"ok","log":"logs/{id}.log"}}"#
            )
        };
        let body = format!(
            "{}\n{}\n",
            rec("good", "2026-11-09 03:00:00"),
            rec("bad", "oops")
        );
        std::fs::write(p.history_file(), body).unwrap();
        let (items, errors) = load_items(&layout);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, "good");
        assert_eq!(errors.len(), 1);
        assert!(errors[0].starts_with("j：執行紀錄 bad"), "{errors:?}");
    }

    /// 失敗代表「複製」拿到的是截斷後的 log（超過 LOG_TAIL_BYTES 的前段與第一行遺失），
    /// 或讀不到時的說明與畫面上的不同。
    #[::core::prelude::v1::test]
    fn full_log_is_not_truncated() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("big.log");
        let body: String = (0..20_000)
            .map(|i| format!("03:00:00 line {i:05} {}\n", "x".repeat(20)))
            .collect();
        assert!(body.len() as u64 > LOG_TAIL_BYTES);
        std::fs::write(&p, &body).unwrap();
        let tail = read_log(&p).unwrap();
        assert!(tail.truncated);
        assert!(!tail.lines[0].contains("line 00000"));
        let full = read_full_log(&p).unwrap();
        assert!(!full.truncated);
        assert_eq!(full.lines.len(), 20_000);
        assert!(full.lines[0].contains("line 00000"));
        assert_eq!(full.lines.last(), tail.lines.last());

        let gone = dir.path().join("nope.log");
        assert_eq!(read_full_log(&gone), read_log(&gone));
        std::fs::write(&p, "\n").unwrap();
        assert_eq!(read_full_log(&p), Err("log 無內容".to_string()));
    }

    /// 失敗代表 log 被清掉時任務頁留白，而不是說明原因。
    #[::core::prelude::v1::test]
    fn missing_log_says_pruned() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            read_log(&dir.path().join("nope.log")),
            Err("log 已清除（每個任務僅保留最近 50 個）".to_string())
        );
    }

    /// 失敗代表錯誤行沒有被標紅，或一般 INFO 行被誤標。
    #[::core::prelude::v1::test]
    fn error_lines() {
        assert!(is_error_line("03:12:01 [ERROR] rclone output: boom"));
        assert!(is_error_line("03:12:06 ✘ 備份失敗（exit code 1）：x"));
        assert!(!is_error_line("03:00:05 [INFO] using parents ae00ae1a"));
        assert!(!is_error_line("03:00:02 檢查來源 D:\\：存在"));
    }

    /// 失敗代表列表順序或日期分組與草圖不同。
    #[::core::prelude::v1::test]
    fn ordering_and_groups() {
        let d = |day| datetime(2026, 11, day, 3, 0, 0, 0);
        let mut items = vec![
            item("a", TaskKind::Backup, TaskState::Ok, d(7)),
            item("b", TaskKind::Backup, TaskState::Ok, d(9)),
            item("c", TaskKind::Backup, TaskState::Running, d(8)),
        ];
        sort_items(&mut items);
        let jobs: Vec<_> = items.iter().map(|i| i.job.as_str()).collect();
        assert_eq!(jobs, ["c", "b", "a"]);

        let today = date(2026, 11, 9);
        assert_eq!(group_label(today, today), "今天");
        assert_eq!(group_label(date(2026, 11, 8), today), "昨天 11/8");
        assert_eq!(group_label(date(2026, 11, 7), today), "11/7");
    }

    /// 失敗代表列表與詳細的一句話和設計不同。
    #[::core::prelude::v1::test]
    fn titles_and_results() {
        let t = datetime(2026, 11, 9, 3, 0, 0, 0);
        let mut failed = item("photos", TaskKind::Backup, TaskState::Failed, t);
        failed.reason = Some("Google Drive 儲存空間已滿".into());
        assert_eq!(
            failed.title(),
            "✘ photos 備份失敗：Google Drive 儲存空間已滿"
        );

        let mut ok = item("photos", TaskKind::Backup, TaskState::Ok, t);
        ok.manual = true;
        ok.added = Some("412 MB".into());
        assert_eq!(ok.result_text(), "412 MB（手動）");

        let mut v = item("photos", TaskKind::Verify, TaskState::Ok, t);
        v.summary = Some("5/5 相符".into());
        assert_eq!(v.result_text(), "5/5 相符");

        let crashed = item("nas", TaskKind::Maintain, TaskState::Crashed, t);
        assert_eq!(crashed.title(), "✘ nas 維護異常中斷");

        let mut retried = item("photos", TaskKind::Backup, TaskState::Ok, t);
        retried.added = Some("412 MB".into());
        retried.retries = Some(1);
        assert_eq!(retried.result_text(), "412 MB（重試 1 次）");
        retried.manual = true;
        assert_eq!(retried.result_text(), "412 MB（手動，重試 1 次）");

        let mut gave_up = item("photos", TaskKind::Backup, TaskState::Failed, t);
        gave_up.reason = Some("Google Drive 儲存空間已滿".into());
        gave_up.retries = Some(3);
        assert_eq!(
            gave_up.result_text(),
            "Google Drive 儲存空間已滿（已重試 3 次）"
        );
        assert_eq!(
            gave_up.title(),
            "✘ photos 備份失敗：Google Drive 儲存空間已滿（已重試 3 次）"
        );
    }
}
