# GUI 常駐工作列程式與內建排程 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** GUI 改成常駐工作列程式，自己依 `helper.toml` 排程執行備份與維護，拿掉 Windows 工作排程器。

**Architecture:** 純計算的排程規則放在 `gui/src/model/autorun.rs`；App 層級的狀態（`Layout`、`OpsState`、排程器、設定）改由 gpui `Global` 持有，視窗關閉不影響它們；`QuitMode::Explicit` 讓程式在沒有視窗時繼續執行。工作列圖示用 `tray-icon`，單一實體用鎖檔＋本機 TCP 喚醒，通知用 Windows toast，登入時啟動寫 `HKCU\…\Run`。lib 與 CLI 移除 `src/schedule.rs` 與 `schedule`／`unschedule`。

**Tech Stack:** Rust（lib edition 2021、GUI edition 2024，`rust-version = "1.89"`）、GPUI（gpui-kit 0.9 → gpui-pre 0.3.11）、`tray-icon`、`tauri-winrt-notification`（Windows）、`winreg`（Windows）、`toml`、jiff 0.2。

**Spec:** `docs/superpowers/specs/2026-11-10-gui-resident-scheduler-design.md`（以下稱「設計」）。

## Global Constraints

- 目標平台 Windows；macOS 只用來開發。CI 在 windows-latest 跑 `cargo test --workspace`。Windows 專屬程式碼在 Mac 上以 `cargo check --target x86_64-pc-windows-msvc --lib --bins` 檢查（README「在非 Windows 平台開發」）。
- 不需要管理員權限：登入時啟動寫 `HKCU`，單一實體與通知都用一般使用者權限。
- 畫面與通知用字一律正式、精簡的書面語；本計畫中寫出的字句逐字使用。
- 「所有功能正常，異常時也顯示 error」：排程器、設定讀寫、登入時啟動、通知、單一實體的任何失敗都要顯示在畫面上或寫進 `gui.log`（`applog::line`），不得靜默。
- 寬限沿用 `rustic_helper::job::OVERDUE_GRACE_HOURS`（2 小時）。
- 錯過的排程不補跑（設計 §2）；排程觸發的作業 `manual: false`。
- 同一個 job 同時只有一個 GUI 作業（`ops::can_start` 不變）。
- GUI 測試用 `#[::core::prelude::v1::test]`。
- 不得執行 `cargo fmt`（本 repo 不是 rustfmt 格式，會改到無關檔案）。改檔用 Edit／Write。
- 啟動 GUI 測試時只能 `… & PID=$!` 並只結束該 PID；不得用 pkill／killall／pgrep 結束行程（使用者自己的視窗會被關掉）。截圖方法見 `~/.claude/projects/-Users-frank-Programming-rustic-tool/memory/gui-screenshot.md`。
- 這台 Mac 的 shell 若找不到 `cargo`，用 `~/.cargo/bin/cargo`。
- 註解規則見 `~/.claude/CLAUDE.md`「註解撰寫規則」。

## Review Focus

1. 登入自動啟動與使用者手動點開幾乎同時發生 → 只有一個實體在排程，另一個把視窗叫出來後結束（Task 3 `second_acquire_is_secondary_and_can_wake_primary`）。
2. 睡眠或程式沒開，醒來／開啟時排程時刻已過：超過寬限不執行、寬限內執行；被擋下而等待超過寬限的那一次仍會執行（Task 1 `missed_beyond_grace_is_skipped`、`within_grace_runs`、`pending_survives_past_grace`）。
3. 程式執行中修改 `helper.toml` 的排程或刪除、改名 job → 下一次 tick 依新排程重算，不 panic、不對已刪除的 job 執行（Task 5 `plan_tick_follows_edits_and_removed_jobs`）。
4. 排程時間到時 CLI 正在跑同一 job 的備份或 seed → 等它結束後執行一次，不重複（Task 1 `running_task_counts_as_started`、Task 5 `blocked_slot_waits_then_runs_once`）。
5. exe 被搬到別的位置後重新開啟 → 登入時啟動的登錄值更新為新路徑（Task 6 `run_value_quotes_path_and_background_flag`，啟動時一律重寫）。

---

## 檔案結構

