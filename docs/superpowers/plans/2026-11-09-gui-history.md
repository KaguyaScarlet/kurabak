# GUI 備份歷程與任務頁 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 每個任務一個即時寫入的 log 與一筆歷程紀錄；GUI 改成「總覽（30 天格子）→ job 頁 → 任務頁（列表＋log）」，並把畫面用字改成書面語。

**Architecture:** lib 新增 `history`（歷程檔讀寫）與 `task`（一次任務的 log、執行中標記、收尾）兩個模組，`Rustic` 可掛上一個任務，把每行輸出寫進任務 log；各動詞在開始時建立任務、結束時收尾，所以排程（CLI）與 GUI 跑的任務都進同一份歷程。GUI 新增純資料的 `model/overview.rs`、`model/tasks.rs`，畫面拆成 `ui/overview.rs`、`ui/job.rs`、`ui/tasks.rs`，操作狀態改由 Shell 持有的共用 entity 管理。

**Tech Stack:** Rust（lib edition 2021、GUI edition 2024）、GPUI + gpui-kit 0.9（`gpui_kit::base::SelectableText`）、jiff 0.2、serde_json、std 的檔案鎖（`File::lock`／`try_lock`，Rust 1.89 起）。

**Spec:** `docs/superpowers/specs/2026-11-09-gui-history-design.md`（以下稱「設計」）；任務 log 的細節在 `docs/superpowers/specs/2026-11-09-task-logs-decision.md`；畫面以 `docs/superpowers/specs/2026-11-09-gui-history-prototype.html` 為準（瀏覽器開啟，資料是假的）。

## Global Constraints

- 畫面用字一律正式、精簡的書面語，不用口語；實際字句以草圖與設計 §5、§6.5 為準。
- CLI 不加指令；CLI 的終端機輸出逐位元組不變，唯一例外是設計 §6.5 列出的 `explain_failure` 字句。
- 「所有功能正常，異常時也顯示 error」：讀檔、解析、啟動子行程的任何失敗都要顯示在畫面上，不得留白或靜默。
- 任務種類：`init`、`seed`、`backup`、`maintain`、`verify`；GUI 的查詢（快照、ls、repoinfo、空間用量）不是任務。
- 任務 log：`jobs/<job>/logs/<kind>-<YYYYMMDD-HHMMSS>.log`；每行前綴 `HH:MM:SS `；不寫 `{"message_type":"status"` 開頭的進度行；每個 job 保留最近 50 個。
- 歷程保留 365 天；逾期判斷沿用 `job::OVERDUE_GRACE_HOURS`（2 小時）。
- 同一個 job 的備份（含 seed）與維護不得同時執行。
- Rust 版本：lib 與 GUI 的 `rust-version` 都改為 `"1.89"`（用 std 檔案鎖）。
- GUI 測試用 `#[::core::prelude::v1::test]`（gpui 的 `test` 巨集會遮蔽內建的）。
- 這台 Mac 的 shell 若找不到 `cargo`，用 `~/.cargo/bin/cargo`。
- CI 在 windows-latest 上跑 `cargo test --workspace`：用假 rustic 的測試要在兩個平台都能跑（`cfg(windows)` 產生 `.cmd`，其他平台產生可執行的 sh 腳本，經 `RUSTIC_HELPER_RUSTIC_EXE` 指定；環境變數是行程共用的，這類測試要序列化或改成把 exe 路徑傳進 `Rustic`）。
- 註解規則見 `~/.claude/CLAUDE.md`「註解撰寫規則」：只寫讀者能驗證的事，不寫已不存在的設計。

## Review Focus

1. 排程的 CLI 與 GUI 同時對同一個 job 寫歷程 → 兩筆都完整、檔案沒有交錯的壞行（Task 1 `concurrent_appends_stay_whole`）。
2. 任務跑到一半行程被殺（當機、工作管理員結束）→ 之後讀取時顯示「異常中斷」一次，不會永遠「執行中」（Task 2 `stale_marker_becomes_crashed_record`）。
3. 剛升級：歷程是空的、`status.toml` 有成功紀錄 → 上次成功備份照常顯示，歷程起點之前畫「無紀錄」而不是「未執行」（Task 6 `fresh_upgrade_uses_status_and_no_false_missed`）。
4. log 被保留上限清掉或打不開 → 任務頁寫出原因而不是空白；清理時不刪執行中任務的 log（Task 2 `prune_keeps_newest_and_running`、Task 7 `missing_log_says_pruned`）。
5. 歷程檔有半行壞資料 → 跳過那一行、計數，其餘照常（Task 1 `bad_line_is_skipped_and_counted`）；`every N days` 排程在手動補跑後從補跑時間往後推（Task 6 `every_n_days_chains_from_last_run`）。

---

## 檔案結構

| 檔案 | 責任 |
|---|---|
| `src/history.rs`（新） | `TaskKind`、`TaskResult`、`TaskRecord`；歷程檔附加、讀取、365 天清理；歷程起點 |
| `src/task.rs`（新） | `TaskRun`：建立任務 log 與執行中標記、逐行寫入、統計解析、收尾；`running()` 列出執行中並回收殘留標記；log 保留 50 個 |
| `src/process.rs` | 新增 `is_closed()` |
| `src/paths.rs` | `JobPaths::resolve_log`、`history_file` 等路徑 |
| `src/rustic.rs` | `Rustic::with_task`；無任務時只在失敗寫單次 log；`Status` 的 log 欄位改存相對 job 目錄的路徑；`explain_failure` 改字 |
| `src/verbs/run.rs` | 五個動詞建立與收尾任務；`BackupOpts`、`maintain_with`；`verify_with` 加 `manual` |
| `src/profile.rs`、`src/verbs/doctor.rs`、`templates/*/rustic.toml` | 模板拿掉 `log-file`；`doctor` 提醒 |
| `gui/src/model/overview.rs`（新） | 總覽每列的資料：30 天格子、上次成功、維護狀態、異常判斷 |
| `gui/src/model/tasks.rs`（新） | 任務列表項目、日期分組、log 讀取、錯誤行判斷、複製內容 |
| `gui/src/ui/ops.rs`（新，取代 `actions.rs` 的狀態部分） | 共用的操作狀態 entity、啟動規則 |
| `gui/src/ui/overview.rs`（新，取代 `home.rs`） | 總覽畫面 |
| `gui/src/ui/tasks.rs`、`gui/src/ui/log_view.rs`（新） | 任務頁與 log 檢視器 |
| `gui/src/ui/job.rs`（新） | job 頁 |
| `gui/src/main.rs` | Shell 的畫面切換 |

---

### Task 1: 歷程檔（`src/history.rs`）

**Files:**
- Create: `src/history.rs`
- Modify: `src/lib.rs`（`pub mod history;`）、`src/paths.rs`、`Cargo.toml`、`gui/Cargo.toml`（`rust-version = "1.89"`）

