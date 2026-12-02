//! 一次任務：一個即時 log、執行中標記與結束時的歷程紀錄。
//!
//! 執行中標記是 `state/running/<id>.json`（內容）與 `<id>.lock`（檔案鎖，任務持有到結束）。
//! 內容檔與鎖檔分開，原因同 [`crate::history`]：Windows 的鎖是強制鎖。
//! 行程被殺時鎖由作業系統釋放，[`running`] 取得得到鎖就代表標記是殘留。

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::history::{self, TaskKind, TaskRecord, TaskResult, TIME_FORMAT};
use crate::paths::JobPaths;
use crate::report::{Reporter, Stream};

/// 每個 job 保留的任務 log 數量。
pub const LOG_KEEP: usize = 50;

const CLOCK_FORMAT: &str = "%H:%M:%S";
const ID_TIME_FORMAT: &str = "%Y%m%d-%H%M%S";

/// 執行中任務的標記內容。
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct RunningTask {
    pub id: String,
    pub kind: TaskKind,
    /// `"%Y-%m-%d %H:%M:%S"`，本地時間。
    pub started: String,
    /// 相對 job 目錄、以 `/` 分隔的 log 路徑。
    pub log: String,
    pub manual: bool,
}

#[derive(Default)]
struct Inner {
    log: Option<File>,
    lock: Option<File>,
    added: Option<String>,
    snapshot: Option<String>,
    summary: Option<String>,
    retries: Option<u32>,
}

/// 一個進行中的任務。以 `Arc` 在讀取子行程輸出的執行緒之間共用。
pub struct TaskRun {
    paths: JobPaths,
    job: String,
    id: String,
    kind: TaskKind,
    manual: bool,
    started: String,
    log_rel: String,
    inner: Mutex<Inner>,
}

fn stamp_now() -> String {
    jiff::ZonedDateTime::now()
        .strftime(CLOCK_FORMAT)
        .to_string()
}

impl TaskRun {
    pub fn start(paths: &JobPaths, kind: TaskKind, manual: bool) -> Result<Arc<TaskRun>> {
        history::ensure_start(paths)?;
        let logs = paths.logs_dir();
        std::fs::create_dir_all(&logs)
            .with_context(|| format!("建立目錄 {} 失敗", logs.display()))?;
        let running_dir = paths.running_dir();
        std::fs::create_dir_all(&running_dir)
            .with_context(|| format!("建立目錄 {} 失敗", running_dir.display()))?;

        let now = jiff::ZonedDateTime::now();
        let base = format!("{}-{}", kind.as_str(), now.strftime(ID_TIME_FORMAT));
        // id 不得重複：log 被清理後檔名會空出來，但歷程裡還有同 id 的紀錄，
        // 且 running() 若剛好鎖到舊任務已被刪除的鎖檔，會把同 id 的新任務標記當殘留，記一筆異常中斷。
        // 歷程讀不到時不擋下任務：下面的 create_new 仍保證不與現存的 log 同名。
        let used: std::collections::HashSet<String> = history::load(paths)
            .map(|h| h.records.into_iter().map(|r| r.id).collect())
            .unwrap_or_default();
        let mut n = 1;
        let (id, log_file) = loop {
            let id = if n == 1 {
                base.clone()
            } else {
                format!("{base}-{n}")
            };
            if used.contains(&id) {
                n += 1;
                continue;
            }
            let path = logs.join(format!("{id}.log"));
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(f) => break (id, f),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
                Err(e) => return Err(e).with_context(|| format!("建立 {} 失敗", path.display())),
            }
        };
        let log_rel = format!("logs/{id}.log");
        let started = now.strftime(TIME_FORMAT).to_string();