| 檔案 | 責任 |
|---|---|
| `gui/src/model/autorun.rs`（新） | 排程規則的純函式：基準時間、下一個時刻、到期判斷 |
| `src/schedule.rs`（刪） | Windows 工作排程器 |
| `src/main.rs`、`src/verbs/{manage,doctor,run,new}.rs`、`src/job.rs` | 拿掉 schedule 相關指令、檢查與名稱 |
| `gui/src/model/{overview,job}.rs`、`gui/src/ui/{overview,job}.rs` | 拿掉註冊狀態，改為「已 init」與下次執行 |
| `gui/src/app.rs`（新） | App 層級狀態（Global）、開啟主視窗、結束流程 |
| `gui/src/instance.rs`（新） | 單一實體鎖與喚醒 |
| `gui/src/tray.rs`（新）、`gui/assets/tray.png`（新） | 工作列圖示與選單 |
| `gui/src/ui/scheduler.rs`（新） | 排程器 entity：計時、觸發 `OpsState::start`、狀態查詢 |
| `gui/src/settings.rs`（新）、`gui/src/autostart.rs`（新）、`gui/src/ui/settings.rs`（新） | 使用者設定檔、登入時啟動、設定畫面 |
| `gui/src/notify.rs`（新） | 失敗通知與第一次關閉提示 |
| `gui/src/main.rs`、`gui/src/ui/ops.rs`、`gui/src/ui/actions.rs` | 啟動流程、`manual` 參數、Finished 事件帶開始時間 |
| `README.md`、`DESIGN.md` | 文件 |

---

### Task 1: 排程規則（`gui/src/model/autorun.rs`）

**Files:**
- Create: `gui/src/model/autorun.rs`
- Modify: `gui/src/model/mod.rs`

**Interfaces:**
- Consumes: `rustic_helper::job::{Schedule, OVERDUE_GRACE_HOURS}`（`Schedule::next_after(&self, after: DateTime) -> DateTime`）、`history::{TaskRecord, TaskKind}`、`task::RunningTask`、`model::overview::parse`（時間字串 → `DateTime`）。
- Produces:
  - `pub fn base_time(history: &[TaskRecord], running: &[RunningTask], kind: TaskKind, fallback: DateTime) -> DateTime`：該種作業最近一次開始時間（`kind == Backup` 時 Backup 與 Seed 都算；`Maintain` 只看 Maintain）；手動與排程都算；執行中的也算；都沒有時回 `fallback`。
  - `pub fn first_slot(s: &Schedule, base: DateTime, now: DateTime) -> DateTime`：`t = s.next_after(base)`，當 `t + 寬限 < now` 時 `t = s.next_after(t)`，回傳第一個不早於 `now − 寬限` 的時刻。
  - `pub enum Decision { Idle { next: DateTime }, Due { slot: DateTime } }`
  - `pub fn decide(s: &Schedule, base: DateTime, now: DateTime, pending: Option<DateTime>) -> Decision`：`pending == Some(p)` 且 `base < p` → `Due { slot: p }`（等待中的那一次不受寬限限制）；否則 `slot = first_slot(..)`，`slot <= now` → `Due`，否則 `Idle { next: slot }`。

- [ ] **Step 1: 寫失敗的測試**（固定 `now`，手寫 `Schedule::parse`）

```rust
/// 失敗代表 every N days 每次重開程式就往後推，永遠不執行。
#[::core::prelude::v1::test]
fn every_n_days_uses_last_run_not_app_start() {
    // every 3 days 02:00；base = 11/01 02:00（上次執行）；now = 11/04 02:30 → Due { slot: 11/04 02:00 }
}

/// 失敗代表睡眠或關機錯過超過寬限的排程仍被補跑。
#[::core::prelude::v1::test]
fn missed_beyond_grace_is_skipped() {
    // daily 03:00；base = 11/08 03:00；now = 11/09 06:00 → Idle { next: 11/10 03:00 }
}

/// 失敗代表醒來時還在寬限內的排程沒有執行。
#[::core::prelude::v1::test]
fn within_grace_runs() {
    // daily 03:00；base = 11/08 03:00；now = 11/09 04:30 → Due { slot: 11/09 03:00 }
}

/// 失敗代表被互斥擋下、等了超過寬限的那一次被丟掉。
#[::core::prelude::v1::test]
fn pending_survives_past_grace() {
    // daily 03:00；base = 11/08 03:00；pending = Some(11/09 03:00)；now = 11/09 07:00 → Due { slot: 11/09 03:00 }
    // 同樣資料但 base = 11/09 06:10（已經執行）→ Idle { next: 11/10 03:00 }
}

/// 失敗代表手動執行或 CLI 正在跑的任務沒有被當成「已開始」，排程會重複執行。
#[::core::prelude::v1::test]
fn running_task_counts_as_started() {
    // history：backup 11/08 03:00；running：seed started 11/09 02:50 → base_time(Backup) == 11/09 02:50
    // base_time(Maintain) 不受 seed 影響；history 與 running 都空 → fallback
}
```