**Interfaces:**
- Produces:
  - `pub enum TaskKind { Init, Seed, Backup, Maintain, Verify }`，serde 以 `"init" | "seed" | "backup" | "maintain" | "verify"` 序列化；`fn as_str(self) -> &'static str`（同上字串）、`fn label(self) -> &'static str`（`"init"`、`"seed"`、`"備份"`、`"維護"`、`"verify"`）
  - `pub enum TaskResult { Ok, Failed, Cancelled, Crashed }`，serde kebab-case
  - `pub struct TaskRecord { pub id: String, pub kind: TaskKind, pub started: String, pub finished: String, pub result: TaskResult, pub reason: Option<String>, pub error: Option<String>, pub log: String, pub manual: bool, pub added: Option<String>, pub snapshot: Option<String>, pub summary: Option<String> }`（`Serialize, Deserialize, Debug, Clone, PartialEq`；`Option` 與 `manual` 都 `#[serde(default)]`；時間格式 `"%Y-%m-%d %H:%M:%S"`；`log` 是相對 job 目錄、以 `/` 分隔的路徑，例如 `"logs/backup-20261109-030002.log"`）
  - `pub struct History { pub records: Vec<TaskRecord>, pub bad_lines: usize }`（`records` 依檔案順序）
  - `pub fn append(paths: &JobPaths, rec: &TaskRecord) -> Result<()>`
  - `pub fn load(paths: &JobPaths) -> Result<History>`（檔案不存在回空的 `History`）
  - `pub fn ensure_start(paths: &JobPaths) -> Result<String>`、`pub fn start(paths: &JobPaths) -> Result<Option<String>>`
  - `pub const KEEP_DAYS: i64 = 365;`
  - `JobPaths::history_file()` → `state/history.jsonl`；`history_lock()` → `state/history.lock`；`history_start_file()` → `state/history-start`；`running_dir()` → `state/running`

- [ ] **Step 1: 寫失敗的測試**（`src/history.rs` 的 `#[cfg(test)]`，用 `tempfile` 建 `Layout`）

```rust
/// 失敗代表兩個行程同時寫歷程時會互相覆蓋或交錯成壞行。
#[test]
fn concurrent_appends_stay_whole() {
    // 兩個執行緒各 append 200 筆（不同 id），之後 load：
    // records.len() == 400、bad_lines == 0、兩組 id 都齊全
}

/// 失敗代表歷程檔有半行壞資料時整份讀不出來。
#[test]
fn bad_line_is_skipped_and_counted() {
    // 檔案內容：合法一行 + "{\"id\":\"x\",\"kin" + 合法一行
    // load → records.len() == 2、bad_lines == 1
}

/// 失敗代表超過一年的紀錄永遠不清，或清理時把一年內的也刪了。
#[test]
fn append_drops_records_older_than_keep_days() {
    // 先寫一筆 finished = 現在 - 400 天、一筆 = 現在 - 10 天，再 append 一筆新的
    // load → 只剩後兩筆
}

/// 失敗代表歷程起點每次都被改寫（格子會把升級前的日子算成未執行）。
#[test]
fn ensure_start_is_written_once() {
    // ensure_start 兩次回傳同一個字串；start() == Some(那個字串)
}

/// 失敗代表舊版的 TaskRecord 少了選填欄位就讀不進來。
#[test]
fn record_without_optional_fields_parses() {
    // {"id":"backup-1","kind":"backup","started":"…","finished":"…","result":"ok","log":"logs/backup-1.log"}
    // → manual == false、added == None
}
```

- [ ] **Step 2: 執行確認失敗**

Run: `cargo test -p rustic-helper history::`
Expected: 編譯失敗（模組不存在）

- [ ] **Step 3: 實作 `src/history.rs` 與 `paths.rs` 的四個路徑方法**

`append` 先對 `history.lock` 取 `File::lock()`（阻塞），在鎖內：若檔案第一筆的 `finished` 早於現在 − `KEEP_DAYS` 天，讀全檔、濾掉過期的、寫暫存檔再 rename；最後以 append 模式寫入「一行 JSON + `\n`」並 `flush`。整行用一次 `write_all`。
不得把資料寫在被鎖的同一個檔案上：Windows 的 `LockFileEx` 是強制鎖，持鎖期間其他 handle 讀不到該檔內容，GUI 會讀歷程失敗。

- [ ] **Step 4: 執行確認通過**

Run: `cargo test -p rustic-helper history::`
Expected: 5 passed

- [ ] **Step 5: Commit**

```bash
git add src/history.rs src/lib.rs src/paths.rs Cargo.toml gui/Cargo.toml
git commit -m "history：每個 job 的任務歷程檔（附加、讀取、一年清理、歷程起點）"
```

---

### Task 2: 一次任務（`src/task.rs`）

**Files:**
- Create: `src/task.rs`
- Modify: `src/lib.rs`、`src/process.rs`

**Interfaces:**
- Consumes: Task 1 全部。
- Produces:
  - `pub fn process::is_closed() -> bool`（`kill_all` 之後為 true）
  - `pub struct RunningTask { pub id: String, pub kind: TaskKind, pub started: String, pub log: String, pub manual: bool }`（serde）
  - `pub struct TaskRun`；`impl TaskRun`:
    - `pub fn start(paths: &JobPaths, kind: TaskKind, manual: bool) -> Result<Arc<TaskRun>>`
    - `pub fn id(&self) -> &str`、`pub fn log_path(&self) -> PathBuf`、`pub fn log_rel(&self) -> &str`
    - `pub fn line(&self, text: &str)`：rustic-helper 自己的訊息，多行逐行寫
    - `pub fn rustic_line(&self, line: &str)`：rustic 子行程的一行
    - `pub fn set_summary(&self, s: impl Into<String>)`
    - `pub fn finish(&self, result: &anyhow::Result<()>) -> Result<TaskRecord>`
    - `pub fn reporter(self: &Arc<Self>, inner: Arc<dyn Reporter>) -> Arc<dyn Reporter>`
  - `pub fn running(paths: &JobPaths) -> Result<Vec<RunningTask>>`
  - `pub const LOG_KEEP: usize = 50;`

規則（實作與測試都要符合）：
- `start`：呼叫 `history::ensure_start`；id = `<kind>-<YYYYMMDD-HHMMSS>`，同名 log 已存在就加 `-2`、`-3`…；建立 log 檔並寫第一行 `開始<label> <job>`；在 `running_dir` 寫 `<id>.json`（`RunningTask`），並開 `<id>.lock`、取 `try_lock` 後**持有到 `finish`**（鎖檔與內容檔分開，原因同 Task 1 Step 3）。
- 每行寫入格式 `HH:MM:SS <內容>`，寫完 flush，讓 GUI 能即時讀到。寫入失敗不得 panic、不得中斷任務（只略過）。
- `rustic_line` 略過含 `{"message_type":"status"` 的行；從下列內容取統計，取不到就留 `None`：
  - `Added to the repo: 5.0 MiB (raw: 5.0 MiB)` → `added = "5.0 MiB"`
  - `snapshot e7f49df1 successfully saved.` → `snapshot = "e7f49df1"`
  - `{"message_type":"summary",…,"data_added_packed":3147846,…,"snapshot_id":"0800f28e…"}` → `added` 用 1024 進位格式化成 `"3.0 MiB"`、`snapshot` 取前 8 碼
  - （以上三種字串在 rustic 0.11.4 實測過，2026-11-09）
- `reporter(inner)`：`info` 同時寫進 log 並轉給 `inner`；`rustic_line` 只轉給 `inner`（rustic 的輸出由 `Rustic` 直接寫進任務，見 Task 3，避免寫兩次）。
- `finish`：
  - 結果：`Ok` → `Ok`；`Err` 且 `process::is_closed()` → `Cancelled`；其他 `Err` → `Failed`。
  - 失敗時 `error` = 錯誤（`{:#}`）第一行，`reason` = `rustic::explain_failure(全文)`。
  - log 最後寫一行：成功 `✔ <label>完成`，失敗 `✘ <label>失敗：<reason 或 error>`，取消 `✘ <label>已中止`。
  - 附加歷程、刪除執行中標記（先放鎖再刪檔）、清理 log。