        let lock_path = running_dir.join(format!("{id}.lock"));
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock_path)
            .with_context(|| format!("建立 {} 失敗", lock_path.display()))?;
        lock.try_lock()
            .map_err(|e| anyhow::anyhow!("鎖定 {} 失敗：{e}", lock_path.display()))?;

        let marker = RunningTask {
            id: id.clone(),
            kind,
            started: started.clone(),
            log: log_rel.clone(),
            manual,
        };
        let json_path = running_dir.join(format!("{id}.json"));
        // GUI 隨時會讀這個檔
        crate::paths::replace_text(
            &json_path,
            &serde_json::to_string(&marker).context("序列化執行中標記失敗")?,
        )?;

        let job = paths
            .dir()
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let task = Arc::new(TaskRun {
            paths: paths.clone(),
            job,
            id,
            kind,
            manual,
            started,
            log_rel,
            inner: Mutex::new(Inner {
                log: Some(log_file),
                lock: Some(lock),
                ..Inner::default()
            }),
        });
        task.line(&format!("開始{} {}", kind.label(), task.job));
        Ok(task)
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn log_path(&self) -> PathBuf {
        self.paths.dir().join(&self.log_rel)
    }

    pub fn log_rel(&self) -> &str {
        &self.log_rel
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 寫入失敗（磁碟滿、檔案被移走）只略過，不中斷任務。
    fn write_lines(&self, text: &str) {
        let mut inner = self.inner();
        let Some(f) = inner.log.as_mut() else { return };
        let stamp = stamp_now();
        let mut buf = String::new();
        if text.is_empty() {
            buf.push_str(&format!("{stamp} \n"));
        }
        for l in text.lines() {
            buf.push_str(&format!("{stamp} {l}\n"));
        }
        let _ = f.write_all(buf.as_bytes());
        let _ = f.flush();
    }

    /// Kurabak 自己的訊息，多行逐行寫。
    pub fn line(&self, text: &str) {
        self.write_lines(text);
    }

    /// rustic 子行程的一行。`--json-progress` 的進度行不寫入 log。
    pub fn rustic_line(&self, line: &str) {
        if crate::rustic::is_progress_line(line) {
            return;
        }
        self.collect_stats(line);
        self.write_lines(line);
    }

    fn collect_stats(&self, line: &str) {
        let mut added = None;
        let mut snapshot = None;
        if line.contains(r#""message_type":"summary""#) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(line.trim()) {
                added = v
                    .get("data_added_packed")
                    .and_then(|x| x.as_u64())
                    .map(format_bytes);
                snapshot = v
                    .get("snapshot_id")
                    .and_then(|x| x.as_str())
                    .map(|s| s.chars().take(8).collect::<String>());
            }
        } else {
            if let Some(i) = line.find("Added to the repo: ") {
                let rest = &line[i + "Added to the repo: ".len()..];
                let end = rest.find(" (").unwrap_or(rest.len());
                let s = rest[..end].trim();
                if !s.is_empty() {
                    added = Some(s.to_string());
                }
            }
            if let Some(end) = line.find(" successfully saved") {
                if let Some(i) = line[..end].rfind("snapshot ") {
                    let id = line[i + "snapshot ".len()..end].trim();
                    if !id.is_empty() && !id.contains(' ') {
                        snapshot = Some(id.to_string());
                    }
                }
            }
        }
        if added.is_some() || snapshot.is_some() {
            let mut inner = self.inner();
            if added.is_some() {
                inner.added = added;
            }
            if snapshot.is_some() {
                inner.snapshot = snapshot;
            }
        }
    }

    pub fn set_summary(&self, s: impl Into<String>) {
        self.inner().summary = Some(s.into());
    }

    pub fn set_retries(&self, n: u32) {
        self.inner().retries = Some(n);
    }

    /// 寫結尾行、附加歷程、移除執行中標記、清理舊 log。
    pub fn finish(&self, result: &anyhow::Result<()>) -> Result<TaskRecord> {
        let label = self.kind.label();
        let (res, error, reason) = match result {
            Ok(()) => (TaskResult::Ok, None, None),
            Err(e) => {
                let full = format!("{e:#}");
                let first = full.lines().next().unwrap_or("").to_string();
                // 錯誤內容只帶 rustic stderr 的最後幾行，認得出的訊息可能只在 log 前段
                let reason = crate::rustic::explain_error(e)
                    .or_else(|| {
                        let log = std::fs::read(self.log_path()).ok()?;
                        crate::rustic::explain_failure(&String::from_utf8_lossy(&log))
                    })
                    .map(str::to_string);
                let res = if crate::process::is_closed() || crate::process::is_aborted(e) {
                    TaskResult::Cancelled
                } else {
                    TaskResult::Failed
                };
                (res, Some(first), reason)
            }
        };
        match res {
            TaskResult::Ok => self.line(&format!("✔ {label}完成")),
            TaskResult::Cancelled => self.line(&format!("✘ {label}已中止")),
            TaskResult::Failed | TaskResult::Crashed => {
                let why = reason.as_deref().or(error.as_deref()).unwrap_or("");
                self.line(&format!("✘ {label}失敗：{why}"));
            }
        }

        let rec = {
            let inner = self.inner();
            TaskRecord {
                id: self.id.clone(),
                kind: self.kind,
                started: self.started.clone(),
                finished: jiff::ZonedDateTime::now().strftime(TIME_FORMAT).to_string(),
                result: res,
                reason,
                error,
                log: self.log_rel.clone(),
                manual: self.manual,
                added: inner.added.clone(),
                snapshot: inner.snapshot.clone(),
                summary: inner.summary.clone(),
                retries: inner.retries,
            }
        };
        let appended = history::append(&self.paths, &rec);

        // 不得在刪除 .json 之前放鎖：running() 取得鎖後讀到 .json 會當成殘留，記一筆異常中斷。
        let dir = self.paths.running_dir();
        let _ = std::fs::remove_file(dir.join(format!("{}.json", self.id)));
        {
            let mut inner = self.inner();
            inner.log = None;
            inner.lock = None;
        }
        let _ = std::fs::remove_file(dir.join(format!("{}.lock", self.id)));

        appended?;
        prune_logs(&self.paths)?;
        Ok(rec)
    }

    /// `info` 同時寫進 log 並轉給 `inner`；rustic 的輸出由 `Rustic` 直接寫進任務，
    /// 所以 `rustic_line` 只轉給 `inner`。
    pub fn reporter(self: &Arc<Self>, inner: Arc<dyn Reporter>) -> Arc<dyn Reporter> {
        Arc::new(TaskReporter {
            task: Arc::clone(self),
            inner,
        })
    }
}