- [ ] **Step 2: 執行確認失敗** — Run: `cargo test -p rustic-helper-gui autorun::`；Expected: 編譯失敗（模組不存在）
- [ ] **Step 3: 實作上述四個函式與 `Decision`**；`mod.rs` 加 `pub mod autorun;`（Task 5 接上前可用 `#[expect(dead_code)]`，附可查證的理由）
- [ ] **Step 4: 執行確認通過** — 同上；Expected: 5 passed
- [ ] **Step 5: Commit**

```bash
git add gui/src/model/autorun.rs gui/src/model/mod.rs
git commit -m "GUI model：內建排程的規則（基準時間、寬限內才執行、等待中的不丟）"
```

---

### Task 2: 移除 Windows 工作排程器

**Files:**
- Delete: `src/schedule.rs`
- Modify: `src/lib.rs`、`src/main.rs`（刪 `Schedule`／`Unschedule` 子指令與 `LogonType` import）、`src/verbs/manage.rs`（刪 `schedule_job`、`unschedule_job`、`list` 的「已註冊」行）、`src/verbs/doctor.rs`（刪排程檢查）、`src/verbs/run.rs`（`remove` 不再移除排程）、`src/job.rs`（刪 `backup_task_name`、`maintain_task_name`、`task_names`）、`src/verbs/new.rs`（下一步）、`Cargo.toml`（只有 schedule.rs 用到的 Windows 依賴，例如 COM 相關 crate 與 features，一併移除）、`gui/src/model/overview.rs`、`gui/src/model/job.rs`、`gui/src/ui/overview.rs`、`gui/src/ui/job.rs`

**Interfaces:**
- Produces:
  - `JobRow`：刪除 `schedule: ScheduleState`、`maint_sched_state: ScheduleState`；新增 `pub initialized: bool`（`paths.password_file().is_file()`）。刪除 `ScheduleState`、`schedule_flag`、`real_scheduled`（或同等的註冊查詢）。
  - `day_cells` 的 `registered: bool` 參數改名為 `scheduled: bool`，`load_row` 傳 `initialized && helper.toml 讀得到`。
  - `JobRow::abnormal()`：拿掉排程註冊兩項，其餘不變；`initialized == false` 不算異常。
  - `maint_state` 的 `registered` 參數同樣改為 `scheduled`。
  - job 頁概況刪除「排程狀態」一列（Task 5 加回「下次執行」）。

`new` 結束時的「接下來」改為（逐字）：

```
接下來：
  1. rustic-helper doctor --job {name}
  2. rustic-helper init   --job {name}     # 建立 repository（沿用既有 repo 就跳過，改放入原本的密碼檔）
  3. rustic-helper export --job {name} --to <離線位置>
完成 init 後，開著 rustic-helper GUI 就會依 helper.toml 的時間自動備份；也可以在 GUI 按「立即備份」。
```

- [ ] **Step 1: 改測試**：刪除只測排程 XML／註冊的測試；更新 `overview` 測試裡的 `row(...)` helper 與 `maint_unregistered_is_abnormal`（改為 `not_initialized_is_not_abnormal`：`initialized: false` → `!abnormal()`、該列 `day_cells` 全部不是 `Missed`）。
- [ ] **Step 2: 執行確認失敗** — Run: `cargo test --workspace`；Expected: 編譯失敗
- [ ] **Step 3: 實作刪除與改名**；`grep -rn "schedule::\|LogonType\|task_name\|ScheduleState\|排程未註冊\|不支援排程" src gui/src` 只剩與 `job::Schedule` 無關的 0 筆
- [ ] **Step 4: 執行確認通過** — Run: `cargo test --workspace`、`cargo clippy --workspace --all-targets`、`cargo check --target x86_64-pc-windows-msvc --lib --bins`；Expected: 全部通過、無警告
- [ ] **Step 5: Commit**

```bash
git add -A src gui/src Cargo.toml Cargo.lock
git commit -m "移除 Windows 工作排程器：刪 schedule／unschedule 與註冊狀態，改以是否已 init 判斷可否排程"
```

---

### Task 3: App 層級狀態、視窗與結束流程、單一實體