- `running(paths)`：逐一嘗試對 `<id>.lock` 取 `try_lock`；取不到 = 還在跑，回傳；取得到 = 殘留，附加一筆 `Crashed`（`finished` 用 `.json` 檔的修改時間）、在該 log 末尾寫 `✘ 異常中斷`、刪掉兩個檔。`.json` 解析失敗也當殘留刪除，不得讓整個 `running` 失敗。
- log 清理：`logs/` 裡符合 `<kind>-<8 碼數字>-<6 碼數字>[-n].log` 的檔案依名稱中的時間排序，保留最新 `LOG_KEEP` 個；略過 `running()` 回傳的任務；刪除失敗（Windows 上被開著）就略過。

- [ ] **Step 1: 寫失敗的測試**

```rust
/// 失敗代表任務 log 沒有時間前綴、混進了 JSON 進度行，或統計沒抓到。
#[test]
fn log_lines_are_stamped_and_progress_is_dropped() {
    // start(Backup) → line("檢查來源 D:\\：存在")
    // rustic_line(r#"{"message_type":"status","percent_done":0.5,…}"#)
    // rustic_line("[INFO] Added to the repo: 5.0 MiB (raw: 5.0 MiB)")
    // rustic_line("[INFO] snapshot e7f49df1 successfully saved.")
    // finish(&Ok(())) → rec.added == Some("5.0 MiB"), rec.snapshot == Some("e7f49df1"), rec.result == Ok
    // log 內容：每行符合 ^\d\d:\d\d:\d\d ；不含 message_type":"status；最後一行以 "✔ 備份完成" 結尾
}

/// 失敗代表 GUI 的 --json-progress 備份拿不到新增量與快照 id。
#[test]
fn summary_json_gives_stats() {
    // rustic_line(r#"{"message_type":"summary","data_added_packed":3147846,"snapshot_id":"0800f28ef79eb97aa22ba2a33517bac45c3a90eed0d8126b388d2ae274a5c4df"}"#)
    // finish → added == Some("3.0 MiB"), snapshot == Some("0800f28e")
}

/// 失敗代表失敗的任務在歷程裡沒有白話原因或錯誤第一行。
#[test]
fn failure_records_reason_and_first_line() {
    // finish(&Err(anyhow!("備份 失敗（exit code 1）。\nerror: … invalid_grant …")))
    // → result == Failed、error == Some("備份 失敗（exit code 1）。")、reason == explain_failure(全文)
}

/// 失敗代表執行中的任務在 GUI 看不到，或結束後還顯示執行中。
#[test]
fn running_lists_live_task_until_finish() {
    // let t = start(Maintain); running() 有一筆 id == t.id(); t.finish(&Ok(())); running() 為空
}

/// 失敗代表行程被殺後，任務永遠顯示執行中、或沒有留下「異常中斷」紀錄。
#[test]
fn stale_marker_becomes_crashed_record() {
    // 手動在 running_dir 寫 <id>.json 與 <id>.lock（不持鎖）
    // running() 為空；history::load 多一筆 result == Crashed、id 相同；兩個檔都被刪掉
    // 再呼叫一次 running()，歷程不會再多一筆
}

/// 失敗代表 log 無限累積，或清理時刪了執行中任務的 log。
#[test]
fn prune_keeps_newest_and_running() {
    // 在 logs/ 建 52 個 backup-2026110X-HHMMSS.log 與一個 notes.txt；另外 start 一個任務（執行中）
    // 結束另一個任務觸發清理 → 剩下最新 50 個任務 log（含執行中那個）＋ notes.txt
}
```

- [ ] **Step 2: 執行確認失敗**

Run: `cargo test -p rustic-helper task::`
Expected: 編譯失敗

- [ ] **Step 3: 實作 `src/task.rs` 與 `process::is_closed`**

- [ ] **Step 4: 執行確認通過**

Run: `cargo test -p rustic-helper task::`
Expected: 6 passed

- [ ] **Step 5: Commit**

```bash
git add src/task.rs src/lib.rs src/process.rs
git commit -m "task：一個任務一個即時 log、執行中標記與殘留回收、log 保留 50 個"
```

---

### Task 3: `Rustic` 掛上任務、`status.toml` 的 log 路徑

**Files:**
- Modify: `src/rustic.rs`、`src/paths.rs`、`gui/src/model/card.rs`（`outcome` 裡的 log 路徑解析）、`gui/src/model/query.rs`（測試字串若受影響）

**Interfaces:**
- Consumes: `TaskRun`（Task 2）。
- Produces:
  - `Rustic::with_task(self, t: Arc<TaskRun>) -> Self`
  - `JobPaths::resolve_log(&self, name: &str) -> PathBuf`：`name` 含 `/` → `dir().join(name)`；否則（舊紀錄）→ `state_dir().join(name)`
  - `Run.log`／`RunBytes.log`：掛任務時 = `Some(任務 log 路徑)`

規則：
- 掛任務時，`spawn` 的兩個讀取執行緒每讀一行，除了照舊轉給 reporter（`stream_to_terminal` 時）與收集，也呼叫 `task.rustic_line`（不論 `stream_to_terminal`）；`capture_bytes` 在結束後把 stderr 逐行寫進任務；不寫 `state/<verb>-<時間>.log`。
- 沒掛任務時（GUI 的查詢、`doctor`）：只有 exit code 非 0 才寫 `state/<verb>-<時間>.log`。
- `Status::record` 的 `log` 改存相對 job 目錄、`/` 分隔的路徑（`logs/backup-….log` 或 `state/ls-….log`）；GUI `card.rs` 改用 `resolve_log`。
- CLI 終端機輸出不變。

- [ ] **Step 1: 寫失敗的測試**（`src/rustic.rs` 測試區；用 `RUSTIC_HELPER_RUSTIC_EXE` 指向測試用腳本的寫法若已有就沿用，沒有就以 `paths` 層級的單元測試為主）

```rust
/// 失敗代表舊的 status.toml（只有檔名）指到錯的位置，「詳細」打不開舊 log。
#[test]
fn resolve_log_handles_old_and_new_records() {
    // resolve_log("backup-1.log") == state_dir().join("backup-1.log")
    // resolve_log("logs/backup-1.log") == dir().join("logs").join("backup-1.log")
}

/// 失敗代表任務的 rustic 輸出沒有進任務 log，或又在 state/ 多寫了一份零碎 log。
#[test]
fn task_attached_run_writes_into_task_log_only() {
    // 以會印出 "[ERROR] boom" 並 exit 1 的假 rustic（測試裡產生的 shell／cmd 腳本）執行 run("backup")
    // 任務 log 含 "[ERROR] boom"；state/ 底下沒有 backup-*.log；run.log == Some(任務 log)
}

/// 失敗代表 GUI 每次查詢成功都留下一個 log 檔。
#[test]
fn query_without_task_logs_only_on_failure() {
    // 成功的 capture → state/ 沒有新檔；失敗的 capture → 有一個 <verb>-*.log 且 run.log 指向它
}
```

- [ ] **Step 2: 執行確認失敗**

Run: `cargo test -p rustic-helper rustic::`
Expected: 新測試失敗

- [ ] **Step 3: 實作**

- [ ] **Step 4: 執行確認通過**

Run: `cargo test --workspace`
Expected: 全部通過

- [ ] **Step 5: Commit**

