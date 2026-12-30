//! 每個 job 的任務歷程檔 `state/history.jsonl`：一行一筆 [`TaskRecord`]。
//!
//! 寫入以 `state/history.lock` 的檔案鎖序列化。鎖放在獨立的檔案上，不放在資料檔上：
//! Windows 的 `LockFileEx` 是強制鎖，持鎖期間其他 handle 讀不到該檔內容，GUI 讀歷程會失敗。

use std::fs::OpenOptions;
use std::io::Write;

use anyhow::{Context, Result};
use jiff::Span;
use serde::{Deserialize, Serialize};

use crate::paths::JobPaths;

/// 歷程保留天數，超過的紀錄在下一次 [`append`] 時清掉。
pub const KEEP_DAYS: i64 = 365;

pub(crate) const TIME_FORMAT: &str = "%Y-%m-%d %H:%M:%S";

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum TaskKind {
    Init,
    Backup,
    Maintain,
    Verify,
}

impl TaskKind {
    pub fn as_str(self) -> &'static str {
        match self {
            TaskKind::Init => "init",
            TaskKind::Backup => "backup",
            TaskKind::Maintain => "maintain",
            TaskKind::Verify => "verify",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            TaskKind::Init => "init",
            TaskKind::Backup => "備份",
            TaskKind::Maintain => "維護",
            TaskKind::Verify => "驗證",
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum TaskResult {
    Ok,
    Failed,
    Cancelled,
    Crashed,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct TaskRecord {
    pub id: String,
    pub kind: TaskKind,
    /// `"%Y-%m-%d %H:%M:%S"`，本地時間。
    pub started: String,
    /// 格式同 `started`。
    pub finished: String,
    pub result: TaskResult,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    /// 相對 job 目錄、以 `/` 分隔的 log 路徑，例如 `logs/backup-20261109-030002.log`。
    pub log: String,
    #[serde(default)]
    pub manual: bool,
    #[serde(default)]
    pub added: Option<String>,
    #[serde(default)]
    pub snapshot: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
    /// 同一個任務內重試的次數；沒有重試時為 `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retries: Option<u32>,
}

#[derive(Debug, Default)]
pub struct History {
    /// 依檔案順序。
    pub records: Vec<TaskRecord>,
    /// 無法解析而略過的行數。
    pub bad_lines: usize,
}

/// 附加一筆紀錄。第一筆已超過 [`KEEP_DAYS`] 時，先把過期的整批清掉；清不掉就留到下一次，
/// 這筆照樣寫入。檔尾不是換行（斷電留下的半行）時先補一個換行，新紀錄才不會黏在那半行後面。
pub fn append(paths: &JobPaths, rec: &TaskRecord) -> Result<()> {
    std::fs::create_dir_all(paths.state_dir())
        .with_context(|| format!("建立目錄 {} 失敗", paths.state_dir().display()))?;
    let lock_path = paths.history_lock();
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .with_context(|| format!("開啟 {} 失敗", lock_path.display()))?;
    lock.lock()
        .with_context(|| format!("鎖定 {} 失敗", lock_path.display()))?;

    let file = paths.history_file();
    let _ = purge_expired(paths);

    let mut f = OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(&file)
        .with_context(|| format!("開啟 {} 失敗", file.display()))?;
    let mut line = String::new();
    if !ends_with_newline(&mut f).with_context(|| format!("讀取 {} 失敗", file.display()))? {
        line.push('\n');
    }
    line.push_str(&serde_json::to_string(rec).context("序列化任務紀錄失敗")?);
    line.push('\n');
    f.write_all(line.as_bytes())
        .with_context(|| format!("寫入 {} 失敗", file.display()))?;
    f.flush()
        .with_context(|| format!("寫入 {} 失敗", file.display()))?;
    Ok(())
}

/// 空檔案視為以換行結尾。
fn ends_with_newline(f: &mut std::fs::File) -> std::io::Result<bool> {
    use std::io::{Read, Seek, SeekFrom};
    if f.metadata()?.len() == 0 {
        return Ok(true);
    }
    f.seek(SeekFrom::End(-1))?;
    let mut last = [0u8; 1];
    f.read_exact(&mut last)?;
    Ok(last[0] == b'\n')
}

/// 呼叫端須持有 `history.lock`。
fn purge_expired(paths: &JobPaths) -> Result<()> {
    let file = paths.history_file();
    if !file.exists() {
        return Ok(());
    }
    let cutoff = cutoff_string()?;
    let hist = load(paths)?;
    let Some(first) = hist.records.first() else {
        return Ok(());
    };
    if first.finished.as_str() >= cutoff.as_str() {
        return Ok(());
    }
    let mut out = String::new();
    for r in hist
        .records
        .iter()
        .filter(|r| r.finished.as_str() >= cutoff.as_str())
    {
        out.push_str(&serde_json::to_string(r).context("序列化任務紀錄失敗")?);
        out.push('\n');
    }
    crate::paths::replace_text(&file, &out)
}

/// 「現在 − [`KEEP_DAYS`] 天」，格式與 `finished` 相同，可直接以字串比較先後。
fn cutoff_string() -> Result<String> {
    let t = jiff::ZonedDateTime::now()
        .checked_sub(Span::new().days(KEEP_DAYS))
        .context("計算歷程保留期限失敗")?;
    Ok(t.strftime(TIME_FORMAT).to_string())
}

/// 讀取全部紀錄；檔案不存在回空的 [`History`]，無法解析的行略過並計數。
pub fn load(paths: &JobPaths) -> Result<History> {
    let file = paths.history_file();
    let text = match std::fs::read_to_string(&file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(History::default()),
        Err(e) => return Err(e).with_context(|| format!("讀取 {} 失敗", file.display())),
    };
    let mut hist = History::default();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        match serde_json::from_str::<TaskRecord>(line) {
            Ok(r) => hist.records.push(r),
            Err(_) => hist.bad_lines += 1,
        }
    }
    Ok(hist)
}

/// 歷程起點：此日之前沒有歷程可查。第一次呼叫時寫入當下時間，之後都回傳同一個字串。
pub fn ensure_start(paths: &JobPaths) -> Result<String> {
    if let Some(s) = start(paths)? {
        return Ok(s);
    }
    std::fs::create_dir_all(paths.state_dir())
        .with_context(|| format!("建立目錄 {} 失敗", paths.state_dir().display()))?;
    let file = paths.history_start_file();
    let now = jiff::ZonedDateTime::now().strftime(TIME_FORMAT).to_string();
    // create_new：兩個行程同時初始化時，只有一個寫得進去，另一個讀回對方寫的值。
    match OpenOptions::new().write(true).create_new(true).open(&file) {
        Ok(mut f) => {
            f.write_all(now.as_bytes())
                .with_context(|| format!("寫入 {} 失敗", file.display()))?;
            Ok(now)
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(start(paths)?.unwrap_or(now)),
        Err(e) => Err(e).with_context(|| format!("建立 {} 失敗", file.display())),
    }
}

/// 歷程起點；尚未寫入回 `None`。
pub fn start(paths: &JobPaths) -> Result<Option<String>> {
    let file = paths.history_start_file();
    match std::fs::read_to_string(&file) {
        Ok(t) => Ok(Some(t.trim().to_string()).filter(|s| !s.is_empty())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("讀取 {} 失敗", file.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::Layout;

    fn rec(id: &str, finished: &str) -> TaskRecord {
        TaskRecord {
            id: id.into(),
            kind: TaskKind::Backup,
            started: finished.into(),
            finished: finished.into(),
            result: TaskResult::Ok,
            reason: None,
            error: None,
            log: format!("logs/{id}.log"),
            manual: false,
            added: None,
            snapshot: None,
            summary: None,
            retries: None,
        }
    }

    fn days_ago(n: i64) -> String {
        jiff::ZonedDateTime::now()
            .checked_sub(Span::new().days(n))
            .unwrap()
            .strftime(TIME_FORMAT)
            .to_string()
    }

    fn job(dir: &tempfile::TempDir) -> JobPaths {
        let p = Layout::new(dir.path(), dir.path().join("cfg")).job("j");
        p.create_dirs().unwrap();
        p
    }

    /// 失敗代表更新後讀不到更新前寫的歷程（沒有 retries 欄位）。
    #[test]
    fn history_without_retries_field_loads() {
        let dir = tempfile::tempdir().unwrap();
        let p = job(&dir);
        let mut v = serde_json::to_value(rec("a", &days_ago(0))).unwrap();
        v.as_object_mut().unwrap().remove("retries");
        std::fs::write(p.history_file(), format!("{v}\n")).unwrap();
        assert_eq!(load(&p).unwrap().records[0].retries, None);
    }

    /// 持有期間 history.jsonl 仍可附加，但無法以 rename 取代（清理會失敗）。
    #[cfg(windows)]
    fn block_replace(p: &JobPaths) -> std::fs::File {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_READ | FILE_SHARE_WRITE，不含 FILE_SHARE_DELETE：取代目標需要 DELETE 權限
        OpenOptions::new()
            .read(true)
            .share_mode(0x1 | 0x2)
            .open(p.history_file())
            .unwrap()
    }

    /// 持有期間 history.jsonl 仍可附加，但無法以 rename 取代（清理會失敗）。
    #[cfg(unix)]
    fn block_replace(p: &JobPaths) -> impl Drop {
        use std::os::unix::fs::PermissionsExt;
        struct ReadOnlyDir(std::path::PathBuf);
        impl Drop for ReadOnlyDir {
            fn drop(&mut self) {
                let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
            }
        }
        // 目錄唯讀後無法再建立鎖檔
        std::fs::write(p.history_lock(), "").unwrap();
        let dir = p.state_dir();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        ReadOnlyDir(dir)
    }

    /// 失敗代表兩個行程同時寫歷程時會互相覆蓋或交錯成壞行。
    #[test]
    fn concurrent_appends_stay_whole() {
        let dir = tempfile::tempdir().unwrap();
        let p = job(&dir);
        let now = days_ago(0);
        std::thread::scope(|s| {
            for who in ["a", "b"] {
                let (p, now) = (&p, &now);
                s.spawn(move || {
                    for i in 0..200 {
                        append(p, &rec(&format!("{who}-{i}"), now)).unwrap();
                    }
                });
            }
        });
        let h = load(&p).unwrap();
        assert_eq!(h.records.len(), 400);
        assert_eq!(h.bad_lines, 0);
        for who in ["a", "b"] {
            for i in 0..200 {
                let id = format!("{who}-{i}");
                assert!(h.records.iter().any(|r| r.id == id), "缺 {id}");
            }
        }
    }

    /// 失敗代表歷程檔有半行壞資料時整份讀不出來。
    #[test]
    fn bad_line_is_skipped_and_counted() {
        let dir = tempfile::tempdir().unwrap();
        let p = job(&dir);
        let now = days_ago(0);
        let good1 = serde_json::to_string(&rec("a", &now)).unwrap();
        let good2 = serde_json::to_string(&rec("b", &now)).unwrap();
        std::fs::write(
            p.history_file(),
            format!("{good1}\n{{\"id\":\"x\",\"kin\n{good2}\n"),
        )
        .unwrap();
        let h = load(&p).unwrap();
        assert_eq!(h.records.len(), 2);
        assert_eq!(h.bad_lines, 1);
    }

    /// 失敗代表超過一年的紀錄永遠不清，或清理時把一年內的也刪了。
    #[test]
    fn append_drops_records_older_than_keep_days() {
        let dir = tempfile::tempdir().unwrap();
        let p = job(&dir);
        let old = serde_json::to_string(&rec("old", &days_ago(400))).unwrap();
        let mid = serde_json::to_string(&rec("mid", &days_ago(10))).unwrap();
        std::fs::write(p.history_file(), format!("{old}\n{mid}\n")).unwrap();
        append(&p, &rec("new", &days_ago(0))).unwrap();
        let ids: Vec<_> = load(&p)
            .unwrap()
            .records
            .into_iter()
            .map(|r| r.id)
            .collect();
        assert_eq!(ids, ["mid", "new"]);
    }

    /// 失敗代表斷電留下半行後，下一筆紀錄黏在那半行後面一起變成壞行。
    #[test]
    fn append_after_torn_line_starts_new_line() {
        let dir = tempfile::tempdir().unwrap();
        let p = job(&dir);
        let good = serde_json::to_string(&rec("a", &days_ago(0))).unwrap();
        std::fs::write(p.history_file(), format!("{good}\n{{\"id\":\"torn\",\"ki")).unwrap();
        append(&p, &rec("b", &days_ago(0))).unwrap();
        let h = load(&p).unwrap();
        let ids: Vec<_> = h.records.into_iter().map(|r| r.id).collect();
        assert_eq!(ids, ["a", "b"]);
        assert_eq!(h.bad_lines, 1);
    }

    /// 失敗代表一年期清理失敗時，新的紀錄跟著遺失。
    #[test]
    fn purge_failure_still_appends() {
        let dir = tempfile::tempdir().unwrap();
        let p = job(&dir);
        let old = serde_json::to_string(&rec("old", &days_ago(400))).unwrap();
        std::fs::write(p.history_file(), format!("{old}\n")).unwrap();
        let block = block_replace(&p);
        append(&p, &rec("new", &days_ago(0))).unwrap();
        drop(block);
        let ids: Vec<_> = load(&p)
            .unwrap()
            .records
            .into_iter()
            .map(|r| r.id)
            .collect();
        assert_eq!(ids, ["old", "new"]);
    }

    /// 失敗代表歷程起點每次都被改寫（格子會把升級前的日子算成未執行）。
    #[test]
    fn ensure_start_is_written_once() {
        let dir = tempfile::tempdir().unwrap();
        let p = job(&dir);
        assert_eq!(start(&p).unwrap(), None);
        let first = ensure_start(&p).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1100));
        assert_eq!(ensure_start(&p).unwrap(), first);
        assert_eq!(start(&p).unwrap(), Some(first));
    }

    /// 失敗代表舊版的 TaskRecord 少了選填欄位就讀不進來。
    #[test]
    fn record_without_optional_fields_parses() {
        let dir = tempfile::tempdir().unwrap();
        let p = job(&dir);
        std::fs::write(
            p.history_file(),
            "{\"id\":\"backup-1\",\"kind\":\"backup\",\"started\":\"2026-11-09 03:00:02\",\"finished\":\"2026-11-09 03:05:00\",\"result\":\"ok\",\"log\":\"logs/backup-1.log\"}\n",
        )
        .unwrap();
        let h = load(&p).unwrap();
        assert_eq!(h.bad_lines, 0);
        assert_eq!(h.records.len(), 1);
        assert!(!h.records[0].manual);
        assert_eq!(h.records[0].added, None);
    }

    /// 失敗代表畫面上仍寫「verify」，或歷程檔與執行中標記使用的名稱被改掉。
    #[test]
    fn verify_is_labelled_in_chinese() {
        assert_eq!(TaskKind::Verify.label(), "驗證");
        assert_eq!(TaskKind::Verify.as_str(), "verify");
    }
}
