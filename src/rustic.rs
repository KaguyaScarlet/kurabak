//! 呼叫 `rustic.exe` 的封裝（DESIGN.md 決策 10）。
//!
//! 不直接用 `rustic_core`：保留 `rustic -P d-drive snapshots` 這條手動逃生口，
//! 而且 `rustic_core` 自述 API 仍在 early stage。

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::paths::{replace_text, write_text, JobPaths, Layout};
use crate::process;
use crate::profile::{Profile, SourcesMissing};
use crate::report::{self, Reporter, Stream};
use crate::task::TaskRun;

/// 內建模板的欄位在這個版本的 rustic 上驗證過（tests/templates.rs，DESIGN.md §13 防護 3）。
pub const MIN_RUSTIC_VERSION: &str = "0.11.4";

pub struct Rustic {
    exe: PathBuf,
    profile: PathBuf,
    paths: JobPaths,
    reporter: Arc<dyn Reporter>,
    task: Option<Arc<TaskRun>>,
    cancel: Option<process::Cancel>,
}

/// 一次子行程執行的結果。
#[derive(Debug)]
pub struct Run {
    pub status: std::process::ExitStatus,
    /// 子行程的 stderr 原文。進度輸出也在裡面 —— 有內容不代表失敗。
    pub stderr: String,
    pub stdout: String,
    /// 掛了任務時是任務 log；沒掛時只有 exit code 非 0 才有，指向 `state/` 底下存的 stderr 原文。
    pub log: Option<PathBuf>,
}

/// stdout 是原始位元組時的結果。
#[derive(Debug)]
pub struct RunBytes {
    pub status: std::process::ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: String,
    /// 同 [`Run::log`]。
    pub log: Option<PathBuf>,
}

impl Run {
    pub fn ok(&self) -> bool {
        self.status.success()
    }

    /// 以 exit code 判定成敗（DESIGN.md §13 防護 10）。
    pub fn require_success(&self, what: &str) -> Result<()> {
        if self.ok() {
            return Ok(());
        }
        let tail: Vec<&str> = self.stderr.lines().rev().take(12).collect();
        let tail: Vec<&str> = tail.into_iter().rev().collect();
        let where_ = match &self.log {
            Some(p) => format!("\n完整輸出：{}", p.display()),
            None => String::new(),
        };
        Err(RunFailed {
            headline: format!(
                "{what} 失敗（exit code {}）。",
                self.status.code().unwrap_or(-1)
            ),
            detail: format!("{}{where_}", tail.join("\n")),
        }
        .into())
    }
}

/// [`Run::require_success`] 的錯誤：第一行是摘要，其後是 stderr 尾巴與完整輸出的位置。
///
/// 任務 log 裡已有 rustic 的完整輸出，寫進 log 時只寫摘要（[`RunFailed::headline_of`]）。
#[derive(Debug)]
pub struct RunFailed {
    headline: String,
    detail: String,
}

impl std::fmt::Display for RunFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}\n{}", self.headline, self.detail)
    }
}

impl std::error::Error for RunFailed {}

impl RunFailed {
    /// `e` 由 [`RunFailed`] 造成時，回傳不含 stderr 尾巴的錯誤全文（外層的 context 仍保留）。
    pub fn headline_of(e: &anyhow::Error) -> Option<String> {
        let mut parts = Vec::new();
        for c in e.chain() {
            if let Some(rf) = c.downcast_ref::<RunFailed>() {
                parts.push(rf.headline.clone());
                // 與 anyhow 的 `{:#}` 相同的分隔字串
                return Some(parts.join(": "));
            }
            parts.push(c.to_string());
        }
        None
    }
}

/// rustic 執行檔無法啟動。
#[derive(Debug)]
pub struct SpawnFailed {
    exe: PathBuf,
    source: std::io::Error,
}

impl std::fmt::Display for SpawnFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "啟動 {} 失敗。請安裝 rustic，或於設定頁的「rustic 執行檔」指定位置。",
            self.exe.display()
        )
    }
}

impl std::error::Error for SpawnFailed {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

impl Rustic {
    pub fn new(layout: &Layout, name: &str) -> Self {
        Self {
            exe: crate::tools::rustic_exe(),
            profile: layout.rustic_profile(name),
            paths: layout.job(name),
            reporter: report::discard(),
            task: None,
            cancel: None,
        }
    }

    /// `c` 中止後，進行中的 rustic 被結束、之後的呼叫一律回傳 [`process::Aborted`]。
    pub fn with_cancel(mut self, c: Option<process::Cancel>) -> Self {
        self.cancel = c;
        self
    }

    /// 程式正在結束或這個作業已中止時回傳 [`process::Aborted`]。
    fn ensure_open(&self) -> Result<()> {
        process::ensure_open()?;
        match &self.cancel {
            Some(c) => c.ensure_open(),
            None => Ok(()),
        }
    }