```bash
git add src/rustic.rs src/paths.rs gui/src/model/card.rs gui/src/model/query.rs
git commit -m "rustic：可掛上任務，輸出逐行寫進任務 log；查詢只在失敗時留 log；status 的 log 存相對路徑"
```

---

### Task 4: 動詞建立與收尾任務

**Files:**
- Modify: `src/verbs/run.rs`、`src/main.rs`（呼叫端）、`src/report.rs`（測試呼叫端）、`gui/src/ui/actions.rs`（呼叫端，暫時對應新簽名）

**Interfaces:**
- Consumes: Task 2、Task 3。
- Produces:
  - `pub struct BackupOpts { pub dry_run: bool, pub json_progress: bool, pub manual: bool }`
  - `pub fn backup_with(layout: &Layout, name: &str, opts: BackupOpts, r: Arc<dyn Reporter>) -> Result<()>`
  - `pub fn maintain_with(layout: &Layout, name: &str, manual: bool, r: Arc<dyn Reporter>) -> Result<()>`；`maintain(layout, name)` = `maintain_with(…, false, report::terminal())`
  - `pub fn verify_with(layout: &Layout, name: &str, count: usize, manual: bool, r: Arc<dyn Reporter>) -> Result<()>`

規則：
- `init`、`seed`、`backup`（非 dry-run）、`maintain`、`verify` 各是一個任務；seed 的所有重試是同一個任務。dry-run 不建任務。
- 任務在**讀 profile 之前**建立，所以「備份來源不存在」這類事前檢查的失敗也進 log 與歷程。job 不存在（沒有 `helper.toml`）時不建任務（同 `record_failure` 的判斷）。
- `TaskRun::start` 失敗不得擋住備份：經 reporter 印一行 `⚠ 無法建立任務 log：<原因>`，照常執行、照常寫 `status.toml`。
- 動詞自己的訊息全部經 `task.reporter(r)` 的 `info` 送出：`maintain`、`seed`、`init` 現有的 `println!` 改成 `r.info(…)`（CLI 的 `Terminal::info` 就是 `println!`，輸出不變）。`eprintln!` 的警告維持原樣、另外 `task.line` 一份。
- `verify` 成功時 `set_summary(format!("{checked}/{checked} 相符"))`。
- 收尾一律 `task.finish(&result)`，`finish` 本身失敗只在 stderr 印警告，不蓋掉原本的結果。

- [ ] **Step 1: 寫失敗的測試**（`src/verbs/run.rs` 測試區）

```rust
/// 失敗代表事前檢查的失敗（來源不存在）沒有進歷程，GUI 的格子會少一個紅格。
#[test]
fn preflight_failure_is_a_failed_task() {
    // profile 的來源指向不存在的路徑 → backup_with(..., BackupOpts{dry_run:false,json_progress:false,manual:true}, rec)
    // 回 Err；history::load 有一筆 kind == Backup、result == Failed、manual == true、
    // reason == explain_failure 的「備份來源不存在」那句；log 檔存在且含 "以下來源路徑不存在"
}

/// 失敗代表打錯 job 名稱也會建出 jobs/<名稱>/ 與歷程。
#[test]
fn unknown_job_creates_nothing() {
    // maintain_with(&layout, "nope", false, rec) 回 Err；jobs/nope 不存在
}

/// 失敗代表 dry-run 也被當成一次備份記進歷程。
#[test]
fn dry_run_is_not_a_task() {
    // 來源存在、假 rustic exit 0；backup_with(dry_run: true) → 歷程沒有新紀錄
}
```

並更新 `report.rs` 既有的 `verify_with_sends_progress_to_reporter` 呼叫為新簽名（`manual: false`）。

- [ ] **Step 2: 執行確認失敗**

Run: `cargo test -p rustic-helper verbs::run::`
Expected: 新測試失敗或編譯失敗

- [ ] **Step 3: 實作；`gui/src/ui/actions.rs` 改呼叫 `backup_with(…, BackupOpts { dry_run: false, json_progress: true, manual: true }, …)` 與 `verify_with(…, true, …)`**

- [ ] **Step 4: 執行確認通過，並確認 CLI 輸出沒變**

Run: `cargo test --workspace`
Expected: 全部通過
另外用計畫 `docs/superpowers/plans/2026-11-06-gui-phase1.md` 最後「手動驗證環境」建好的測試 job，跑 `rustic-helper backup --job <job>` 與 `maintain`，終端機輸出與改動前一致；`jobs/<job>/logs/` 有對應的任務 log、`state/history.jsonl` 有紀錄。

- [ ] **Step 5: Commit**

```bash
git add src/verbs/run.rs src/main.rs src/report.rs gui/src/ui/actions.rs
git commit -m "verbs：init、seed、backup、maintain、verify 各記成一個任務（log＋歷程），事前檢查的失敗也記入"
```

---

### Task 5: 白話原因改字、模板拿掉 `log-file`、`doctor` 提醒

**Files:**
- Modify: `src/rustic.rs`（`explain_failure`）、`templates/*/rustic.toml`（4 個）、`src/profile.rs`、`src/verbs/doctor.rs`，以及比對這些字串的測試（`grep -rn "沒有安裝\|找不到（磁碟\|授權失效\|配額已用完\|路徑錯了" src gui tests`）

**Interfaces:**
- Produces: `Profile::log_file(&self) -> Option<&str>`（`[global] log-file`）

字句照設計 §6.5 第二張表，逐字使用：

| 原本 | 改為 |
|---|---|
| rclone 沒有安裝，或不在 PATH 裡 | 找不到 rclone：未安裝或不在 PATH 中 |
| rustic 沒有安裝，或不在 PATH 裡（也可以設定 RUSTIC_HELPER_RUSTIC_EXE） | 找不到 rustic：未安裝或不在 PATH 中（亦可設定 RUSTIC_HELPER_RUSTIC_EXE） |
| 備份來源找不到（磁碟沒接上？） | 備份來源不存在（請確認磁碟已連接） |
| 找不到 repository（路徑錯了，或還沒執行 init） | 找不到 repository（路徑錯誤或尚未執行 init） |
| Google Drive 授權失效，需要重新執行 rclone config reconnect | Google Drive 授權已失效，請執行 rclone config reconnect |
| Google Drive 今日上傳配額已用完，明天會自動恢復 | 已達 Google Drive 每日上傳上限，次日自動恢復 |

`doctor`：profile 有 `log-file` 時多印一行（不算失敗）：`· profile 設定了 log-file（<值>）：任務 log 已改存 jobs\<job>\logs\，這一行可以刪除`。模板刪掉 `log-file` 那一行與只描述它的註解；`log-level` 相關設定保留。

- [ ] **Step 1: 改測試的期望字串，並新增**

```rust
/// 失敗代表 doctor 不會提醒既有 job 的 rustic.log 已經多餘。
#[test]
fn profile_reads_log_file() { /* Profile::parse 含 [global] log-file = 'x' → log_file() == Some("x") */ }
```

- [ ] **Step 2: 執行確認失敗** — Run: `cargo test --workspace`；Expected: 字串比對失敗

- [ ] **Step 3: 實作**

- [ ] **Step 4: 執行確認通過** — Run: `cargo test --workspace`（含 `tests/templates.rs`，模板仍要能被 rustic 的設定反序列化）；Expected: 全部通過

- [ ] **Step 5: Commit**

```bash
git add src templates gui tests
git commit -m "白話失敗原因改為書面語；模板不再設定 log-file，doctor 提醒既有設定"
```

---

### Task 6: 總覽資料（`gui/src/model/overview.rs`）