**Files:**
- Create: `gui/src/app.rs`、`gui/src/instance.rs`
- Modify: `gui/src/main.rs`、`gui/src/ui/ops.rs`

**Interfaces:**
- Produces:
  - `instance.rs`：
    - `pub enum Instance { Primary(Primary), Secondary }`；`pub struct Primary`（持有鎖檔 handle 與 listener）
    - `pub fn acquire(root: &Path) -> std::io::Result<Instance>`：對 `root/gui.lock` 取 `File::try_lock`；成功 → 綁 `127.0.0.1:0`，把 port 寫入 `root/gui.port`（暫存檔＋rename）→ `Primary`；`WouldBlock` → `Secondary`。
    - `impl Primary { pub fn wake_requests(&self) -> smol::channel::Receiver<()> }`：listener 執行緒每收到一行 `show` 就送一個 `()`。
    - `pub fn wake_primary(root: &Path) -> std::io::Result<()>`：讀 `gui.port`、連線、送 `show\n`。
  - `app.rs`：
    - `pub struct AppState { pub layout: Option<Layout>, pub ops: Entity<OpsState>, main: Option<WindowHandle<Shell>> }`，`impl Global for AppState`。
    - `pub fn show_main_window(cx: &mut App)`：已有視窗就 `activate_window`，否則以現有 `WindowOptions` 開新的 `Shell`。
    - `pub fn request_quit(cx: &mut App)`：沒有作業與還原在跑 → `cx.quit()`；否則先 `show_main_window`，在該視窗 prompt（逐字）`有作業正在執行，結束程式將中止作業。`，按鈕 `中止並結束`、`取消`；確認後沿用現有流程（`process::kill_all`、等候最多 `ABORT_WAIT`、`cx.quit()`）。
  - `Shell::new` 改為從 `cx.global::<AppState>()` 取 `layout` 與 `ops`，不再自己建立 `OpsState`。
  - 啟動參數 `--background`：不開主視窗。

規則：
- `main` 用 `gpui_kit::application().with_quit_mode(QuitMode::Explicit)`。macOS 的 `on_reopen`（點 Dock）→ `show_main_window`。
- 關閉視窗：還原正在進行時 prompt（逐字）`還原進行中，請待完成後再關閉視窗。`，按鈕 `確定`，不關閉；否則直接關閉視窗，不呼叫 `kill_all`，作業照常在背景執行。刪除 `confirm_close_when_busy` 裡關視窗即 `kill_all` 的分支與其註解。
- `Layout` 取得失敗時不做單一實體檢查，照常開視窗並顯示現有的錯誤。`acquire` 失敗（非 WouldBlock）寫 `gui.log` 並照常啟動。
- 第二個實體：`wake_primary` 後立即結束（失敗寫 `gui.log`）。

- [ ] **Step 1: 寫失敗的測試**（`instance.rs`，tempdir）

```rust
/// 失敗代表同時開兩個 GUI 都會排程（同一 job 備份兩次），或第二個叫不出第一個的視窗。
#[::core::prelude::v1::test]
fn second_acquire_is_secondary_and_can_wake_primary() {
    // a = acquire(dir) → Primary；b = acquire(dir) → Secondary
    // wake_primary(dir) 成功，a.wake_requests() 在 2 秒內收到一個 ()
    // drop(a) 後 acquire(dir) → Primary
}
```

並更新 `main.rs` 既有的 `close_confirm_covers_home_ops_and_restore`：改為測「結束程式需要確認」＝作業或還原進行中；「關閉視窗需要確認」＝只有還原進行中。

- [ ] **Step 2: 執行確認失敗** — Run: `cargo test -p rustic-helper-gui instance::`
- [ ] **Step 3: 實作**
- [ ] **Step 4: 執行確認通過** — Run: `cargo test --workspace`、`cargo clippy --workspace --all-targets`、`cargo check --target x86_64-pc-windows-msvc --lib --bins`
- [ ] **Step 5: Mac 手動確認**：啟動 → 關閉視窗 → 行程仍在（`ps -p $PID`）；再執行一次 binary → 原視窗出現、第二個行程結束；`--background` 啟動時沒有視窗。
- [ ] **Step 6: Commit**

```bash
git add gui/src
git commit -m "GUI：關閉視窗不結束程式，狀態改為 App 層級；只允許一個實體，重複開啟時叫出原視窗"
```

---

### Task 4: 工作列圖示

**Files:**
- Create: `gui/src/tray.rs`、`gui/assets/tray.png`（32×32，簡單的圖形即可）
- Modify: `gui/Cargo.toml`（`tray-icon`）、`gui/src/main.rs`

