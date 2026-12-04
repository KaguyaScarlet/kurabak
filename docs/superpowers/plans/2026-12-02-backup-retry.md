# 備份自動重試 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 備份失敗後在同一個任務內自動重試 3 次、每次間隔 10 分鐘，重試成功不通知。

**Architecture:** 重試迴圈放在 core 的 `backup_with`（`src/verbs/run.rs`），包住 `backup_inner`，整個過程共用一個 `TaskRun`。等待由 `src/process.rs` 的可中止等待負責，以實際時鐘的截止時刻判斷。等待狀態經 `Reporter::retry_wait` 傳到 GUI，再轉成 `OpEvent::RetryWait`，顯示在執行中按鈕上。歷程紀錄新增 `retries` 欄位，供執行紀錄顯示。

**Tech Stack:** Rust、jiff（時間）、gpui-kit（GUI）、serde（歷程 JSON lines）

**Spec:** `docs/superpowers/specs/2026-12-02-backup-retry-design.md`

## Global Constraints

- 重試次數 3、間隔 10 分鐘，寫成常數，不做成設定。
- 只有備份重試；維護、verify、init 不變。
- 中止（`Cancel::cancel`）或程式關閉（`process::kill_all`）後不得再重試，且結果記為已中止。
- 10 分鐘以實際時鐘的截止時刻計算：睡眠醒來已過截止時刻就立即重試。
- 一次備份只有一筆歷程紀錄、一份任務 log。
- GUI 畫面文字一律書面語、引號用「」（CLAUDE.md「畫面文字」）。只寫進 log 的訊息不受此限。
- 改完程式碼跑 `cargo fmt --all`（CI 會跑 `cargo fmt --all --check`）。
- 註解遵守 `~/.claude/CLAUDE.md` 的註解規則；測試的 doc 寫「什麼情況下這個測試會失敗」。

## Review Focus

1. **等待期間按「中止」**：預期在約 1 秒內以「已中止」結束、不再重試、不發通知 → Task 1 的 `wait_until_returns_aborted_when_cancelled`、Task 2 的 `backup_stops_retrying_after_cancel`。
2. **第 2 次以後才成功**：預期歷程只有一筆 Ok、`retries = Some(n)`，`added` 取自成功那次 → Task 2 的 `backup_retries_in_one_task`（以失敗案例驗證一筆紀錄與次數；成功路徑要用真的 rustic，由 Windows 驗收）。
3. **電腦睡眠跨過截止時刻**：醒來後應立即重試，不補等 → Task 1 的 `wait_until_past_deadline_returns_immediately`。
4. **舊歷程檔沒有 `retries` 欄位**：必須照常讀取 → Task 2 的 `history_without_retries_field_loads`。
5. **等待結束、下一次嘗試開始後**：按鈕應從「等待重試」切回進度顯示，不能卡在等待文字 → Task 3 的 `progress_clears_retry_wait`。

---

### Task 1: 可中止的等待

**Files:**
- Modify: `src/process.rs`（`Cancel` 附近新增函式與測試）

**Interfaces:**
- Produces: `pub fn wait_until(deadline: jiff::Timestamp, cancel: Option<&Cancel>) -> anyhow::Result<()>`。截止時刻已到時回傳 `Ok(())`；`cancel` 已中止或全域已 `kill_all` 時回傳 `Aborted` 錯誤（`is_aborted` 為 true），錯誤訊息與 `ensure_open` 相同。

- [ ] **Step 1: 寫失敗的測試**（`src/process.rs` 的 tests 模組）

```rust
/// 失敗代表電腦睡眠跨過截止時刻後，醒來仍要再等一段時間才重試。
#[test]
fn wait_until_past_deadline_returns_immediately() {
    let start = std::time::Instant::now();
    let past = jiff::Timestamp::now() - jiff::SignedDuration::from_secs(60);
    assert!(wait_until(past, None).is_ok());
    assert!(start.elapsed() < std::time::Duration::from_millis(100));
}

/// 失敗代表等待重試期間按「中止」後，備份仍要等到截止時刻才結束，或結束時不是「已中止」。
#[test]
fn wait_until_returns_aborted_when_cancelled() {
    let cancel = Cancel::new();
    let c = cancel.clone();
    let t = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(200));
        c.cancel();
    });
    let start = std::time::Instant::now();
    let far = jiff::Timestamp::now() + jiff::SignedDuration::from_secs(600);
    let err = wait_until(far, Some(&cancel)).unwrap_err();
    assert!(is_aborted(&err));
    assert!(start.elapsed() < std::time::Duration::from_secs(3));
    t.join().unwrap();
}
```