**Files:**
- Create: `gui/src/model/overview.rs`
- Modify: `gui/src/model/mod.rs`、`gui/src/model/card.rs`（把 `ScheduleState` 與查詢排程是否註冊的函式移過來或公開重用）

**Interfaces:**
- Consumes: `history::{load, start, TaskRecord, TaskKind, TaskResult}`、`task::{running, RunningTask}`、`rustic::Status`、`job::{Schedule, OVERDUE_GRACE_HOURS}`、`verbs::load_job`。
- Produces:
  - `pub const DAYS: usize = 30;`
  - `pub enum DayCell { Success, Failed, Missed, NotScheduled, NoRecord }`
  - `pub struct DayInfo { pub date: jiff::civil::Date, pub cell: DayCell, pub tasks: Vec<TaskRecord> }`（`tasks`：當天的 backup／seed 紀錄，供提示框列出）
  - `pub fn day_cells(backups: &[TaskRecord], schedule: Option<&Schedule>, registered: bool, history_start: Option<DateTime>, now: DateTime) -> Vec<DayInfo>`（長度 `DAYS`，舊到新，最後一格是今天）
  - `pub fn pick_task(day: &DayInfo) -> Option<&TaskRecord>`（有失敗選最晚的失敗，否則最晚的一筆）
  - `pub fn last_success(history: &[TaskRecord], status: Option<&Status>) -> Option<DateTime>`
  - `pub enum MaintState { Ok(DateTime), Failed { at: DateTime, reason: String, task: Option<String> }, Overdue { last: DateTime, days: i64, task: Option<String> }, Never }`（`task` 是歷程 id；來自 `status.toml` 的為 `None`）
  - `pub fn maint_state(history: &[TaskRecord], status: Option<&Status>, schedule: Option<&Schedule>, registered: bool, now: DateTime) -> MaintState`
  - `pub struct JobRow { pub name: String, pub errors: Vec<String>, pub days: Vec<DayInfo>, pub last_success: Option<DateTime>, pub stale: bool, pub schedule: ScheduleState, pub maint: MaintState, pub running: Vec<RunningTask>, pub latest_failed: bool, pub bad_lines: usize, pub backup_schedule: Option<String>, pub maint_schedule: Option<String> }`
  - `impl JobRow { pub fn abnormal(&self) -> bool }`
  - `pub fn load_rows(layout: &Layout, now: DateTime) -> anyhow::Result<Vec<JobRow>>`

規則（設計 §4.2.1、§4.3、§5.1–§5.4）：
- 格子只看 `Backup`、`Seed`；`Cancelled` 視同沒跑。當天有任一 `Ok` → `Success`；否則有 `Failed`／`Crashed` → `Failed`。
- 沒有紀錄的日子：整天在歷程起點之前（或沒有起點）→ `NoRecord`；`registered` 且有排程時，從歷程起點開始，以 `schedule.next_after(錨點)` 逐一算出排程時刻：在該時刻 + 寬限之前有紀錄 → 錨點移到那筆紀錄的開始時間；沒有且已過寬限 → 該時刻的日期記 `Missed`、錨點移到該時刻。其餘 → `NotScheduled`。
- `last_success`：歷程裡最晚的 `Ok` backup／seed；歷程沒有時用 `status.toml` 的 `last.backup`／`last.seed`（`exit_code == 0` 的 `finished`）。
- `stale`：`last_success` 之後有失敗紀錄或 `Missed` 格。
- `latest_failed`：最晚一筆非 `Cancelled` 的 backup／seed 是 `Failed`／`Crashed`（歷程沒有時看 `status.toml`）。
- `maint_state`：看 `Maintain` 紀錄（歷程沒有時看 `status.toml` 的 forget／prune／check，同第一階段的合併規則）；最近一次失敗 → `Failed`；`registered` 且 `is_overdue(schedule, 最後一次, now)` → `Overdue`（`days` = 距最後一次的天數）；有成功 → `Ok`；都沒有 → `Never`。
- `abnormal()`：`latest_failed`、`stale` 且有 `Missed`、`schedule` 為 `NotRegistered` 或 `Unknown`、`maint` 為 `Failed`／`Overdue`、`errors` 非空。`Unsupported`（非 Windows）不算異常。
- `load_rows` 對每個 job 呼叫 `history::ensure_start`（GUI 開啟也算「新版第一次執行」），並呼叫 `task::running`（順便回收殘留）。任一檔案讀失敗 → 訊息放進 `errors`，該列其他欄位盡量照常。

- [ ] **Step 1: 寫失敗的測試**（以固定的 `now = 2026-11-09 14:00` 與手寫的 `TaskRecord`）

```rust
/// 失敗代表當天中間失敗、後來成功的日子沒有畫成成功，或使用者中止被畫成失敗。
#[::core::prelude::v1::test]
fn day_success_wins_and_cancelled_is_ignored() {
    // 11/08：03:00 Failed、09:40 Ok → Success；11/07：只有 Cancelled → 照排程判斷（每天 03:00 → Missed）
}

/// 失敗代表剛升級（歷程是空的）時出現假的「未執行」或「尚無成功紀錄」。
#[::core::prelude::v1::test]
fn fresh_upgrade_uses_status_and_no_false_missed() {
    // 歷程空、history_start = 今天 10:00、status.toml last.backup = 今天 03:00 exit 0、每天 03:00 已註冊
    // day_cells：前 29 格 NoRecord、今天 NotScheduled；last_success == 今天 03:00
}

/// 失敗代表歷程起點之後完全沒跑時，格子不會出現「未執行」（反目標：報喜不報憂）。
#[::core::prelude::v1::test]
fn no_runs_after_start_shows_missed() {
    // history_start = 11/01 00:00、沒有紀錄、每天 03:00 已註冊 → 11/01–11/09 都是 Missed，之前 NoRecord
}

/// 失敗代表 every N days 排程在手動補跑後仍照舊的日子判未執行。
#[::core::prelude::v1::test]
fn every_n_days_chains_from_last_run() {
    // every 3 days 02:00；紀錄：11/01 02:00 Ok、11/02 10:00 Ok（手動）；起點 10/31
    // 11/04 不是 Missed（從 11/02 10:00 推，下一次是 11/05 02:00）；11/05 Missed
}

/// 失敗代表週排程的非排程日被畫成未執行，或沒註冊的排程產生未執行。
#[::core::prelude::v1::test]
fn weekly_and_unregistered() {
    // weekly mon,thu 02:00，已註冊、無紀錄、起點 10/20：只有週一、週四是 Missed，其他 NotScheduled
    // 同樣資料但 registered = false：全部 NotScheduled
}

/// 失敗代表點格子選到的不是使用者想看的那一次。
#[::core::prelude::v1::test]
fn pick_prefers_latest_failure() { /* [03:00 Failed, 09:40 Ok, 12:00 Failed] → 12:00；全成功 → 最晚一筆 */ }

/// 失敗代表維護失敗或逾期沒有被當成異常。
#[::core::prelude::v1::test]
fn maint_failed_overdue_and_abnormal() {
    // 最後一次維護失敗 → Failed 且 row.abnormal()
    // 每週日 04:00、最後一次 10/25 成功、now 11/09 → Overdue { days: 15 } 且 abnormal
    // 都正常、已註冊 → 不 abnormal；schedule = NotRegistered → abnormal；Unsupported → 不 abnormal
}
```

- [ ] **Step 2: 執行確認失敗** — Run: `cargo test -p rustic-helper-gui overview::`；Expected: 編譯失敗

- [ ] **Step 3: 實作**