struct TaskReporter {
    task: Arc<TaskRun>,
    inner: Arc<dyn Reporter>,
}

impl Reporter for TaskReporter {
    fn info(&self, text: &str) {
        self.task.line(text);
        self.inner.info(text);
    }

    fn rustic_line(&self, stream: Stream, line: &str) {
        self.inner.rustic_line(stream, line);
    }

    fn retry_wait(&self, at: jiff::civil::DateTime) {
        self.inner.retry_wait(at);
    }

    fn retry_start(&self) {
        self.inner.retry_start();
    }
}

/// 1024 進位，一位小數；小於 1 KiB 顯示位元組。
fn format_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    if n < 1024 {
        return format!("{n} B");
    }
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    format!("{v:.1} {}", UNITS[i])
}

/// 列出執行中的任務，順便回收殘留的標記（行程被殺而沒走到 `finish`）：
/// 附加一筆 `Crashed`、在 log 末尾寫「異常中斷」、刪掉標記。
pub fn running(paths: &JobPaths) -> Result<Vec<RunningTask>> {
    let dir = paths.running_dir();
    let entries = match std::fs::read_dir(&dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| format!("讀取 {} 失敗", dir.display())),
    };
    let mut live = Vec::new();
    for entry in entries {
        let entry = entry.with_context(|| format!("讀取 {} 失敗", dir.display()))?;
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Some(stem) = path.file_stem().map(|s| s.to_string_lossy().into_owned()) else {
            continue;
        };
        let lock_path = dir.join(format!("{stem}.lock"));
        let lock = match OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock_path)
        {
            Ok(f) => f,
            Err(_) => {
                // 鎖檔開不了（例如 Windows 上被持有者獨占）：視為還在跑。
                if let Some(t) = read_marker(&path) {
                    live.push(t);
                }
                continue;
            }
        };
        if lock.try_lock().is_err() {
            if let Some(t) = read_marker(&path) {
                live.push(t);
            }
            continue;
        }
        // 取得鎖：持有者已不存在。
        if let Some(t) = read_marker(&path) {
            // log 最後一次寫入最接近中斷的時間；.json 的修改時間是任務開始時間
            let log_path = paths.dir().join(&t.log);
            let finished = mtime_string(&log_path).unwrap_or_else(|| {
                mtime_string(&path)
                    .unwrap_or_else(|| jiff::ZonedDateTime::now().strftime(TIME_FORMAT).to_string())
            });
            let rec = TaskRecord {
                id: t.id.clone(),
                kind: t.kind,
                started: t.started.clone(),
                finished,
                result: TaskResult::Crashed,
                reason: None,
                error: None,
                log: t.log.clone(),
                manual: t.manual,
                added: None,
                snapshot: None,
                summary: None,
                retries: None,
            };
            history::append(paths, &rec)?;
            if let Ok(mut f) = OpenOptions::new()
                .append(true)
                .open(paths.dir().join(&t.log))
            {
                let _ = writeln!(f, "{} ✘ 異常中斷", stamp_now());
            }
        }
        let _ = std::fs::remove_file(&path);
        drop(lock);
        let _ = std::fs::remove_file(&lock_path);
    }
    live.sort_by(|a, b| a.started.cmp(&b.started).then_with(|| a.id.cmp(&b.id)));
    Ok(live)
}