**Interfaces:**
- Consumes: Task 3 的 `show_main_window`、`request_quit`。
- Produces: `pub fn install(cx: &mut App) -> anyhow::Result<Tray>`；`Tray` 持有 `TrayIcon`，由 `AppState` 保存（drop 即移除圖示）。

規則：
- 提示文字 `rustic-helper`；選單兩項（逐字）`開啟`、`結束`；左鍵點圖示＝`開啟`。
- `tray-icon` 的事件從它的 receiver 轉進 gpui（背景執行緒轉 `smol::channel`，前景 `cx.spawn` 讀取後呼叫 `show_main_window`／`request_quit`）。
- 建立失敗：寫 `gui.log`，並在總覽頂端以錯誤面板顯示 `無法建立工作列圖示：<原因>`（此時關閉視窗後無法再叫出視窗，所以這個錯誤要明顯）。
- 實作前先讀 `tray-icon` 的文件確認：Windows 上需要所在執行緒有訊息迴圈（GPUI 的主執行緒有）、macOS 上必須在主執行緒於事件迴圈啟動後建立；把查證結果寫進 commit 訊息或回報。

- [ ] **Step 1: 實作並接上 `main`**（`install` 在 `run` 回呼內呼叫）
- [ ] **Step 2: 執行** — Run: `cargo test --workspace`、`cargo clippy --workspace --all-targets`、`cargo check --target x86_64-pc-windows-msvc --lib --bins`
- [ ] **Step 3: Mac 手動確認**：選單列出現圖示；選單有 `開啟`、`結束`；關閉視窗後選 `開啟` 視窗回來；選 `結束` 行程結束；有作業執行中時選 `結束` 會出現確認。截圖選單列圖示。
- [ ] **Step 4: Commit**

```bash
git add gui/Cargo.toml Cargo.lock gui/src gui/assets
git commit -m "GUI：工作列圖示（開啟、結束）"
```

---

### Task 5: 排程器

**Files:**
- Create: `gui/src/ui/scheduler.rs`
- Modify: `gui/src/ui/ops.rs`、`gui/src/ui/actions.rs`（`manual` 參數）、`gui/src/app.rs`（`AppState` 加 `scheduler`）、`gui/src/ui/overview.rs`、`gui/src/ui/job.rs`、`gui/src/model/job.rs`、`gui/src/model/overview.rs`

**Interfaces:**
- Consumes: Task 1 全部；Task 2 `JobRow.initialized`；Task 3 `AppState`。
- Produces:
  - `OpsState::start(&mut self, job: String, kind: OpKind, cli_running: &[RunningTask], manual: bool, cx) -> Result<(), String>`；`actions::spawn(layout, job, kind, manual)`。GUI 按鈕一律 `true`。
  - `OpsEvent::Finished` 增加 `started: jiff::civil::DateTime`（作業開始時間，供 Task 7）。
  - `scheduler.rs`：
    - `pub enum SlotView { Next(DateTime), Waiting { reason: String }, NotInitialized, Unreadable(String) }`
    - `pub struct Scheduler`（entity）；`pub fn new(layout: Option<Layout>, ops: Entity<OpsState>, cx) -> Self`
    - `pub fn slot(&self, job: &str, kind: TaskKind) -> Option<&SlotView>`、`pub fn health(&self) -> Result<(), String>`
    - 純函式 `pub fn plan_tick(jobs: &[JobInput], pending: &HashMap<(String, TaskKind), DateTime>, now: DateTime) -> Vec<Action>`，`JobInput { name, schedule: Result<Job, String>, initialized, history: Vec<TaskRecord>, running: Vec<RunningTask> }`，`Action::{Start { job, kind, slot }, Show { job, kind, view: SlotView }}`——讓排程判斷可在沒有 gpui 的情況下測試。
  - `TICK = 30 秒`〔計畫決定：排程精度到分鐘即可，30 秒讓「到點」最多晚半分鐘〕。