- [ ] **Step 2: 執行，確認失敗**

Run: `cargo test -p kurabak-core wait_until`
Expected: 編譯失敗，`wait_until` 未定義。

- [ ] **Step 3: 實作 `wait_until`**

每次最多睡 1 秒（`std::thread::sleep`），醒來先檢查 `GLOBAL.ensure_open()` 與 `cancel.ensure_open()`，再比對 `jiff::Timestamp::now() >= deadline`。不用單調時鐘計算剩餘時間，因為截止時刻必須跟著實際時鐘（spec「等待期間」）。

- [ ] **Step 4: 執行，確認通過**

Run: `cargo test -p kurabak-core wait_until`
Expected: 2 passed

- [ ] **Step 5: Commit**

```bash
cargo fmt --all
git add src/process.rs
git commit -m "process：新增可中止、以實際時鐘計算的等待"
```

---

### Task 2: 備份重試迴圈與歷程欄位

**Files:**
- Modify: `src/history.rs`（`TaskRecord` 新增欄位）
- Modify: `src/task.rs`（`Inner`、`TaskRun::set_retries`、`finish` 寫入欄位）
- Modify: `src/report.rs`（`Reporter::retry_wait`）
- Modify: `src/verbs/run.rs`（`backup_with` 重試迴圈、常數、測試）
- Modify: 所有 `TaskRecord { ... }` 結構字面值（約 15 處，`grep -rn "TaskRecord {" src gui/src`）補上 `retries: None`

**Interfaces:**
- Consumes: Task 1 的 `process::wait_until`。
- Produces:
  - `TaskRecord.retries: Option<u32>`，`#[serde(default, skip_serializing_if = "Option::is_none")]`。沒有重試時為 `None`；有重試時為實際重試次數（1–3）。
  - `TaskRun::set_retries(&self, n: u32)`。
  - `Reporter::retry_wait(&self, at: jiff::civil::DateTime)`，預設為空實作（`{}`），現有的實作不需修改。`at` 是下一次嘗試的本地開始時刻。
  - `pub const BACKUP_RETRIES: u32 = 3;`、`pub const BACKUP_RETRY_DELAY: jiff::SignedDuration = jiff::SignedDuration::from_mins(10);`，放在 `src/verbs/run.rs`。
  - `backup_with` 簽章不變。內部改呼叫 `fn backup_attempts(layout, name, manual, cancel, r, retries: u32, delay: jiff::SignedDuration) -> Result<()>`，測試以 `delay = SignedDuration::ZERO` 呼叫。

- [ ] **Step 1: 寫失敗的測試**（`src/verbs/run.rs` 的 tests 模組，沿用 `layout_with_profile`）

```rust
/// 失敗代表重試讓一次備份在執行紀錄裡變成多筆，或紀錄上看不出重試了幾次。
#[test]
fn backup_retries_in_one_task() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("沒有這個來源");
    let layout =
        layout_with_profile(dir.path(), &format!("{:?}", missing.display().to_string()));
    let res = backup_attempts(&layout, "j", false, None, discard(), 3, SignedDuration::ZERO);
    assert!(res.is_err());
    let h = history::load(&layout.job("j")).unwrap();
    assert_eq!(h.records.len(), 1);
    let rec = &h.records[0];
    assert_eq!(rec.result, TaskResult::Failed);
    assert_eq!(rec.retries, Some(3));
    let log = std::fs::read_to_string(layout.job("j").resolve_log(&rec.log)).unwrap();
    assert!(log.contains("第 1 次嘗試失敗"));
    assert!(log.contains("── 第 4 次嘗試 ──"));
    assert!(!log.contains("── 第 5 次嘗試 ──"));
}

/// 失敗代表按了「中止」之後，備份仍在稍後自行重試，或結果不是「已中止」。
#[test]
fn backup_stops_retrying_after_cancel() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("沒有這個來源");
    let layout =
        layout_with_profile(dir.path(), &format!("{:?}", missing.display().to_string()));
    let cancel = Cancel::new();
    cancel.cancel();
    let res = backup_attempts(&layout, "j", false, Some(cancel), discard(), 3, SignedDuration::ZERO);
    assert!(res.is_err());
    let rec = &history::load(&layout.job("j")).unwrap().records[0];
    assert_eq!(rec.result, TaskResult::Cancelled);
    assert_eq!(rec.retries, None);
}
```