    /// rustic 的每一行輸出寫進 `t` 的 log，不另存 `state/` 底下的 log。
    pub fn with_task(mut self, t: Arc<TaskRun>) -> Self {
        self.task = Some(t);
        self
    }

    /// 即時轉發的 rustic 輸出改送到 `r`。
    pub fn with_reporter(mut self, r: Arc<dyn Reporter>) -> Self {
        self.reporter = r;
        self
    }

    pub fn profile_path(&self) -> &Path {
        &self.profile
    }

    /// 給人看的完整指令列（`<exe> -P <profile> <args>`），引數不加引號。
    pub fn command_line(&self, args: &[&str]) -> String {
        format!(
            "{} -P {} {}",
            self.exe.display(),
            self.profile.display(),
            args.join(" ")
        )
    }

    /// `-P` 指到不存在的檔案時，rustic 只在 `Warn` 等級記一行
    /// `using no config file, none of these exist: ...` 然後帶著預設值繼續跑
    /// （DESIGN.md §3.1）。排程裡打錯一個字的症狀因此是「看起來有跑但行為完全不對」。
    /// 每個動詞在呼叫 rustic 前都必須先過這一關。
    ///
    /// 同時擋掉 `RCLONE_LOG_FILE`（見 [`Profile::check_rclone_log_file`]）：GUI 排程器
    /// 對每個 job 同時只跑一個作業（`ui/scheduler.rs`、`can_start`），卡住的那一次會讓
    /// 之後的排程一直停在 `排程等待中`。
    pub fn check_profile(&self) -> Result<()> {
        if !self.profile.is_file() {
            bail!(
                "rustic 設定檔 {} 不存在。\n\
                 rustic 不會因此報錯，它會帶著預設值繼續跑，備份到完全不同的地方。\n\
                 該檔案於新增任務時建立，可能已被移動或改名。",
                self.profile.display()
            );
        }
        Profile::load(&self.profile)?.check_rclone_log_file()
    }

    /// 執行一個 rustic 子命令，把 stderr 即時轉發給使用者，同時原文落地：掛了任務就進任務 log，否則只在失敗時存到 `state\`。
    pub fn run(&self, verb: &str, args: &[&str]) -> Result<Run> {
        self.check_profile()?;
        self.spawn(verb, args, true)
    }

    /// 執行並擷取 stdout，不轉發（供 `--json` 這類查詢用）。
    pub fn capture(&self, verb: &str, args: &[&str]) -> Result<Run> {
        self.check_profile()?;
        self.spawn(verb, args, false)
    }

    /// 擷取原始位元組的 stdout（`dump` 出來的是檔案內容，不是文字）。
    pub fn capture_bytes(&self, verb: &str, args: &[&str]) -> Result<RunBytes> {
        self.check_profile()?;
        self.ensure_open()?;
        let mut child = process::command(&self.exe)
            .arg("-P")
            .arg(&self.profile)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("執行 {} 失敗", self.exe.display()))?;
        let guard = process::register(&child, self.cancel.as_ref());
        let stdout_handle = read_all(child.stdout.take().expect("已要求 piped"));
        let stderr_handle = read_all(child.stderr.take().expect("已要求 piped"));
        let status = child
            .wait()
            .with_context(|| format!("執行 {} 失敗", self.exe.display()))?;
        // 必須在 join 之前：見 ChildGuard。
        drop(guard);
        let stdout = stdout_handle.join().unwrap_or_default();
        let stderr = stderr_handle.join().unwrap_or_default();
        let stderr = String::from_utf8_lossy(&stderr).into_owned();
        let log = match &self.task {
            Some(t) => {
                for l in stderr.lines() {
                    t.rustic_line(l);
                }
                Some(t.log_path())
            }
            None if !status.success() => self.write_log(verb, &stderr).ok(),
            None => None,
        };
        // 被中止的結果不能當成 rustic 自己的失敗：verify 會把它報成「不在最新快照裡」
        // 然後去 dump 下一個檔案。
        self.ensure_open()?;
        Ok(RunBytes {
            status,
            stdout,
            stderr,
            log,
        })
    }