規則：
- 每次 tick 在背景讀取 `job_names`、每個 job 的 `helper.toml`、歷程、`task::running`、密碼檔是否存在，前景呼叫 `plan_tick`，再依 `Action` 執行 `ops.start(…, manual: false)` 或更新狀態。
- `Start` 被 `can_start` 拒絕 → 該 slot 放進 `pending`，`SlotView::Waiting { reason }`（`reason` 為 `can_start` 的字句）；之後每次 tick 重試。`base_time >= pending slot` 時移除（手動執行取代排程，設計 §3.2）。
- `helper.toml` 讀不到 → `Unreadable(錯誤第一行)`，不排程；未 init → `NotInitialized`，不排程；job 從清單消失 → 移除它的 pending 與狀態。
- `health()`：讀 job 清單失敗，或 tick 的背景工作失敗 → `Err(原因)`；連續 3 個 TICK 沒有完成一次 tick → `Err("排程器沒有回應")`。
- 顯示（逐字）：
  - job 頁概況新增兩列 `下次備份`、`下次維護`：`Next` → `M/D HH:MM`（今天寫 `今天 HH:MM`）；`Waiting` → `排程等待中：<reason>`；`NotInitialized` → `尚未 init，不排程`；`Unreadable` → `helper.toml 無法讀取：<原因>`（紅字）。
  - 總覽與 job 頁的 `立即備份`／`立即維護` 按鈕：該 slot `Waiting` 且沒有作業在跑時，按鈕文字為 `排程等待中`（仍可按，按下即手動執行）。
  - 總覽摘要：`health()` 為 `Err(e)` 時摘要改為 `✘ 排程器異常：<e>`，優先於其他摘要。
- 排程器只在 Primary 實體建立（Task 3）。

- [ ] **Step 1: 寫失敗的測試**（`scheduler.rs`，只測 `plan_tick`）

```rust
/// 失敗代表排程時間到了沒有啟動，或未 init、helper.toml 壞掉的 job 被排程。
#[::core::prelude::v1::test]
fn plan_tick_starts_due_and_skips_unready() {
    // a：daily 03:00、已 init、上次 11/08 03:00，now 11/09 03:00:20 → Start { a, Backup, 11/09 03:00 }
    // b：未 init → Show NotInitialized；c：schedule Err → Show Unreadable
}

/// 失敗代表程式開著時改了排程或刪了 job，排程器仍照舊執行或 panic。
#[::core::prelude::v1::test]
fn plan_tick_follows_edits_and_removed_jobs() {
    // a 的 backup 從 daily 03:00 改成 daily 05:00，now 03:30 → 不 Start，Show Next(今天 05:00)
    // pending 裡有已刪除 job 的項目 → 不產生該 job 的 Action
}

/// 失敗代表被 CLI 任務擋下的排程被丟掉或執行兩次。
#[::core::prelude::v1::test]
fn blocked_slot_waits_then_runs_once() {
    // pending (a, Backup) = 11/09 03:00；running 有 a 的 backup（started 02:50，早於 slot）→ 仍 Start（由 can_start 決定是否等待）
    // 之後 history 多一筆 a backup started 03:40 → 不 Start、pending 應移除（Action 或回傳值表達）
}
```

- [ ] **Step 2: 執行確認失敗** — Run: `cargo test -p rustic-helper-gui scheduler::`
- [ ] **Step 3: 實作**（含 `manual` 參數、`started` 欄位、UI 顯示；移除 Task 1 的 `#[expect(dead_code)]`）
- [ ] **Step 4: 執行確認通過** — Run: `cargo test --workspace`、`cargo clippy --workspace --all-targets`、`cargo check --target x86_64-pc-windows-msvc --lib --bins`
- [ ] **Step 5: Mac 手動確認**（scratchpad 的假 job，排程設成幾分鐘後）：時間到自動開始備份、總覽出現 `⟳ 備份中`、歷程 `manual: false`；排程時間到時先手動跑一個 verify → 按鈕顯示 `排程等待中`、verify 結束後自動開始備份。
- [ ] **Step 6: Commit**

```bash
git add gui/src
git commit -m "GUI：內建排程器（到點執行、被擋下時等待、下次執行時間與排程器異常顯示）"
```

---

### Task 6: 使用者設定、登入時啟動、設定畫面

**Files:**
- Create: `gui/src/settings.rs`、`gui/src/autostart.rs`、`gui/src/ui/settings.rs`
- Modify: `gui/Cargo.toml`（`toml`；Windows：`winreg`）、`gui/src/app.rs`、`gui/src/main.rs`、`gui/src/ui/mod.rs`（`Screen::Settings`）、`gui/src/ui/overview.rs`（上方列加 `設定`）