另在 `src/history.rs` 的 tests 模組加：

```rust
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
```

- [ ] **Step 2: 執行，確認失敗**

Run: `cargo test -p kurabak-core -- backup_ history_without_retries`
Expected: 編譯失敗，`backup_attempts`、`retries` 未定義。

- [ ] **Step 3: 實作**

- `TaskRecord` 加欄位；`TaskRun` 的 `Inner` 加 `retries: Option<u32>`，`finish` 寫入紀錄；補齊所有結構字面值。
- `Reporter` 加 `fn retry_wait(&self, _at: jiff::civil::DateTime) {}`；`TaskReporter` 轉給 `inner`。
- `backup_attempts`：`begin_task` 一次。每次嘗試前先 `ensure_open`（全域與 `cancel`），每次嘗試各用一個新的 `FailureSite` 並 `record_failure`。第 n 次（從 1 起算）嘗試失敗後，以下情況直接結束、不重試：已用完 `retries`、`process::is_aborted(&e)`、`process::is_closed()`、`cancel` 已中止。否則：
  1. 算出截止時刻 `deadline = Timestamp::now() + delay`。
  2. 在任務 log 寫一行：`第 {n} 次嘗試失敗：{why}。{delay 分鐘} 分鐘後重試（{HH:MM}）`。`why` 取 `rustic::explain_error(&e)`，沒有時取 `RunFailed::headline_of(&e)` 或錯誤第一行。
  3. 呼叫 `r.retry_wait(deadline 的本地 civil 時間)`。
  4. 呼叫 `process::wait_until(deadline, cancel.as_ref())`。若回傳錯誤，以該錯誤結束（記為已中止）。
  5. 寫一行 `── 第 {n+1} 次嘗試 ──`，接著進行下一次嘗試。
  
  有重試時，結束前呼叫 `task.set_retries(已重試次數)`，然後 `finish_task`。
- `backup_with` 改為以 `BACKUP_RETRIES`、`BACKUP_RETRY_DELAY` 呼叫 `backup_attempts`。

- [ ] **Step 4: 執行，確認通過**

Run: `cargo test --workspace`
Expected: 全部通過。既有的 `backup_records_precheck_failure` 改呼叫 `backup_attempts(..., 0, SignedDuration::ZERO)`，避免測試等 30 分鐘。

- [ ] **Step 5: Commit**

```bash
cargo fmt --all
git add -A src gui/src
git commit -m "備份失敗後在同一個任務內重試 3 次，每次間隔 10 分鐘"
```

---

### Task 3: GUI 顯示等待重試與重試次數

**Files:**
- Modify: `gui/src/ui/actions.rs`（`OpEvent::RetryWait`、`ChannelReporter::retry_wait`）
- Modify: `gui/src/ui/ops.rs`（`Running.retry_at`、`apply`）
- Modify: `gui/src/ui/overview.rs`（`backup_run_label`）與它的呼叫端 `gui/src/ui/job.rs`、`gui/src/ui/overview.rs`
- Modify: `gui/src/model/tasks.rs`（`TaskItem.retries`、`result_text`、`failure_text`）

**Interfaces:**
- Consumes: Task 2 的 `Reporter::retry_wait`、`TaskRecord.retries`。
- Produces:
  - `OpEvent::RetryWait(jiff::civil::DateTime)`。
  - `Running.retry_at: Option<DateTime>`（`pub`）：收到 `RetryWait` 時設定，收到 `Progress` 時清除。
  - `backup_run_label(progress: Option<BackupProgress>, retry_at: Option<DateTime>) -> (String, f32)`：`retry_at` 有值時回傳 `(format!("⟳ 等待重試 {HH:MM}"), 0.)`，否則維持原行為。執行中按鈕寬度固定（`RUN_BTN_W`），所以不用 spec 舉例的長句「等待重試：第 2 次嘗試將於 03:10 開始」，改用這個短句（計畫的決定）。
  - `TaskItem.retries: Option<u32>`。

- [ ] **Step 1: 寫失敗的測試**

`gui/src/ui/ops.rs` 的 tests 模組（沿用現有建立 `Ops` 與 `at` 的寫法）：