    /// `stream_to_terminal` 同時控制 stdout 與 stderr 的即時轉發：備份要看得到進度，
    /// 查詢類指令則只要拿到結果。兩股輸出無論如何都會被收集起來。
    fn spawn(&self, verb: &str, args: &[&str], stream_to_terminal: bool) -> Result<Run> {
        self.ensure_open()?;
        let mut cmd = process::command(&self.exe);
        cmd.arg("-P").arg(&self.profile).args(args);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = cmd.spawn().map_err(|source| SpawnFailed {
            exe: self.exe.clone(),
            source,
        })?;
        let guard = process::register(&child, self.cancel.as_ref());

        let stderr_handle = {
            let stderr = child.stderr.take().expect("已要求 piped");
            let reporter = self.reporter.clone();
            let task = self.task.clone();
            std::thread::spawn(move || {
                let mut collected = String::new();
                let reader = BufReader::new(stderr);
                for line in reader.lines() {
                    let Ok(line) = line else { break };
                    if stream_to_terminal {
                        reporter.rustic_line(Stream::Stderr, &line);
                    }
                    if let Some(t) = &task {
                        t.rustic_line(&line);
                    }
                    if !is_progress_line(&line) {
                        collected.push_str(&line);
                        collected.push('\n');
                    }
                }
                collected
            })
        };

        let stdout_handle = {
            let stdout = child.stdout.take().expect("已要求 piped");
            let reporter = self.reporter.clone();
            let task = self.task.clone();
            std::thread::spawn(move || {
                let mut collected = String::new();
                let reader = BufReader::new(stdout);
                for line in reader.lines() {
                    let Ok(line) = line else { break };
                    if stream_to_terminal {
                        reporter.rustic_line(Stream::Stdout, &line);
                    }
                    if let Some(t) = &task {
                        t.rustic_line(&line);
                    }
                    if !is_progress_line(&line) {
                        collected.push_str(&line);
                        collected.push('\n');
                    }
                }
                collected
            })
        };

        let status = child.wait().context("等待 rustic 結束失敗")?;
        // wait 回傳後 pid 就可能被系統重用；登記留到 join 之後，kill_all 會殺到無關的行程。
        // 也必須在 join 之前：見 ChildGuard。
        drop(guard);
        let stderr = stderr_handle.join().unwrap_or_default();
        let stdout = stdout_handle.join().unwrap_or_default();

        let log = match &self.task {
            Some(t) => Some(t.log_path()),
            None if !status.success() => self.write_log(verb, &stderr).ok(),
            None => None,
        };
        // 同 capture_bytes：被中止的結果改成錯誤回傳。
        self.ensure_open()?;
        Ok(Run {
            status,
            stderr,
            stdout,
            log,
        })
    }

    fn write_log(&self, verb: &str, stderr: &str) -> Result<PathBuf> {
        let dir = self.paths.state_dir();
        std::fs::create_dir_all(&dir)?;
        let path = dir.join(format!("{verb}-{}.log", timestamp_for_filename()));
        write_text(&path, stderr)?;
        Ok(path)
    }

    /// `rustic --version` 的輸出，例如 `rustic 0.11.4`。
    pub fn version(&self) -> Result<String> {
        self.ensure_open()?;
        query_version(&self.exe)?.ok_or_else(|| anyhow!("找不到 {}", self.exe.display()))
    }

    /// 版本低於 [`MIN_RUSTIC_VERSION`] 或查不到版本時的警告文字；版本正常則為 `None`
    /// （DESIGN.md §13 防護 3）。
    ///
    /// 只警告不中止：版本字串的形式由 rustic 決定，比對失敗不該讓備份停擺。
    pub fn version_warning(&self) -> Option<String> {
        let min = MIN_RUSTIC_VERSION;
        let found = match self.version() {
            Ok(v) => v,
            Err(e) => return Some(format!("⚠ 無法取得 rustic 版本：{e:#}")),
        };
        version_lt(&found, min).then(|| {
            format!(
                "⚠ rustic {found} 低於內建模板驗證過的 {min}。\n\
                 rustic 的設定檔是 deny_unknown_fields，舊版不認得新選項會直接啟動失敗。"
            )
        })
    }
}

fn read_all(mut r: impl Read + Send + 'static) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = r.read_to_end(&mut buf);
        buf
    })
}

/// 本機的 rustic 版本（以 [`crate::tools::rustic_exe`] 尋找），例如 `0.11.4`；找不到執行檔時為 `None`。
pub fn installed_version() -> Result<Option<String>> {
    process::ensure_open()?;
    query_version(&crate::tools::rustic_exe())
}

/// 版本低於 [`MIN_RUSTIC_VERSION`]。看不懂的版本字串不算過舊。
pub fn below_minimum(found: &str) -> bool {
    version_lt(found, MIN_RUSTIC_VERSION)
}

/// `exe --version` 輸出的第二個欄位；執行檔不存在時為 `None`。
fn query_version(exe: &Path) -> Result<Option<String>> {
    let out = match process::command(exe).arg("--version").output() {
        Ok(out) => out,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(e).with_context(|| format!("執行 {} --version 失敗", exe.display()));
        }
    };
    let text = String::from_utf8_lossy(&out.stdout);
    text.split_whitespace()
        .nth(1)
        .map(|v| Some(v.to_string()))
        .ok_or_else(|| anyhow!("看不懂 rustic --version 的輸出：{text:?}"))
}

/// 純數字比較，看不懂的部分一律當成「不低於」，寧可不警告也不要誤報。
fn version_lt(found: &str, min: &str) -> bool {
    let parse = |s: &str| -> Vec<u32> {
        s.split(['.', '-', '+'])
            .map_while(|p| p.parse::<u32>().ok())
            .collect()
    };
    let (a, b) = (parse(found), parse(min));
    if a.is_empty() || b.is_empty() {
        return false;
    }
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (
            a.get(i).copied().unwrap_or(0),
            b.get(i).copied().unwrap_or(0),
        );
        if x != y {
            return x < y;
        }
    }
    false
}