/// 解析失敗回 `None`，呼叫端把該標記當殘留處理。
fn read_marker(path: &std::path::Path) -> Option<RunningTask> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

/// 檔案不存在或取不到修改時間回 `None`。
fn mtime_string(path: &std::path::Path) -> Option<String> {
    let t = std::fs::metadata(path).and_then(|m| m.modified()).ok()?;
    let zoned = jiff::Timestamp::try_from(t)
        .ok()?
        .to_zoned_datetime(jiff::tz::TimeZone::system());
    Some(zoned.strftime(TIME_FORMAT).to_string())
}

/// 檔名 `<kind>-<8 碼數字>-<6 碼數字>[-n].log` 拆成排序鍵 `(日期時間, n, 檔名)`。
fn parse_log_name(name: &str) -> Option<(String, u32, String)> {
    let stem = name.strip_suffix(".log")?;
    let mut parts = stem.split('-');
    let kind = parts.next()?;
    if ![
        TaskKind::Init,
        TaskKind::Backup,
        TaskKind::Maintain,
        TaskKind::Verify,
    ]
    .iter()
    .any(|k| k.as_str() == kind)
    {
        return None;
    }
    let date = parts.next()?;
    let time = parts.next()?;
    let digits = |s: &str, n: usize| s.len() == n && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(date, 8) || !digits(time, 6) {
        return None;
    }
    let n = match parts.next() {
        None => 1,
        Some(s) if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) => s.parse().ok()?,
        Some(_) => return None,
    };
    if parts.next().is_some() {
        return None;
    }
    Some((format!("{date}-{time}"), n, name.to_string()))
}