- [ ] **Step 4: 執行確認通過** — 同上指令；Expected: 7 passed

- [ ] **Step 5: Commit**

```bash
git add gui/src/model
git commit -m "GUI model：總覽每列的 30 天格子、上次成功備份、維護狀態與異常判斷"
```

---

### Task 7: 任務列表資料（`gui/src/model/tasks.rs`）

**Files:**
- Create: `gui/src/model/tasks.rs`
- Modify: `gui/src/model/mod.rs`；`gui/src/model/card.rs` 的 `read_tail`／`LOG_TAIL_BYTES` 移到這裡（card.rs 之後由 Task 9 刪除）

**Interfaces:**
- Consumes: Task 1、2。
- Produces:
  - `pub enum TaskState { Running, Ok, Failed, Cancelled, Crashed }`
  - `pub struct TaskItem { pub job: String, pub id: String, pub kind: TaskKind, pub started: DateTime, pub finished: Option<DateTime>, pub state: TaskState, pub reason: Option<String>, pub error: Option<String>, pub log: PathBuf, pub manual: bool, pub added: Option<String>, pub snapshot: Option<String>, pub summary: Option<String> }`
  - `impl TaskItem { pub fn result_text(&self) -> String; pub fn title(&self) -> String; pub fn duration_text(&self, now: DateTime) -> String }`
  - `pub fn load_items(layout: &Layout) -> (Vec<TaskItem>, Vec<String>)`：所有 job 的任務，執行中置頂、其餘新到舊；第二個值是讀取錯誤（逐 job）
  - `pub fn group_label(day: Date, today: Date) -> String`
  - `pub struct LogText { pub lines: Vec<String>, pub truncated: bool }`
  - `pub fn read_log(path: &Path) -> Result<LogText, String>`
  - `pub fn is_error_line(line: &str) -> bool`
  - `pub fn copy_text(item: &TaskItem, log: &Result<LogText, String>) -> String`

字句（逐字）：
- `title`：`✔ <job> <label>成功`、`✘ <job> <label>失敗：<reason 或 error>`、`⟳ <job> <label>中`、`✘ <job> <label>已中止`、`✘ <job> <label>異常中斷`
- `result_text`：成功 → backup 用 `added`（沒有就空）、verify 用 `summary`，手動的接 `（手動）`；失敗 → `reason` 或 `error`；執行中 → `執行中`；中止 → `已中止`；異常 → `異常中斷`
- `duration_text`：`N 分鐘`（不足 1 分鐘 → `不到 1 分鐘`）；執行中以 `now` 計算
- `group_label`：今天 → `今天`；昨天 → `昨天 11/8`；其他 → `11/7`
- `read_log`：檔案不存在 → `Err("log 已清理（每個 job 只保留最近 50 個）")`；其他錯誤 → `Err("無法讀取 log：<錯誤>")`；超過 256 KiB 只讀最後 256 KiB，`truncated = true`
- `is_error_line`：含 `[ERROR]`，或去掉 `HH:MM:SS ` 前綴後以 `✘` 開頭
- `copy_text`：`<title>\nlog：<路徑>\n\n<log 全文或錯誤訊息>`

- [ ] **Step 1: 寫失敗的測試**

```rust
/// 失敗代表 log 被清掉時任務頁留白，而不是說明原因。
#[::core::prelude::v1::test]
fn missing_log_says_pruned() { /* read_log(不存在) == Err("log 已清理（每個 job 只保留最近 50 個）") */ }

/// 失敗代表錯誤行沒有被標紅，或一般 INFO 行被誤標。
#[::core::prelude::v1::test]
fn error_lines() {
    // true："03:12:01 [ERROR] rclone output: …"、"03:12:06 ✘ 備份失敗（exit code 1）：…"
    // false："03:00:05 [INFO] using parents ae00ae1a"、"03:00:02 檢查來源 D:\\：存在"
}

/// 失敗代表列表順序或日期分組與草圖不同。
#[::core::prelude::v1::test]
fn ordering_and_groups() {
    // 執行中排第一，其餘新到舊；group_label(11/9, 11/9) == "今天"、(11/8, 11/9) == "昨天 11/8"、(11/7, 11/9) == "11/7"
}

/// 失敗代表列表與詳細的一句話和設計不同。
#[::core::prelude::v1::test]
fn titles_and_results() {
    // 失敗 backup reason "已達 Google Drive 每日上傳上限" → title "✘ photos 備份失敗：已達 Google Drive 每日上傳上限"
    // 成功手動 backup added "412 MB" → result_text "412 MB（手動）"；verify summary "5/5 相符" → "5/5 相符"
    // Crashed → "✘ nas 維護異常中斷"
}
```

- [ ] **Step 2: 執行確認失敗** — Run: `cargo test -p rustic-helper-gui tasks::`；Expected: 編譯失敗

- [ ] **Step 3: 實作**

- [ ] **Step 4: 執行確認通過** — 同上；Expected: 4 passed

- [ ] **Step 5: Commit**

```bash
git add gui/src/model
git commit -m "GUI model：任務列表、日期分組、log 讀取與錯誤行判斷"
```

---

### Task 8: 共用操作狀態與畫面切換（`ui/ops.rs`、`main.rs`）

**Files:**
- Create: `gui/src/ui/ops.rs`
- Modify: `gui/src/ui/actions.rs`（保留 `spawn`、`ChannelReporter`；`Ops` 移到 `ops.rs`）、`gui/src/main.rs`、`gui/src/ui/mod.rs`、`gui/src/ui/home.rs`（改用共用狀態，Task 9 再整個取代）

**Interfaces:**
- Consumes: Task 4 的新簽名、Task 2 `RunningTask`。
- Produces:
  - `OpKind { Usage, Backup, Maintain, Verify }`；`label()` 為 `"空間用量"`、`"備份"`、`"維護"`、`"verify"`
  - `pub fn can_start(job: &str, kind: OpKind, gui_running: Option<OpKind>, cli_running: &[RunningTask]) -> Result<(), &'static str>`：
    - 該 job 已有 GUI 操作 → `Err("此 job 已有作業正在執行")`
    - `kind` 為 `Backup`／`Maintain`，且 `cli_running` 有 `Backup`／`Seed`／`Maintain` → `Err("此 job 的備份或維護正在執行")`
  - `pub struct OpsState`（gpui entity）：`fn start(&mut self, job: String, kind: OpKind, cli_running: &[RunningTask], cx) -> Result<(), String>`、`fn running(&self, job) -> Option<&Running>`、`fn usage(&self, job) -> Option<&Result<(RepoUsage, DateTime), String>>`、`fn any_running(&self) -> bool`；狀態改變時 `cx.notify()`，結束時 `cx.emit(OpsEvent::Finished { job, kind })`
  - `pub enum Screen { Overview, Job(String), Tasks { job: Option<String>, select: Option<String>, back: Back }, Restore(String) }`、`pub enum Back { Overview, Job(String) }`
  - `pub enum NavEvent { Go(Screen) }`：各畫面 `emit`，Shell 切換
- 拿掉 `Finished::Failed`、`failure_line`、`failure_detail`（失敗改由歷程與任務頁呈現）；空間用量的失敗存進 `usage()` 的 `Err`。

- [ ] **Step 1: 寫失敗的測試**（`ops.rs`）