// 以下各組字串全部是小寫，比對前 stderr 要先轉小寫。
/// repo 密碼錯誤。rustic 0.11.4 印的是錯誤碼 C002 的說明，不含 `wrong password`。
const WRONG_PASSWORD: &[&str] = &[
    "wrong password",
    "no suitable key found for the given password",
];
/// rclone 找不到設定檔裡的 remote。
const REMOTE_MISSING: &[&str] = &[
    "didn't find section in config file",
    "couldn't find section in config file",
];
/// Google Drive 授權失效。
const AUTH: &[&str] = &["access_denied", "invalid_grant"];
/// Google Drive 儲存空間已滿。必須在 [`UPLOAD_REJECTED`] 之前比對：`storagequotaexceeded` 含有 `quotaexceeded`。
const STORAGE_FULL: &[&str] = &[
    "storagequotaexceeded",
    "the user's drive storage quota has been exceeded",
];
/// Google Drive 拒絕上傳。`userRateLimitExceeded` 同時用於每日 750 GB 上傳上限與每使用者請求速率超限，
/// rclone 的 `--drive-stop-on-upload-limit` 只憑訊息文字區分兩者（rclone `backend/drive/drive.go` 的
/// `shouldRetry`），因此訊息不得斷定是哪一種。`ratelimitexceeded` 涵蓋 `userratelimitexceeded`。
const UPLOAD_REJECTED: &[&str] = &["ratelimitexceeded", "dailylimitexceeded", "quotaexceeded"];

fn contains_any(lower: &str, markers: &[&str]) -> bool {
    markers.iter().any(|m| lower.contains(m))
}

/// `--json-progress` 的進度行。備份期間每秒一行，只即時轉發，不收集進 [`Run`]、不寫進任務 log。
pub fn is_progress_line(line: &str) -> bool {
    line.contains(r#"{"message_type":"status""#)
}

/// 把錯誤翻成一句白話：本工具自己的錯誤依型別辨認，其餘交給 [`explain_failure`]
/// 比對錯誤全文裡 rustic、rclone 的輸出。
pub fn explain_error(e: &anyhow::Error) -> Option<&'static str> {
    for c in e.chain() {
        if c.is::<SourcesMissing>() {
            return Some("備份來源不存在（請確認磁碟已連接）");
        }
        if let Some(s) = c.downcast_ref::<SpawnFailed>() {
            if s.source.kind() == std::io::ErrorKind::NotFound {
                return Some("找不到 rustic：請安裝 rustic，或於設定頁的「rustic 執行檔」指定位置");
            }
        }
    }
    explain_failure(&format!("{e:#}"))
}

/// 把 rustic、rclone 的輸出翻成一句白話；認不出來時回傳 `None`，由呼叫端顯示 [`first_error_line`]。
pub fn explain_failure(stderr: &str) -> Option<&'static str> {
    let lower = stderr.to_lowercase();
    if lower.contains("rclone version")
        && (lower.contains("no such file") || lower.contains("cannot find"))
    {
        return Some("找不到 rclone：請安裝 rclone，或於設定頁的「rclone 執行檔」指定位置");
    }
    if contains_any(&lower, WRONG_PASSWORD) {
        return Some("repo 密碼錯誤");
    }
    if lower.contains("no repository config file found") {
        return Some("找不到 repository（路徑錯誤或尚未執行 init）");
    }
    if contains_any(&lower, REMOTE_MISSING) {
        return Some("rclone remote 名稱不存在");
    }
    if contains_any(&lower, AUTH) {
        return Some("Google Drive 授權已失效，請執行 rclone config reconnect");
    }
    if let Some(reason) = explain_failed_requests(&lower) {
        return Some(reason);
    }
    if cfg!(target_os = "macos") && lower.contains("operation not permitted") {
        return Some("macOS 隱私權限阻擋讀取：請於設定頁授予完整磁碟取用權限");
    }
    None
}

/// 配額、空間這類單一請求被拒的錯誤，只認 rustic 最終放棄的請求：rustic 與 rclone 都會重試，
/// log 前段被拒的請求可能稍後已成功，與這次失敗無關。找不到最終失敗的請求時不歸因。
fn explain_failed_requests(lower: &str) -> Option<&'static str> {
    let ids = failed_request_ids(lower);
    let related: Vec<&str> = lower
        .lines()
        .filter(|l| ids.iter().any(|id| l.contains(id)))
        .collect();
    if related.iter().any(|l| contains_any(l, STORAGE_FULL)) {
        return Some("Google Drive 儲存空間已滿");
    }
    if related.iter().any(|l| contains_any(l, UPLOAD_REJECTED)) {
        return Some(
            "Google Drive 拒絕上傳：可能已達帳號每日 750 GB 上傳上限，或 client_id 的請求配額已用盡",
        );
    }
    None
}