**Interfaces:**
- Produces:
  - `settings.rs`：`#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)] pub struct Settings { pub autostart: bool, pub close_hint_shown: bool }`（`#[serde(default)]`，`autostart` 預設 `true`）；`pub fn load(root: &Path) -> anyhow::Result<Settings>`（檔案 `root/settings.toml`，不存在 → 預設值）；`pub fn save(root: &Path, s: &Settings) -> anyhow::Result<()>`（暫存檔＋rename）。
  - `autostart.rs`：`pub fn supported() -> bool`（只有 Windows 為 true）；`pub fn run_value(exe: &Path) -> String`（`"<exe>" --background`）；`pub fn apply(enabled: bool) -> anyhow::Result<()>`（Windows：`HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 的值 `rustic-helper`，啟用時寫入 `run_value(current_exe)`，停用時刪除；其他平台 no-op）。
  - `AppState` 加 `settings: Settings`（讀取失敗時為預設值，並保留錯誤供設定畫面與總覽顯示）。

規則：
- 啟動時（Primary）`apply(settings.autostart)`，讓 exe 搬動後路徑自動更新；失敗寫 `gui.log` 並在設定畫面顯示。
- `settings.toml` 解析失敗：不覆寫該檔；設定畫面顯示 `設定檔無法讀取：<原因>`，開關停用。
- 設定畫面（逐字）：標題 `設定`；一列 `登入時啟動` ＋開關；不支援時開關停用並顯示 `此平台不支援`；儲存或寫登錄失敗時顯示紅字原因。返回鍵 `← 總覽`。

- [ ] **Step 1: 寫失敗的測試**

```rust
/// 失敗代表第一次使用時登入時啟動沒有預設開啟，或設定存不回去。
#[::core::prelude::v1::test]
fn settings_default_and_round_trip() {
    // load(空目錄) == Settings { autostart: true, close_hint_shown: false }
    // save 後 load 相同；壞掉的 settings.toml → Err，且檔案內容未被改動
}