```rust
/// 失敗代表同一個 job 的備份與維護能同時執行（會搶 repo 鎖），或排程正在跑時 GUI 還能再啟動。
#[::core::prelude::v1::test]
fn backup_and_maintain_are_exclusive() {
    // can_start("a", Maintain, Some(Backup), &[]) == Err("此 job 已有作業正在執行")
    // can_start("a", Backup, None, &[running Maintain]) == Err("此 job 的備份或維護正在執行")
    // can_start("a", Verify, None, &[running Backup]) == Ok(())
    // can_start("a", Usage, None, &[running Seed]) == Ok(())
}
```

並保留／改寫 `actions.rs` 既有測試，使其符合新的 `Ops`（`one_op_per_job_and_close_needs_confirm` 仍成立）。

- [ ] **Step 2: 執行確認失敗** — Run: `cargo test -p rustic-helper-gui ops::`

- [ ] **Step 3: 實作**：Shell 持有 `Entity<OpsState>`，傳給各畫面；`busy()` 改用 `OpsState::any_running()`；畫面切換照 `Screen`，舊的 `RestoreEvent::Back` 改回到 `Back` 指定的畫面。

- [ ] **Step 4: 執行確認通過** — Run: `cargo test -p rustic-helper-gui`、`cargo build -p rustic-helper-gui`；Expected: 全部通過、可編譯

- [ ] **Step 5: Commit**

```bash
git add gui/src
git commit -m "GUI：操作狀態改為共用 entity，備份與維護互斥；Shell 依 Screen 切換畫面"
```

---

### Task 9: 總覽畫面（`ui/overview.rs`）

**Files:**
- Create: `gui/src/ui/overview.rs`
- Delete: `gui/src/ui/home.rs`、`gui/src/model/card.rs` 中不再使用的部分（卡片、`failures`、`failure_detail`、`copy_text`；`relative` 若仍有人用就保留）
- Modify: `gui/src/main.rs`、`gui/src/ui/mod.rs`、`gui/src/model/mod.rs`

**Interfaces:**
- Consumes: Task 6 `load_rows`、`JobRow`、`DayInfo`、`pick_task`；Task 8 `OpsState`、`NavEvent`、`Screen`。

畫面（照草圖首頁與設計 §5）：
- 上方列：`rustic-helper`、`任務`（有執行中的任務時顯示 `任務 ⟳N`，N = 所有 job 的 GUI 操作＋CLI 執行中任務）、`重新整理`、`開啟 log 資料夾`。
- 摘要：全部正常 `✔ 所有 job 運作正常`；否則 `✘ M 個 job 異常（共 N 個）`。
- 表頭：`Job`、`備份紀錄（近 30 天）`、`上次成功備份`、`維護`、（按鈕欄）。
- Job 欄：`<名稱> ›`，滑過加底線，點下 → `Screen::Job`。
- 格子：顏色 `Success` 綠、`Failed` 紅、`Missed` 黃色斜線（做不到斜線就用黃色實心＋邊框，並在 commit 訊息註明）、`NotScheduled`／`NoRecord` 淡灰虛線框；滑過顯示 `<job>　<M/D>` 與當天每筆 `✔/✘ HH:MM <label> <結果>`，沒有紀錄時 `⚠ 未執行（已過排程時間）`、`無排程` 或 `無紀錄`；點下 → `pick_task` 有結果時 `Screen::Tasks { job: Some, select: Some(id), back: Overview }`，沒有時不動作。
- 上次成功備份：`今天 03:00（11 小時前）`（日期非今天用 `M/D`）；`stale` 用警告色；沒有 → 灰字 `尚無成功紀錄`；排程未註冊時接黃字 `· 排程未註冊`。
- 維護欄：`✔ M/D`（綠）；`✘ M/D <reason> ›`（紅，可點）；`⚠ 已 N 天未執行（排程：<維護排程>） ›`（警告色，可點）；`尚未執行`（灰）。可點的 → `Screen::Tasks` 選取該筆；`task == None`（來自 status.toml）時改進 `Screen::Job`。
- 按鈕：`還原`；`立即備份`，執行中改為進度按鈕（GUI 啟動的：`⟳ 備份中 42%`，底色依百分比填滿；CLI 的：`⟳ 備份中`），點下 → `Screen::Tasks` 選取該任務。
- 圖例：`成功`、`失敗`、`未執行`、`無排程`。
- 讀取錯誤、`errors`、`bad_lines > 0`（`歷程有 N 筆無法解析`）照第一階段方式顯示（錯誤面板，可選取、可複製）。
- 每 30 秒與視窗取得焦點時重讀；有任何任務執行中時每 2 秒重讀〔計畫決定：讓 CLI 任務的開始與結束及時反映〕。

- [ ] **Step 1: 移除 home.rs，新增 overview.rs，接上 Shell**

- [ ] **Step 2: 執行** — Run: `cargo test -p rustic-helper-gui` 與 `cargo clippy -p rustic-helper-gui`；Expected: 全部通過、無新警告

- [ ] **Step 3: 在 Mac 上手動確認**（用「手動驗證環境」的測試 job）：`cargo run -p rustic-helper-gui`；跑一次 CLI backup 後，2 秒內格子今天變綠、上次成功備份更新；把 profile 來源改成不存在的路徑再跑一次 → 今天仍綠（當天有成功）、摘要不變；隔天前把成功紀錄從 `history.jsonl` 移走 → 今天變紅、摘要顯示異常。〔若這台 Mac 無法截圖，就在回報裡說明「畫面未經目視確認」〕

- [ ] **Step 4: Commit**

```bash
git add gui/src
git commit -m "GUI：首頁改為總覽表（30 天格子、上次成功備份、維護欄），取代卡片"
```

---

### Task 10: 任務頁與 log 檢視器（`ui/tasks.rs`、`ui/log_view.rs`）

**Files:**
- Create: `gui/src/ui/tasks.rs`、`gui/src/ui/log_view.rs`
- Modify: `gui/src/main.rs`、`gui/src/ui/mod.rs`

**Interfaces:**
- Consumes: Task 7 全部；Task 8 `OpsState`、`Screen::Tasks`、`Back`。
- Produces: `TasksView::new(layout, ops, job: Option<String>, select: Option<String>, back: Back, window, cx)`

畫面（照草圖任務頁與設計 §6）：
- 上方列：返回（`← 總覽` 或 `← <job>`）、`任務`；右側篩選 `所有 job`、各 job、`僅顯示失敗`。
- 左側列表（約 45% 寬）：日期標題列（`執行中`、`今天`、`昨天 11/8`、`11/7`）＋任務列（圖示、job、種類、`HH:MM　<result_text>`、耗時）；選取的列底色標示。
- 捲動（設計 §5.3）：建立時有 `select` → 選取的列**連同它的日期標題**捲到列表頂端（用 `ScrollStrategy::Top` 捲到日期標題列）；之後在頁內點選、切換「僅顯示錯誤」、搜尋、資料更新都**維持捲動位置**；切換 job 篩選或「僅顯示失敗」→ 回到頂端。
- 右側詳細：`title`（成功綠、失敗紅、執行中一般色＋GUI 備份有進度條）；`開始`、`耗時`、`來源`、`新增資料`（verify 為 `結果`）；工具列：搜尋框 `在 log 中搜尋…`、`僅顯示錯誤`、`複製`（`copy_text`）、`開啟檔案`、失敗或異常中斷時 `重試`（`backup`／`maintain`／`verify` 才有；經 `OpsState::start`，被 `can_start` 擋下時顯示原因）。
- log 檢視器（`log_view.rs`）：每行一個 `gpui_kit::base::SelectableText::with_handle`（同一個 `TextSelectionHandle`、`document_order` = 行號），錯誤行（`is_error_line`）用錯誤色；搜尋時只留含關鍵字的行並把關鍵字標底色（做不到標底色就只過濾，回報裡註明）；`read_log` 的 `Err` 直接顯示該訊息。打開失敗的任務時捲到第一個錯誤行；執行中的任務每 1 秒重讀 log，原本在底部時跟著捲到底。
  - 先確認跨行拖曳選取可用；若 `SelectableText` 在虛擬化列表裡不能跨行選取，改為不虛擬化、只顯示最後 256 KiB，並保留「複製」按鈕作為完整複製的途徑。