```rust
/// 失敗代表下一次嘗試開始後，按鈕仍停在「等待重試」，看不到進度。
#[::core::prelude::v1::test]
fn progress_clears_retry_wait() {
    let at = datetime(2026, 12, 2, 2, 0, 0, 0);
    let t = datetime(2026, 12, 2, 2, 10, 0, 0);
    let mut ops = Ops::default();
    ops.start("j", OpKind::Backup, at).unwrap();
    ops.apply("j", OpEvent::RetryWait(t), at);
    assert_eq!(ops.running.get("j").unwrap().retry_at, Some(t));
    let p = BackupProgress { percent: 1.0, bytes_done: 1, total_bytes: 100 };
    ops.apply("j", OpEvent::Progress(p), at);
    assert_eq!(ops.running.get("j").unwrap().retry_at, None);
}
```

`gui/src/ui/overview.rs` 的 tests 模組：

```rust
/// 失敗代表等待重試期間，按鈕顯示的不是下一次嘗試的時刻。
#[test]
fn run_label_shows_retry_time() {
    let t = jiff::civil::date(2026, 12, 2).at(3, 10, 0, 0);
    assert_eq!(backup_run_label(None, Some(t)), ("⟳ 等待重試 03:10".to_string(), 0.));
    assert_eq!(backup_run_label(None, None), ("⟳ 備份準備中…".to_string(), 0.));
}
```

`gui/src/model/tasks.rs` 的 `titles_and_results` 加上：

```rust
let mut retried = item("photos", TaskKind::Backup, TaskState::Ok, t);
retried.added = Some("412 MB".into());
retried.retries = Some(1);
assert_eq!(retried.result_text(), "412 MB（重試 1 次）");
retried.manual = true;
assert_eq!(retried.result_text(), "412 MB（手動，重試 1 次）");

let mut gave_up = item("photos", TaskKind::Backup, TaskState::Failed, t);
gave_up.reason = Some("Google Drive 儲存空間已滿".into());
gave_up.retries = Some(3);
assert_eq!(gave_up.result_text(), "Google Drive 儲存空間已滿（已重試 3 次）");
assert_eq!(gave_up.title(), "✘ photos 備份失敗：Google Drive 儲存空間已滿（已重試 3 次）");
```

- [ ] **Step 2: 執行，確認失敗**

Run: `cargo test -p kurabak -- retry titles_and_results run_label`
Expected: 編譯失敗。

- [ ] **Step 3: 實作**

- `ChannelReporter::retry_wait` 以 `try_send` 送出 `OpEvent::RetryWait(at)`。
- `OpsState::apply` 處理新事件。`launch_export` 的 match（`ops.rs` 約 398 行）把 `RetryWait` 歸到忽略的那一支。
- `backup_run_label` 的兩個呼叫端（`job.rs` 的 `ops_bar`、`overview.rs` 的執行中按鈕）一併傳入 `retry_at`。
- `TaskItem` 加 `retries`；`finished_item` 取自 `r.retries`，`running_item` 為 `None`。
- `result_text` 的成功分支：括號內依序放「手動」「重試 N 次」，以「，」連接，都沒有時不加括號。
- `failure_text` 在有 `retries` 時於原因後接 `（已重試 N 次）`；`title` 與 `result_text` 都經過它。
- 補齊所有 `TaskItem { ... }` 結構字面值（約 8 處）。

- [ ] **Step 4: 執行，確認通過**

Run: `cargo test --workspace && cargo clippy --workspace --all-targets`
Expected: 全部通過，clippy 沒有新的警告。

- [ ] **Step 5: Commit**

```bash
cargo fmt --all
git add -A gui/src
git commit -m "執行中按鈕顯示等待重試時刻，執行紀錄標示重試次數"
```

---

### Task 4: Windows 驗收（人工）

Windows 驗收需要使用者自行操作，不能自動完成。實作者在交接時列出以下步驟：

1. 暫時把某個 job 的備份來源改成不存在的路徑，手動按「立即備份」。預期：按鈕顯示「⟳ 等待重試 HH:MM」，任務 log 出現「第 1 次嘗試失敗」。
2. 在等待期間按「中止」。預期：約 1 秒內結束，執行紀錄只有一筆「已中止」，不發通知。
3. 再按一次「立即備份」，在等待期間把來源改回正確路徑。預期：下一次嘗試成功，執行紀錄顯示「…（手動，重試 1 次）」，不發通知。