/// rustic 最終放棄的請求，取 URL 最後一段（檔案 id，rclone 的 log 以此指稱同一個檔案）。
/// rustic 0.11.4 重試時印 `Error ... for url (...) at 1s, retrying`，放棄時的錯誤沒有 `retrying`。
fn failed_request_ids(lower: &str) -> Vec<&str> {
    lower
        .lines()
        .filter(|l| !l.contains("retrying"))
        .filter_map(|l| {
            let url = l.split_once("for url (")?.1;
            let url = &url[..url.find(')')?];
            url.rsplit('/').next().filter(|id| !id.is_empty())
        })
        .collect()
}

/// stderr 裡第一個 `error:` 之後的同一行內容（去掉 ANSI 色碼）；沒有就回傳最後一個非空行。
pub fn first_error_line(stderr: &str) -> Option<String> {
    let clean = strip_ansi(stderr);
    if let Some(i) = clean.find("error:") {
        let rest = clean[i + "error:".len()..]
            .lines()
            .next()
            .unwrap_or("")
            .trim();
        if !rest.is_empty() {
            return Some(rest.to_string());
        }
    }
    clean
        .lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty())
        .map(str::to_string)
}

/// 去掉 `ESC [ ... 字母` 形式的 CSI 序列。
pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' && chars.peek() == Some(&'[') {
            chars.next();
            for n in chars.by_ref() {
                if n.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// 本工具自己的執行紀錄，供 `list` 顯示每個 job 的最近狀態。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Status {
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub last: std::collections::BTreeMap<String, RunRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct RunRecord {
    pub finished: String,
    pub exit_code: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// `error` 的白話說明（[`explain_error`]）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl Status {
    fn path(paths: &JobPaths) -> PathBuf {
        paths.state_dir().join("status.toml")
    }

    pub fn load(paths: &JobPaths) -> Self {
        std::fs::read_to_string(Self::path(paths))
            .ok()
            .and_then(|t| toml::from_str(&t).ok())
            .unwrap_or_default()
    }

    /// 檔案不存在回 `Ok(None)`；讀不了或解析失敗回 `Err`（訊息含路徑）。
    pub fn try_load(paths: &JobPaths) -> Result<Option<Self>> {
        let path = Self::path(paths);
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).with_context(|| format!("讀取 {} 失敗", path.display())),
        };
        toml::from_str(&text)
            .map(Some)
            .with_context(|| format!("解析 {} 失敗", path.display()))
    }

    pub fn record(paths: &JobPaths, verb: &str, run: &Run) -> Result<()> {
        Self::store(
            paths,
            verb,
            RunRecord {
                finished: now_string(),
                exit_code: run.status.code().unwrap_or(-1),
                log: run.log.as_ref().map(|p| relative_log(paths, p)),
                error: None,
                reason: None,
            },
        )
    }

    /// 記錄 rustic 執行前就失敗的一次執行，只保留訊息第一行。
    pub fn record_error(paths: &JobPaths, verb: &str, e: &anyhow::Error) -> Result<()> {
        let message = format!("{e:#}");
        Self::store(
            paths,
            verb,
            RunRecord {
                finished: now_string(),
                exit_code: -1,
                log: None,
                error: Some(message.lines().next().unwrap_or_default().to_string()),
                reason: explain_error(e).map(str::to_string),
            },
        )
    }

    /// 記錄一次沒有 rustic `Run` 的成功執行（如 verify）。
    pub fn record_ok(paths: &JobPaths, verb: &str) -> Result<()> {
        Self::record_ok_forgetting(paths, verb, &[])
    }

    /// 同 [`Self::record_ok`]，並在同一次寫入裡刪掉 `forget` 的紀錄。
    pub fn record_ok_forgetting(paths: &JobPaths, verb: &str, forget: &[&str]) -> Result<()> {
        let mut status = Self::load(paths);
        status.last.retain(|k, _| !forget.contains(&k.as_str()));
        status.last.insert(
            verb.to_string(),
            RunRecord {
                finished: now_string(),
                exit_code: 0,
                log: None,
                error: None,
                reason: None,
            },
        );
        Self::save(paths, &status)
    }

    /// 刪掉 `keys` 的紀錄；都不存在時不寫檔。
    pub fn forget(paths: &JobPaths, keys: &[&str]) -> Result<()> {
        let mut status = Self::load(paths);
        let before = status.last.len();
        status.last.retain(|k, _| !keys.contains(&k.as_str()));
        if status.last.len() == before {
            return Ok(());
        }
        Self::save(paths, &status)
    }

    fn store(paths: &JobPaths, verb: &str, record: RunRecord) -> Result<()> {
        let mut status = Self::load(paths);
        status.last.insert(verb.to_string(), record);
        Self::save(paths, &status)
    }

    fn save(paths: &JobPaths, status: &Status) -> Result<()> {
        std::fs::create_dir_all(paths.state_dir())?;
        let text = toml::to_string_pretty(&status)?;
        // GUI 會在任何時刻讀這個檔
        replace_text(&Self::path(paths), &text)
    }
}