/// 失敗代表 exe 路徑含空白時登入啟動失敗，或自動啟動時跳出視窗。
#[::core::prelude::v1::test]
fn run_value_quotes_path_and_background_flag() {
    // run_value(Path::new(r"C:\Program Files\rh\rustic-helper-gui.exe")) == r#""C:\Program Files\rh\rustic-helper-gui.exe" --background"#
}
```

- [ ] **Step 2: 執行確認失敗** — Run: `cargo test -p rustic-helper-gui settings:: autostart::`
- [ ] **Step 3: 實作**
- [ ] **Step 4: 執行確認通過** — Run: `cargo test --workspace`、`cargo clippy --workspace --all-targets`、`cargo check --target x86_64-pc-windows-msvc --lib --bins`
- [ ] **Step 5: Mac 手動確認**：設定畫面顯示 `此平台不支援`；`settings.toml` 寫壞後開啟 → 顯示原因、檔案未被覆寫。
- [ ] **Step 6: Commit**

```bash
git add gui/Cargo.toml Cargo.lock gui/src
git commit -m "GUI：設定畫面與登入時啟動（預設開啟，可關閉）"
```

---

### Task 7: 失敗通知與第一次關閉提示

**Files:**
- Create: `gui/src/notify.rs`
- Modify: `gui/Cargo.toml`（Windows：`tauri-winrt-notification`）、`gui/src/app.rs`、`gui/src/main.rs`

**Interfaces:**
- Consumes: Task 5 `OpsEvent::Finished { job, kind, result, started }`；Task 6 `Settings.close_hint_shown`、`settings::save`；Task 3 `show_main_window`。
- Produces:
  - `pub fn failed_task(history: &[TaskRecord], kind: TaskKind, since: DateTime) -> Option<&TaskRecord>`：`started >= since` 的該種任務中最晚的一筆（純函式）。
  - `pub fn failure_toast(job: &str, kind: OpKind, rec: Option<&TaskRecord>, err: &str) -> (String, String)`：標題 `<job> 備份失敗`／`<job> 維護失敗`，內文 `rec.reason`，沒有就 `rec.error`，再沒有就 `err` 第一行。
  - `pub fn show(title: &str, body: &str, on_click: Option<Box<dyn FnOnce() + Send>>) -> anyhow::Result<()>`：Windows 用 `tauri-winrt-notification`（點擊回呼用其 activated 回呼）；其他平台寫 `gui.log` 後回 `Ok`。

規則：
- 只處理 `kind` 為 `Backup`／`Maintain` 且 `result` 為 `Err` 的 `Finished`；成功不通知；verify、空間用量不通知。
- 點擊：經 channel 回到 gpui → `show_main_window` → `Screen::Tasks { job: Some(job), select: rec.map(id), back: Back::Overview }`；`rec` 為 `None` 時只開總覽。
- 第一次關閉主視窗且 `close_hint_shown == false`：通知（逐字）標題 `rustic-helper 仍在背景執行`，內文 `排程會照常進行。要結束程式，請使用工作列圖示的「結束」。`；之後存 `close_hint_shown = true`。
- 通知失敗寫 `gui.log`（通知本身就是提示，不另外彈窗）。
- 實作前讀 `tauri-winrt-notification` 文件確認未封裝（unpackaged）程式可用的 App ID 與 activated 回呼在程式執行中能收到；結果寫進回報。

- [ ] **Step 1: 寫失敗的測試**

```rust
/// 失敗代表點通知打開的不是失敗的那一次，或通知內文沒有白話原因。
#[::core::prelude::v1::test]
fn failure_toast_picks_this_run() {
    // history：backup 10:00 Failed reason "舊的"、backup 14:00 Failed reason "已達 Google Drive 每日上傳上限，次日自動恢復"
    // failed_task(…, Backup, since 13:59).id == 14:00 那筆
    // failure_toast("photos", Backup, Some(rec), "x") == ("photos 備份失敗", "已達 Google Drive 每日上傳上限，次日自動恢復")
    // rec None → 內文為 err 第一行
}
```

- [ ] **Step 2: 執行確認失敗** — Run: `cargo test -p rustic-helper-gui notify::`
- [ ] **Step 3: 實作**
- [ ] **Step 4: 執行確認通過** — Run: `cargo test --workspace`、`cargo clippy --workspace --all-targets`、`cargo check --target x86_64-pc-windows-msvc --lib --bins`
- [ ] **Step 5: Commit**

```bash
git add gui/Cargo.toml Cargo.lock gui/src
git commit -m "GUI：備份與維護失敗發通知（點擊進任務頁）；第一次關閉視窗提示仍在背景執行"
```

---

### Task 8: 文件

**Files:**
- Modify: `README.md`、`DESIGN.md`

- [ ] **Step 1: README**：刪除「6. 註冊排程」一節與指令表的 `schedule`、`unschedule`；`remove` 的說明拿掉「與排程」；新增 GUI 常駐的說明：登入時啟動（設定畫面可關，預設開啟）、按 X 收到工作列、從工作列「結束」、只開一個、錯過的排程不補跑、未 init 的 job 不排程、失敗通知、`下次備份`／`下次維護` 與 `排程等待中`。總覽的異常規則拿掉「排程未註冊」，加上「排程器異常」。「在非 Windows 平台開發」一節的「排程 XML」「工作排程的 COM 呼叫」改為現在的 Windows 專屬部分（登入時啟動、通知、工作列）。尚未實測的部分改為列出 Windows 上的工作列、通知、登入時啟動。
- [ ] **Step 2: DESIGN.md**：決策 5、15、18、19 與 §3.7、§8、§10 中關於工作排程器的內容改寫為「GUI 常駐排程」並指向設計文件；§12 的併發段落補一句「同一 job 的備份與維護由 GUI 排程器互斥」。不改 §12 的錯開排程時間。
- [ ] **Step 3: 檢查** — `grep -n "schedule\|工作排程\|排程未註冊" README.md DESIGN.md` 只剩描述歷史或指向新設計的句子
- [ ] **Step 4: Commit**

```bash
git add README.md DESIGN.md
git commit -m "README、DESIGN：改為 GUI 常駐排程"
```

---

## Windows 驗收（推上去讓 CI 產出 exe 之後，由使用者執行）

1. 第一次開啟：工作列出現圖示；設定畫面 `登入時啟動` 為開啟；登錄 `HKCU\…\Run\rustic-helper` 指向這個 exe 並帶 `--background`。
2. 按 X：視窗關閉、出現一次「仍在背景執行」通知；再按 X 不再通知；工作列 `開啟` 叫回視窗。
3. 再點一次 exe：沒有第二個圖示，原視窗出現。
4. 把某 job 的備份排程改成兩分鐘後：時間到自動備份，總覽顯示進度；完成後格子今天變綠。
5. 把來源改成不存在的路徑並等排程：跳出失敗通知，點擊打開該次任務。
6. 登出再登入：沒有跳出視窗，工作列有圖示；排程照常。
7. 有備份在跑時從工作列 `結束`：出現確認，確認後中止，任務顯示「已中止」。
8. 關閉 `登入時啟動`：登錄值被刪除；登出再登入後程式沒有啟動。