/// 只留最新 [`LOG_KEEP`] 個任務 log（執行中的任務一律不刪）。刪不掉的略過。
fn prune_logs(paths: &JobPaths) -> Result<()> {
    let dir = paths.logs_dir();
    let entries = match std::fs::read_dir(&dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e).with_context(|| format!("讀取 {} 失敗", dir.display())),
    };
    let live: Vec<String> = running(paths)?
        .into_iter()
        .filter_map(|t| t.log.rsplit('/').next().map(str::to_string))
        .collect();
    let mut logs: Vec<_> = entries
        .filter_map(|e| e.ok())
        .filter_map(|e| parse_log_name(&e.file_name().to_string_lossy()))
        .collect();
    logs.sort();
    let excess = logs.len().saturating_sub(LOG_KEEP);
    for (_, _, name) in logs.into_iter().take(excess) {
        if live.contains(&name) {
            continue;
        }
        let _ = std::fs::remove_file(dir.join(name));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use anyhow::anyhow;

    use super::*;
    use crate::history::{self, TaskResult};
    use crate::paths::Layout;

    fn job(dir: &tempfile::TempDir) -> JobPaths {
        let p = Layout::new(dir.path(), dir.path().join("cfg")).job("j");
        p.create_dirs().unwrap();
        p
    }

    fn read_log(p: &JobPaths, t: &TaskRun) -> String {
        std::fs::read_to_string(p.dir().join(t.log_rel())).unwrap()
    }

    /// 失敗代表任務 log 沒有時間前綴、混進了 JSON 進度行，或統計沒抓到。
    #[test]
    fn log_lines_are_stamped_and_progress_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let p = job(&dir);
        let t = TaskRun::start(&p, TaskKind::Backup, false).unwrap();
        t.line("檢查來源 D:\\：存在");
        t.rustic_line(r#"{"message_type":"status","percent_done":0.5}"#);
        t.rustic_line("[INFO] Added to the repo: 5.0 MiB (raw: 5.0 MiB)");
        t.rustic_line("[INFO] snapshot e7f49df1 successfully saved.");
        let rec = t.finish(&Ok(())).unwrap();
        assert_eq!(rec.added.as_deref(), Some("5.0 MiB"));
        assert_eq!(rec.snapshot.as_deref(), Some("e7f49df1"));
        assert_eq!(rec.result, TaskResult::Ok);
        let log = read_log(&p, &t);
        for l in log.lines() {
            let b = l.as_bytes();
            assert!(
                b.len() >= 9
                    && b[2] == b':'
                    && b[5] == b':'
                    && b[8] == b' '
                    && [0, 1, 3, 4, 6, 7].iter().all(|&i| b[i].is_ascii_digit()),
                "缺時間前綴：{l}"
            );
        }
        assert!(!log.contains(r#"message_type":"status"#));
        assert!(log.lines().next().unwrap().ends_with("開始備份 j"));
        assert!(log.lines().last().unwrap().ends_with("✔ 備份完成"));
    }

    /// 失敗代表 GUI 的 --json-progress 備份拿不到新增量與快照 id。
    #[test]
    fn summary_json_gives_stats() {
        let dir = tempfile::tempdir().unwrap();
        let p = job(&dir);
        let t = TaskRun::start(&p, TaskKind::Backup, true).unwrap();
        t.rustic_line(r#"{"message_type":"summary","data_added_packed":3147846,"snapshot_id":"0800f28ef79eb97aa22ba2a33517bac45c3a90eed0d8126b388d2ae274a5c4df"}"#);
        let rec = t.finish(&Ok(())).unwrap();
        assert_eq!(rec.added.as_deref(), Some("3.0 MiB"));
        assert_eq!(rec.snapshot.as_deref(), Some("0800f28e"));
        assert!(rec.manual);
    }

    /// 失敗代表失敗的任務在歷程裡沒有白話原因或錯誤第一行。
    #[test]
    fn failure_records_reason_and_first_line() {
        let dir = tempfile::tempdir().unwrap();
        let p = job(&dir);
        let t = TaskRun::start(&p, TaskKind::Backup, false).unwrap();
        let msg = "備份 失敗（exit code 1）。\nerror: token invalid_grant refresh failed";
        let rec = t.finish(&Err(anyhow!(msg))).unwrap();
        assert_eq!(rec.result, TaskResult::Failed);
        assert_eq!(rec.error.as_deref(), Some("備份 失敗（exit code 1）。"));
        assert_eq!(rec.reason.as_deref(), crate::rustic::explain_failure(msg));
        assert!(history::load(&p)
            .unwrap()
            .records
            .iter()
            .any(|r| r.id == rec.id));
    }

    /// 失敗代表使用者在 GUI 按「中止」的作業被記成失敗，會出現在「僅顯示失敗」並發失敗通知。
    #[test]
    fn aborted_task_is_recorded_as_cancelled() {
        let dir = tempfile::tempdir().unwrap();
        let p = job(&dir);
        let t = TaskRun::start(&p, TaskKind::Maintain, true).unwrap();
        let cancel = crate::process::Cancel::new();
        cancel.cancel();
        let err = cancel.ensure_open().unwrap_err().context("prune 失敗");
        let rec = t.finish(&Err(err)).unwrap();
        assert_eq!(rec.result, TaskResult::Cancelled);
        assert!(read_log(&p, &t).contains("✘ 維護已中止"));
    }

    /// 失敗代表執行中的任務在 GUI 看不到，或結束後還顯示執行中。
    #[test]
    fn running_lists_live_task_until_finish() {
        let dir = tempfile::tempdir().unwrap();
        let p = job(&dir);
        let t = TaskRun::start(&p, TaskKind::Maintain, false).unwrap();
        let r = running(&p).unwrap();
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].id, t.id());
        assert_eq!(r[0].kind, TaskKind::Maintain);
        t.finish(&Ok(())).unwrap();
        assert!(running(&p).unwrap().is_empty());
    }

    /// 失敗代表行程被殺後，任務永遠顯示執行中、或沒有留下「異常中斷」紀錄。
    #[test]
    fn stale_marker_becomes_crashed_record() {
        let dir = tempfile::tempdir().unwrap();
        let p = job(&dir);
        std::fs::create_dir_all(p.running_dir()).unwrap();
        let rt = RunningTask {
            id: "backup-20261101-030000".into(),
            kind: TaskKind::Backup,
            started: "2026-11-01 03:00:00".into(),
            log: "logs/backup-20261101-030000.log".into(),
            manual: false,
        };
        let json = p.running_dir().join(format!("{}.json", rt.id));
        let lock = p.running_dir().join(format!("{}.lock", rt.id));
        std::fs::write(&json, serde_json::to_string(&rt).unwrap()).unwrap();
        std::fs::write(&lock, "").unwrap();
        std::fs::write(p.dir().join(&rt.log), "03:00:00 開始備份 j\n").unwrap();

        assert!(running(&p).unwrap().is_empty());
        let h = history::load(&p).unwrap();
        assert_eq!(h.records.len(), 1);
        assert_eq!(h.records[0].id, rt.id);
        assert_eq!(h.records[0].result, TaskResult::Crashed);
        assert!(!json.exists() && !lock.exists());
        let log = std::fs::read_to_string(p.dir().join(&rt.log)).unwrap();
        assert!(log.lines().last().unwrap().ends_with("✘ 異常中斷"));

        assert!(running(&p).unwrap().is_empty());
        assert_eq!(history::load(&p).unwrap().records.len(), 1);
    }

    /// 失敗代表異常中斷的紀錄以任務開始時間當結束時間（耗時永遠顯示不到 1 分鐘）。
    #[test]
    fn crashed_record_finishes_at_log_mtime() {
        use std::time::{Duration, SystemTime};
        let dir = tempfile::tempdir().unwrap();
        let p = job(&dir);
        std::fs::create_dir_all(p.running_dir()).unwrap();
        let rt = RunningTask {
            id: "backup-20261101-030000".into(),
            kind: TaskKind::Backup,
            started: "2026-11-01 03:00:00".into(),
            log: "logs/backup-20261101-030000.log".into(),
            manual: false,
        };
        let json = p.running_dir().join(format!("{}.json", rt.id));
        std::fs::write(&json, serde_json::to_string(&rt).unwrap()).unwrap();
        std::fs::write(p.running_dir().join(format!("{}.lock", rt.id)), "").unwrap();
        let log = p.dir().join(&rt.log);
        std::fs::write(&log, "03:00:00 開始備份 j\n").unwrap();
        let base = SystemTime::now() - Duration::from_secs(86_400);
        let set = |path: &std::path::Path, t: SystemTime| {
            File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(t)
                .unwrap();
        };
        set(&json, base);
        set(&log, base + Duration::from_secs(2 * 3600));
        let expected = mtime_string(&log).unwrap();
        assert_ne!(expected, mtime_string(&json).unwrap());

        running(&p).unwrap();
        let h = history::load(&p).unwrap();
        assert_eq!(h.records[0].result, TaskResult::Crashed);
        assert_eq!(h.records[0].finished, expected);
    }

    /// 失敗代表錯誤內容裡沒有、只出現在 log 前段的可辨識訊息，歷程裡就沒有白話原因。
    #[test]
    fn reason_found_in_early_log_lines() {
        let dir = tempfile::tempdir().unwrap();
        let p = job(&dir);
        let t = TaskRun::start(&p, TaskKind::Backup, false).unwrap();
        t.rustic_line("[ERROR] oauth2: \"invalid_grant\" \"Token has been expired or revoked.\"");
        for i in 0..30 {
            t.rustic_line(&format!("[INFO] retry {i}"));
        }
        let msg = "備份 失敗（exit code 1）。\n[INFO] retry 29";
        assert_eq!(crate::rustic::explain_failure(msg), None);
        let rec = t.finish(&Err(anyhow!(msg))).unwrap();
        assert_eq!(
            rec.reason.as_deref(),
            crate::rustic::explain_failure("invalid_grant")
        );
        assert!(rec.reason.is_some());
    }

    /// 失敗代表歷程檔讀不到時（權限、損毀）連任務都建不起來，GUI 操作失敗也沒有 log 可看。
    #[test]
    fn start_survives_unreadable_history() {
        let dir = tempfile::tempdir().unwrap();
        let p = job(&dir);
        // 以目錄佔住歷程檔路徑，讀取必定失敗
        std::fs::create_dir_all(p.history_file()).unwrap();
        assert!(history::load(&p).is_err());
        let t = TaskRun::start(&p, TaskKind::Verify, false).unwrap();
        assert!(t.log_path().exists());
    }

    /// 失敗代表任務結束的瞬間被 running() 輪詢到時，正常結束的任務多出一筆「異常中斷」。
    #[test]
    fn polling_during_finish_never_records_crash() {
        let dir = tempfile::tempdir().unwrap();
        let p = job(&dir);
        let stop = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|s| {
            s.spawn(|| {
                while !stop.load(std::sync::atomic::Ordering::SeqCst) {
                    running(&p).unwrap();
                }
            });
            for i in 0..300 {
                let t = TaskRun::start(&p, TaskKind::Verify, false).unwrap();
                t.finish(&Ok(())).unwrap();
                if i % 100 == 0 {
                    std::thread::sleep(std::time::Duration::from_millis(1100));
                }
            }
            stop.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        let h = history::load(&p).unwrap();
        let bad: Vec<_> = h
            .records
            .iter()
            .filter(|r| r.result != TaskResult::Ok)
            .collect();
        let ids: Vec<&str> = h.records.iter().map(|r| r.id.as_str()).collect();
        let uniq = ids.iter().collect::<std::collections::HashSet<_>>().len();
        assert!(
            bad.is_empty(),
            "{:?} dup-ids={}",
            bad.iter().map(|r| &r.id).collect::<Vec<_>>(),
            ids.len() - uniq
        );
    }

    /// 失敗代表 log 無限累積，或清理時刪了執行中任務的 log。
    #[test]
    fn prune_keeps_newest_and_running() {
        let dir = tempfile::tempdir().unwrap();
        let p = job(&dir);
        for i in 0..52 {
            let day = 1 + i / 24;
            let name = format!("backup-202611{day:02}-{:02}0000.log", i % 24);
            std::fs::write(p.logs_dir().join(name), "x\n").unwrap();
        }
        std::fs::write(p.logs_dir().join("notes.txt"), "n").unwrap();
        let live = TaskRun::start(&p, TaskKind::Maintain, false).unwrap();
        let other = TaskRun::start(&p, TaskKind::Verify, false).unwrap();
        other.finish(&Ok(())).unwrap();

        let names: Vec<String> = std::fs::read_dir(p.logs_dir())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names.iter().filter(|n| n.ends_with(".log")).count(),
            LOG_KEEP
        );
        assert!(names.contains(&"notes.txt".to_string()));
        assert!(p.dir().join(live.log_rel()).exists());
        assert!(p.dir().join(other.log_rel()).exists());
        assert!(!names.contains(&"backup-20261101-000000.log".to_string()));
        live.finish(&Ok(())).unwrap();
    }
}