/// 相對 job 目錄、以 `/` 分隔的 log 路徑；不在 job 目錄底下的退回只存檔名。
fn relative_log(paths: &JobPaths, log: &Path) -> String {
    match log.strip_prefix(paths.dir()) {
        Ok(rel) => rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/"),
        Err(_) => log
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
    }
}

pub fn now_string() -> String {
    jiff::ZonedDateTime::now()
        .strftime("%Y-%m-%d %H:%M:%S")
        .to_string()
}

fn timestamp_for_filename() -> String {
    jiff::ZonedDateTime::now()
        .strftime("%Y%m%d-%H%M%S")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::TaskKind;
    use crate::task::TaskRun;
    use crate::test_support::{job_fixture, FakeRustic};

    /// 失敗代表只有檔名的舊紀錄（log 在 `state/`）解析到錯的位置，開不到舊 log。
    #[test]
    fn resolve_log_handles_old_and_new_records() {
        let layout = Layout::new("/r", "/r/cfg");
        let paths = layout.job("j");
        assert_eq!(
            paths.resolve_log("backup-1.log"),
            paths.state_dir().join("backup-1.log")
        );
        assert_eq!(
            paths.resolve_log("logs/backup-1.log"),
            paths.dir().join("logs").join("backup-1.log")
        );
    }

    /// 失敗代表作業中止後還會啟動下一個 rustic（例如 prune 被中止後又跑 check）。
    #[test]
    fn cancelled_rustic_refuses_to_start() {
        let _fake = FakeRustic::new(&[], &[], 0);
        let (_dir, layout) = job_fixture("j");
        let cancel = process::Cancel::new();
        cancel.cancel();
        let rustic = Rustic::new(&layout, "j").with_cancel(Some(cancel));
        assert!(process::is_aborted(
            &rustic.run("check", &["check"]).unwrap_err()
        ));
        assert!(process::is_aborted(
            &rustic.capture_bytes("dump", &["dump"]).unwrap_err()
        ));
    }

    /// 失敗代表備份的進度行被收集進 stderr（長時間備份時記憶體隨時間無限增長），
    /// 或其他行（略過檔案的警告）跟著被丟掉。
    #[test]
    fn progress_lines_are_not_collected() {
        let status = r#"{"message_type":"status","percent_done":0.5}"#;
        let warn = "[WARN] ignoring error for a.txt: permission denied";
        let _fake = FakeRustic::new(&[], &[status, warn, status], 0);
        let (_dir, layout) = job_fixture("j");
        let run = Rustic::new(&layout, "j").run("backup", &[]).unwrap();
        assert_eq!(run.stderr, format!("{warn}\n"));
    }

    /// 失敗代表任務的 rustic 輸出沒有進任務 log，或又在 state/ 多寫了一份零碎 log。
    #[test]
    fn task_attached_run_writes_into_task_log_only() {
        let _fake = FakeRustic::new(&["hello out"], &["[ERROR] boom"], 1);
        let (_dir, layout) = job_fixture("j");
        let paths = layout.job("j");
        let task = TaskRun::start(&paths, TaskKind::Backup, true).unwrap();
        let run = Rustic::new(&layout, "j")
            .with_task(task.clone())
            .run("backup", &[])
            .unwrap();
        assert!(!run.ok());
        assert_eq!(run.log, Some(task.log_path()));
        let text = std::fs::read_to_string(task.log_path()).unwrap();
        assert!(text.contains("[ERROR] boom"), "{text}");
        assert!(text.contains("hello out"), "{text}");
        let leftovers: Vec<_> = std::fs::read_dir(paths.state_dir())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("backup-") && n.ends_with(".log"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        let bytes = Rustic::new(&layout, "j")
            .with_task(task.clone())
            .capture_bytes("dump", &[])
            .unwrap();
        assert_eq!(bytes.log, Some(task.log_path()));
    }

    /// 失敗代表 GUI 每次查詢成功都留下一個 log 檔。
    #[test]
    fn query_without_task_logs_only_on_failure() {
        let (_dir, layout) = job_fixture("j");
        let paths = layout.job("j");
        let logs = || -> Vec<String> {
            std::fs::read_dir(paths.state_dir())
                .map(|rd| {
                    rd.map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                        .filter(|n| n.ends_with(".log"))
                        .collect()
                })
                .unwrap_or_default()
        };
        {
            let _fake = FakeRustic::new(&["[]"], &[], 0);
            let run = Rustic::new(&layout, "j").capture("snapshots", &[]).unwrap();
            assert!(run.ok());
            assert!(run.log.is_none());
            assert!(logs().is_empty());
        }
        {
            let _fake = FakeRustic::new(&[], &["[ERROR] boom"], 1);
            let run = Rustic::new(&layout, "j").capture("snapshots", &[]).unwrap();
            let log = run.log.expect("失敗要留 log");
            assert_eq!(logs().len(), 1);
            assert!(log
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("snapshots-"));
            assert!(std::fs::read_to_string(log)
                .unwrap()
                .contains("[ERROR] boom"));
        }
    }

    /// 失敗代表壞掉的 status.toml 被當成「還沒跑過」，總覽不會顯示狀態檔讀取失敗。
    #[test]
    fn try_load_distinguishes_missing_and_broken() {
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout::new(dir.path(), dir.path().join("cfg"));
        let paths = layout.job("j");
        assert!(Status::try_load(&paths).unwrap().is_none());
        std::fs::create_dir_all(paths.state_dir()).unwrap();
        std::fs::write(paths.state_dir().join("status.toml"), "not = [valid").unwrap();
        assert!(Status::try_load(&paths).is_err());
    }

    /// 失敗代表 rustic 沒跑起來的失敗沒有記進 status.toml，或沒有 error 欄位的舊檔讀不進來。
    #[test]
    fn record_error_keeps_first_line_and_old_files_still_parse() {
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout::new(dir.path(), dir.path().join("cfg"));
        let paths = layout.job("j");
        Status::record_error(
            &paths,
            "backup",
            &SourcesMissing(vec!["D:\\".into()]).into(),
        )
        .unwrap();
        let s = Status::try_load(&paths).unwrap().unwrap();
        let r = &s.last["backup"];
        assert_eq!(r.exit_code, -1);
        assert_eq!(r.error.as_deref(), Some("以下來源路徑不存在：\"D:\\\\\""));
        assert_eq!(
            r.reason.as_deref(),
            Some("備份來源不存在（請確認磁碟已連接）")
        );
        let old = "[last.backup]\nfinished = \"2026-11-01 03:00:00\"\nexit-code = 0\n";
        let parsed: Status = toml::from_str(old).unwrap();
        assert!(parsed.last["backup"].error.is_none());
    }

    /// 失敗代表寫入後留下暫存檔，或第二次寫入（目標已存在）沒有蓋掉舊內容。
    #[test]
    fn store_replaces_status_without_leaving_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout::new(dir.path(), dir.path().join("cfg"));
        let paths = layout.job("j");
        Status::record_error(&paths, "backup", &anyhow!("第一次")).unwrap();
        Status::record_ok(&paths, "backup").unwrap();
        let s = Status::try_load(&paths).unwrap().unwrap();
        assert_eq!(s.last["backup"].exit_code, 0);
        let names: Vec<_> = std::fs::read_dir(paths.state_dir())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from("status.toml")]);
    }

    #[test]
    fn version_comparison() {
        assert!(version_lt("0.11.0", "0.11.4"));
        assert!(version_lt("0.9.9", "0.11.4"));
        assert!(!version_lt("0.11.4", "0.11.4"));
        assert!(!version_lt("0.12.0", "0.11.4"));
        assert!(!version_lt("1.0.0", "0.11.4"));
        // 看不懂的版本字串不該觸發警告。
        assert!(!version_lt("nightly", "0.11.4"));
    }

    /// 失敗代表找不到 rustic 被當成錯誤而非「未安裝」，或版本欄位取錯。
    #[test]
    fn installed_version_reports_missing_and_version() {
        {
            let _fake = FakeRustic::missing();
            assert_eq!(installed_version().unwrap(), None);
        }
        let _fake = FakeRustic::new(&["rustic 0.11.4"], &[], 0);
        assert_eq!(installed_version().unwrap().as_deref(), Some("0.11.4"));
    }

    /// 失敗代表本工具自己的錯誤包了外層 context 後就認不出來，或執行檔存在卻無法啟動
    /// （例如沒有執行權限）也被說成找不到 rustic。
    #[test]
    fn explain_error_by_type() {
        let missing: anyhow::Error = SourcesMissing(vec!["D:\\".into()]).into();
        assert_eq!(
            explain_error(&missing.context("備份前檢查")),
            Some("備份來源不存在（請確認磁碟已連接）")
        );
        let spawn = |kind| -> anyhow::Error {
            SpawnFailed {
                exe: "rustic".into(),
                source: std::io::Error::from(kind),
            }
            .into()
        };
        assert!(explain_error(&spawn(std::io::ErrorKind::NotFound))
            .unwrap()
            .starts_with("找不到 rustic"));
        assert_eq!(
            explain_error(&spawn(std::io::ErrorKind::PermissionDenied)),
            None
        );
        assert_eq!(
            explain_error(&anyhow!("Fatal: wrong password").context("讀取快照")),
            Some("repo 密碼錯誤")
        );
    }

    /// 失敗代表 macOS 上來源整個無法讀取時，使用者看不到要授予完整磁碟取用權限。
    #[cfg(target_os = "macos")]
    #[test]
    fn explains_operation_not_permitted_on_macos() {
        assert_eq!(
            explain_failure("error: /Users/u/Documents: Operation not permitted (os error 1)"),
            Some("macOS 隱私權限阻擋讀取：請於設定頁授予完整磁碟取用權限")
        );
    }

    /// 失敗代表使用者看到的是 rustic 的原文而不是一句話。
    #[test]
    fn explain_known_failures() {
        let rclone = "Experienced an error while running `rclone version` command.\nCaused by:\nNo such file or directory (os error 2)";
        assert_eq!(
            explain_failure(rclone),
            Some("找不到 rclone：請安裝 rclone，或於設定頁的「rclone 執行檔」指定位置")
        );
        assert_eq!(
            explain_failure("error: wrong password"),
            Some("repo 密碼錯誤")
        );
        assert_eq!(
            explain_failure(
                "error: `rustic_core` experienced an error related to `credentials handling`.\n\n\
                 The password that has been entered, seems to be incorrect. \
                 No suitable key found for the given password. \
                 Please check your password and try again."
            ),
            Some("repo 密碼錯誤")
        );
        assert_eq!(
            explain_failure("oauth2: \"invalid_grant\""),
            Some("Google Drive 授權已失效，請執行 rclone config reconnect")
        );
        assert_eq!(explain_failure("something new"), None);
        // 本工具自己的訊息不靠文字辨認
        assert_eq!(explain_failure("以下來源路徑不存在：\"D:\\\\\""), None);
        assert_eq!(
            first_error_line("[INFO] x\n\u{1b}[31merror:\u{1b}[0m boom\nmore").as_deref(),
            Some("boom")
        );
    }

    /// 取自 rustic 0.11.4 + rclone 1.70.2 的備份 log：rclone 拒絕上傳快照檔，rustic 重試後放棄。
    const REJECTED_LOG: &str = "\
[INFO] rclone output: 2026/11/30 02:00:18 ERROR : Google drive root 'kaguya/rustic/test': Received upload limit error: googleapi: Error 403: User rate limit exceeded., userRateLimitExceeded
[INFO] rclone output: 2026/11/30 02:00:18 ERROR : snapshots/81ae0dac: Post request rcat error: googleapi: Error 403: User rate limit exceeded., userRateLimitExceeded
[WARN] Error HTTP status server error (500 Internal Server Error) for url (http://127.0.0.1:64238/snapshots/81ae0dac) at 1s, retrying
[INFO] rclone output: 2026/11/30 02:00:54 ERROR : snapshots/81ae0dac: Post request rcat error: googleapi: Error 403: User rate limit exceeded., userRateLimitExceeded
[ERROR] error backing up D:\\abyss: `rustic_core` experienced an error related to `the backend`.
Caused by:
HTTP status server error (500 Internal Server Error) for url (http://127.0.0.1:64238/snapshots/81ae0dac)
error: Not all snapshots were generated successfully!";

    /// 失敗代表 rustic 放棄的請求被 Drive 拒絕時，使用者看不到配額或空間的白話原因。
    #[test]
    fn explain_rejected_request() {
        assert_eq!(
            explain_failure(REJECTED_LOG),
            Some(
                "Google Drive 拒絕上傳：可能已達帳號每日 750 GB 上傳上限，或 client_id 的請求配額已用盡"
            )
        );
        let full = REJECTED_LOG.replace(
            "User rate limit exceeded., userRateLimitExceeded",
            "The user's Drive storage quota has been exceeded., storageQuotaExceeded",
        );
        assert_eq!(explain_failure(&full), Some("Google Drive 儲存空間已滿"));
    }

    /// 失敗代表 macOS 的略過檔案警告（Operation not permitted）蓋過了 Drive 配額原因，
    /// 把上傳被拒的失敗誤報成隱私權限問題。
    #[cfg(target_os = "macos")]
    #[test]
    fn failed_request_wins_over_operation_not_permitted() {
        let log = format!(
            "[WARN] /Users/u/Library/Mail: Operation not permitted (os error 1)\n{REJECTED_LOG}"
        );
        assert_eq!(
            explain_failure(&log),
            Some(
                "Google Drive 拒絕上傳：可能已達帳號每日 750 GB 上傳上限，或 client_id 的請求配額已用盡"
            )
        );
    }

    /// 失敗代表重試後已成功的請求曾被拒，就把其他原因造成的失敗說成配額問題。
    #[test]
    fn rejected_request_that_recovered_is_not_the_reason() {
        let recovered = "\
[INFO] rclone output: ERROR : data/ab/ab12cd: Post request rcat error: googleapi: Error 403: User rate limit exceeded., userRateLimitExceeded
[WARN] Error HTTP status server error (500 Internal Server Error) for url (http://127.0.0.1:64238/data/ab12cd) at 1s, retrying
[ERROR] error backing up D:\\abyss: `rustic_core` experienced an error related to `the backend`.
Caused by:
HTTP status server error (500 Internal Server Error) for url (http://127.0.0.1:64238/snapshots/81ae0dac)
error: Not all snapshots were generated successfully!";
        assert_eq!(explain_failure(recovered), None);
        // 沒有 rustic 放棄的請求，無從歸因
        assert_eq!(explain_failure("googleapi: Error 403: quotaExceeded"), None);
    }
}