- 不要任何「建議」文字。

- [ ] **Step 1: 實作 log_view.rs 與 tasks.rs，接上 Shell**

- [ ] **Step 2: 執行** — Run: `cargo test -p rustic-helper-gui`、`cargo clippy -p rustic-helper-gui`；Expected: 通過

- [ ] **Step 3: Mac 手動確認**：從總覽點紅格 → 任務頁選好該筆、在列表頂端、log 捲到第一個 `[ERROR]`；往上捲一點再點另一筆 → 列表不跳動；拖曳選取跨越三行 → Cmd+C 貼出三行；把該 log 檔刪掉 → 詳細顯示 `log 已清理（每個 job 只保留最近 50 個）`；GUI 按立即備份 → 任務頁的執行中任務 log 每秒增加。

- [ ] **Step 4: Commit**

```bash
git add gui/src
git commit -m "GUI：任務頁（列表、篩選、詳細與 log 檢視器，可選取、錯誤行標紅、搜尋、重試）"
```

---

### Task 11: job 頁（`ui/job.rs`）

**Files:**
- Create: `gui/src/ui/job.rs`
- Modify: `gui/src/main.rs`、`gui/src/ui/mod.rs`

**Interfaces:**
- Consumes: Task 6 `JobRow`（單一 job 可用 `load_rows` 後挑出，或新增 `load_row(layout, name, now)`）、Task 7 `load_items`、Task 8。

畫面（照草圖 job 頁與設計 §5.5）：
- 上方列：`← 總覽`、job 名稱；右側 `開啟 log 資料夾`（開 `jobs/<job>/logs`）。
- 操作列：`立即備份`（同總覽，含進度按鈕）、`立即維護`（執行中 `⟳ 維護中`，點下進任務頁）、`verify`、`查詢空間用量`、`還原`。被 `can_start` 擋下的按鈕停用，滑過顯示原因。
- 概況（唯讀，左欄）：`上次成功備份`、`維護`（同總覽維護欄，可點）、`備份排程`（`helper.toml` 原字串＋`　下次 M/D HH:MM`）、`維護排程`（同）、`排程狀態`（`已註冊`／`未註冊`／`此平台不支援排程`／`已註冊，但 helper.toml 無法讀取`）、`備份來源`（`Profile::sources` 以 `、` 連接）、`Repository`、`保留策略`（`[forget]` 的 `keep-*` 依序列出，例如 `每日 14、每週 8、每月 12`；`keep-last` → `最近 3`、`keep-yearly` → `每年 5`）、`頻寬上限`（`RCLONE_BWLIMIT`，沒有寫 `無`）、`空間用量`（`未查詢`／`查詢中…`／`1.84 TB，45 個快照（14:42 查詢）`／失敗時紅字原因＋可複製）。最下方灰字 `設定的修改將於第二階段提供。`
- 右欄：`備份紀錄（近 30 天）`（與總覽同一個格子元件，抽成共用函式）＋圖例；`最近任務`（最近 10 筆，點下 → 任務頁選取，`back: Job(name)`）＋右上 `檢視全部 ›`（任務頁篩選此 job）。
- `保留策略` 需要讀 profile 的 `[forget]`：在 `src/profile.rs` 新增 `pub fn keep_rules(&self) -> Vec<(String, i64)>`（依 `keep-last, keep-hourly, keep-daily, keep-weekly, keep-monthly, keep-yearly` 順序，只回傳有設定的），並加單元測試 `keep_rules_in_fixed_order`。

- [ ] **Step 1: `Profile::keep_rules` 的測試（失敗）→ 實作 → 通過**

Run: `cargo test -p rustic-helper profile::`

- [ ] **Step 2: 實作 job.rs、接上 Shell；總覽的 job 名稱連到這裡**

- [ ] **Step 3: 執行** — Run: `cargo test --workspace`、`cargo clippy --workspace`；Expected: 通過

- [ ] **Step 4: Mac 手動確認**：按立即維護 → 按鈕變 `⟳ 維護中`、立即備份停用並顯示原因；跑完後維護欄變 `✔ 今天`、最近任務多一筆；查詢空間用量顯示結果與時間；從 job 頁進任務頁再按返回 → 回到 job 頁。

- [ ] **Step 5: Commit**

```bash
git add src/profile.rs gui/src
git commit -m "GUI：job 頁（概況、立即維護等操作、30 天格子、最近任務）"
```

---

### Task 12: 既有畫面改字、README

**Files:**
- Modify: `gui/src/main.rs`、`gui/src/model/query.rs`、`gui/src/model/progress.rs`、`gui/src/ui/restore.rs`、其餘 §6.5 表中列出的位置；`README.md` 的 `## GUI`

- [ ] **Step 1: 照設計 §6.5 第一張表逐字替換**（卡片已在 Task 9 移除的字串略過）；`grep -rn "還沒\|看不懂\|讀不到\|這個快照\|這個 repo\|打開資料夾\|還原到\|先在左邊\|右邊選" gui/src` 確認沒有遺漏的口語字句（測試裡的期望字串一併更新）。

- [ ] **Step 2: README `## GUI`**：改寫「首頁」一節為總覽（格子顏色表：成功／失敗／未執行／無排程；摘要的異常規則）、新增「job 頁」「任務頁」兩節；說明任務 log 的位置（`jobs\<job>\logs\`，保留 50 個）與歷程（`state\history.jsonl`，保留一年）；拿掉卡片、「詳細」「複製錯誤」的描述。

- [ ] **Step 3: 執行** — Run: `cargo test --workspace`、`cargo clippy --workspace`；Expected: 通過

- [ ] **Step 4: Commit**

```bash
git add gui/src README.md
git commit -m "GUI 既有畫面的用字改為書面語；README 更新為總覽、job 頁與任務頁"
```

---

## Windows 驗收（全部完成、推上去讓 CI 產出 exe 之後，由使用者執行）

1. 打開 GUI：總覽表顯示所有 job；升級後第一天，格子大多是「無紀錄」，上次成功備份照常顯示。
2. 等一次排程備份（或手動執行 `rustic-helper backup --job <job>`）：GUI 在 2 秒內顯示 `任務 ⟳1` 與 `⟳ 備份中`；完成後今天的格子變綠。
3. `jobs\<job>\logs\` 只有一個這次備份的 log，邊跑邊長；`state\history.jsonl` 多一行。
4. 備份途中在工作管理員結束 `rustic-helper.exe`：重新整理後該任務顯示「異常中斷」，不會一直「執行中」。
5. job 頁按立即維護：立即備份按鈕停用並說明原因；維護完成後維護欄更新。
6. 任務頁：點紅格進入，列表頂端是那一天、log 捲到第一個錯誤；可拖曳選取多行並複製；「開啟檔案」用記事本開啟。
7. 關閉 GUI 時有維護在跑：確認後中止，該任務顯示「已中止」，格子不變紅。
8. `rustic-helper doctor`：既有 job 提醒 `log-file` 可以刪除。
