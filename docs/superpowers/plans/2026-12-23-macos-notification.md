# macOS 系統通知 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 備份或維護失敗時，macOS 顯示可點擊的系統通知；使用者沒有允許通知時看得出來。

**Architecture:** `notify` 改為平台檔案。macOS 以 gpui 的 `show_system_notification` 顯示，點擊目標編碼在 tag 中，
由 `on_system_notification_response` 解回，經既有的 channel 開啟畫面。權限的查詢與請求另放 `notify/permission.rs`，
直接呼叫 `UNUserNotificationCenter`，設定頁顯示其狀態。

**Tech Stack:** gpui-kit 0.11（gpui-pre 0.3.14）、`objc2-user-notifications` 0.3、`objc2-foundation` 0.3、`objc2` 0.6、`block2` 0.6（都已在 `Cargo.lock`）、`serde_json`。

**Spec:** `docs/superpowers/specs/2026-12-23-macos-notification-design.md`

## Global Constraints

- Windows 的通知行為不得改變，包括點擊「仍在背景執行」沒有動作。
- 呼叫端（`app.rs`）不判斷平台。cfg 只用 `windows`／`unix`，macOS 專屬者用 `target_os = "macos"`，不新增 `not(windows)`。
- 不是從 `.app` 執行時（`NSBundle::mainBundle().bundleIdentifier()` 為 `None`），不得呼叫 `UNUserNotificationCenter`，否則系統會中止程式。
- `permission::status()` 與 `permission::request()` 會阻塞，`request()` 要等到使用者回答才返回；不得在主執行緒呼叫，`request()` 也不得佔用 gpui 的背景執行緒池，以 `std::thread::spawn` 執行。
- 不做：通知按鈕、音效、成功通知、測試通知按鈕。
- GUI 畫面文字用書面語與「」；註解與測試 doc 遵循 `~/.claude/CLAUDE.md`。GUI 測試屬性為 `#[::core::prelude::v1::test]`。
- cargo 不在預設 PATH：`export PATH="$HOME/.cargo/bin:$PATH"`。改碼後跑 `cargo fmt --all`。
- 執行 GUI 測試一律以 `KURABAK_ROOT`、`KURABAK_RUSTIC_CONFIG_DIR` 指向暫存目錄，且 `settings.toml` 含 `autostart = false`。
- 系統權限的詢問只能由使用者回答，不得代為點擊。
- 不 push。commit 訊息結尾加 `Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>`。

## Review Focus

- 通知中心留有舊格式或損壞的 tag，使用者點擊它：開啟總覽，不得 panic → Task 1 測試。
- 同一任務連續失敗：各自保留，點擊各自開啟對應的那一次 → Task 1 測試（tag 不同）。
- 使用者一直沒有回答權限詢問：畫面照常可用，失敗訊息仍寫進 `gui.log` → Task 2 Step 3。
- `cargo run` 開啟設定頁、關閉視窗、發生失敗：不得中止程式 → Task 2 Step 3、Task 4 Step 3。
- 點擊通知時該任務已被移除：不得 panic → Task 3 Step 4。

---

### Task 1: `notify` 拆成平台檔案，macOS 改用 gpui 的通知

**Files:**
- Move: `gui/src/notify.rs` → `gui/src/notify/mod.rs`
- Create: `gui/src/notify/windows.rs`、`gui/src/notify/unix.rs`
- Modify: `gui/src/app.rs`（`install_notifications`、`notify_failure`、`close_hint`）

**Interfaces:**
- Produces（`notify`）：

```rust
/// 點擊通知後開啟的畫面。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Target {
    /// 執行紀錄頁，選取 `task`（`TaskRecord::id`）。
    Task { job: String, task: String },
    Overview,
}

/// 程式啟動時呼叫一次，早於任何通知。
pub fn install(clicks: Sender<Target>, cx: &mut App);
/// `on_click` 為 None 時，點擊在 Windows 上沒有動作，在 macOS 上開啟總覽。
pub fn show(title: &str, body: &str, on_click: Option<(Target, Sender<Target>)>, cx: &mut App) -> anyhow::Result<()>;

fn encode_tag(target: &Target, unique: &str) -> String;
fn decode_tag(tag: &str) -> Target;
```

`imp::install` 與 `imp::show` 簽名相同，以既有的 `#[cfg_attr(…, path = …)] mod imp;` 選取。

- [ ] **Step 1: 寫測試**（`notify/mod.rs`，所有平台都執行）

```rust
/// 失敗代表點擊通知開啟的不是該次執行，或同一任務連續失敗時後一則取代前一則
/// （macOS 以 tag 辨識通知，相同即取代）。
#[::core::prelude::v1::test]
fn tag_round_trips_and_is_unique_per_notification() {
    let task = Target::Task { job: "d-drive".into(), task: "backup-20261223-140000".into() };
    for t in [task.clone(), Target::Overview] {
        assert_eq!(decode_tag(&encode_tag(&t, "a")), t);
        assert_ne!(encode_tag(&t, "a"), encode_tag(&t, "b"));
    }
}

/// 失敗代表點擊其他版本留在通知中心的通知時，程式中止或沒有反應。
#[::core::prelude::v1::test]
fn unknown_tag_opens_overview() {
    for tag in ["", "d-drive", "{}", r#"{"target":{"Job":"x"},"unique":"1"}"#] {
        assert_eq!(decode_tag(tag), Target::Overview, "{tag}");
    }
}
```

- [ ] **Step 2: 執行，確認失敗**

Run: `cargo test -p kurabak notify`
Expected: 編譯失敗，找不到 `Target`、`encode_tag`、`decode_tag`

- [ ] **Step 3: 實作**

- tag 為 JSON：`{"target": <Target>, "unique": <字串>}`；`unique` 取目前時間，精確到奈秒。
- `windows.rs`：搬移現有的 `win` 模組，內容不變；`install` 不做事；`on_click` 為 `Some((target, tx))` 時，
  點擊以 `tx.try_send(target)` 送出，失敗時沿用現有的 log「點擊通知：程式正在結束，不開啟視窗」。
- `unix.rs`：
  - `install`：`cx.on_system_notification_response`，將 `decode_tag(&response.tag)` 送進 `clicks`，失敗時寫同一句 log。
  - `show`：`cx.show_system_notification`，`actions` 為空，`on_click` 為 None 時目標是 `Target::Overview`。
    不是從 `.app` 執行時 gpui 不做事；Task 2 才加上 log，此步先保留現有的 `通知（此平台不顯示）` log。
- `app.rs`：channel 的型別改為 `Target`，`open_screen` 前轉為 `Screen`：
  `Task` → `Screen::Tasks { job: Some(job), select: Some(task), back: Back::Overview }`，`Overview` → `Screen::Overview`。
  `close_hint` 傳 `None`。
- `encode_tag`、`decode_tag` 在 Windows 上標註 `#[cfg_attr(windows, allow(dead_code))]`，比照 `autostart/mod.rs`。

- [ ] **Step 4: 執行，確認通過**

Run: `cargo test -p kurabak`、`cargo clippy --workspace --all-targets`
Expected: 全部通過，沒有新的警告

- [ ] **Step 5: Commit** `macOS 以 gpui 的系統通知顯示失敗與背景執行提示`

---

### Task 2: 權限的查詢與請求

**Files:**
- Create: `gui/src/notify/permission.rs`（`#[cfg(target_os = "macos")] pub mod permission;`）
- Modify: `gui/Cargo.toml`、`gui/src/notify/unix.rs`、`gui/src/app.rs`（`show_main_window`）

**Interfaces:**
- Produces（`notify::permission`）：

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Permission {
    Allowed,
    /// 使用者拒絕，或允許但關閉了提示。
    Denied,
    Undecided,
    /// 系統拒絕請求，例如程式不在「應用程式」資料夾。
    Rejected,
    /// 不是從 `.app` 執行。
    NoBundle,
}
pub fn status() -> Permission;          // 阻塞
pub fn request() -> Permission;         // 阻塞至使用者回答；結果寫進 gui.log
pub fn request_once();                  // 每個行程只在第一次呼叫時，以新執行緒執行 request()
pub fn settings_url() -> String;
fn classify(auth: UNAuthorizationStatus, alert: UNNotificationSetting) -> Permission;
```

`Cargo.toml`（`[target.'cfg(target_os = "macos")'.dependencies]`，附 rust-version 註解，比照既有寫法）：

```toml
objc2 = "0.6"
block2 = "0.6"
objc2-foundation = { version = "0.3", default-features = false, features = ["std", "NSBundle", "NSError", "NSString"] }
objc2-user-notifications = { version = "0.3", default-features = false, features = ["std", "block2", "UNNotificationSettings", "UNUserNotificationCenter"] }
```

- [ ] **Step 1: 寫測試**

```rust
/// 失敗代表使用者關閉通知時設定頁仍顯示「已允許」，或尚未回答時不會再次請求。
#[::core::prelude::v1::test]
fn classify_authorization() {
    use {UNAuthorizationStatus as A, UNNotificationSetting as S};
    assert_eq!(classify(A::Authorized, S::Enabled), Permission::Allowed);
    assert_eq!(classify(A::Provisional, S::Enabled), Permission::Allowed);
    assert_eq!(classify(A::Authorized, S::Disabled), Permission::Denied);
    assert_eq!(classify(A::Denied, S::Disabled), Permission::Denied);
    assert_eq!(classify(A::NotDetermined, S::NotSupported), Permission::Undecided);
}

/// 失敗代表 `cargo run` 查詢或請求權限時，系統中止程式（測試執行檔同樣不在 `.app` 內）。
#[::core::prelude::v1::test]
fn outside_bundle_never_reaches_notification_center() {
    assert_eq!(status(), Permission::NoBundle);
    assert_eq!(request(), Permission::NoBundle);
}
```

- [ ] **Step 2: 執行，確認失敗；再實作**

- 呼叫方式已確認可編譯：`RcBlock::new` 搭配 `std::sync::mpsc` 等候結果；`requestAuthorizationWithOptions_completionHandler`
  使用 `Alert | Sound`（與 gpui 相同），`getNotificationSettingsWithCompletionHandler` 讀 `authorizationStatus()` 與 `alertSetting()`。
- `request()` 得到錯誤時，以 `static AtomicBool` 記住；此後 `status()` 查得 `Undecided` 時回傳 `Rejected`。請求成功時清除。
- `settings_url()`：`x-apple.systempreferences:com.apple.Notifications-Settings.extension?id=<bundle identifier>`，
  identifier 於執行時取自 `NSBundle`；取不到時省略 `?id=…`。
- `show_main_window` 成功開啟新視窗後呼叫 `request_once()`（以 `#[cfg(target_os = "macos")]` 包住該行）。
- `unix.rs` 的 `show`：
  - 送出通知後，以新執行緒查詢 `status()`；不是 `Allowed` 時寫 `gui.log`：`通知未顯示（<狀態>）：<標題>：<內文>`。
  - 移除 Task 1 保留的 `通知（此平台不顯示）` log。
  - 狀態文字：`未允許`、`尚未決定`、`系統不接受`、`不是從 .app 執行`。

Run: `cargo test -p kurabak`、`cargo clippy --workspace --all-targets`
Expected: 全部通過，沒有新的警告

- [ ] **Step 3: 確認 `target/debug/kurabak` 不受影響**

以暫存目錄啟動，開啟再關閉視窗。
Expected: 程式仍在執行；`gui.log` 有 `通知未顯示（不是從 .app 執行）：Kurabak 仍在背景執行…`。

- [ ] **Step 4: Commit** `macOS 首次開啟視窗時請求通知權限，未允許時將內容寫入 gui.log`

---

### Task 3: 以 `.app` 確認通知可用（需要使用者操作）

設計文件列出的最大風險。通知無法顯示或無法點擊時，**停止計畫**並與使用者討論。

**Files:** 無（只產生測試用的檔案）

- [ ] **Step 1: 準備測試用的 App**

暫時將 `gui/Cargo.toml` 的 `identifier` 改為 `io.github.kaguyascarlet.kurabak.dev`、`name` 改為 `Kurabak Dev`，
以 debug 執行檔用 `cargo bundle --format osx --binary-path target/debug/kurabak --package kurabak` 打包後還原。
不同的 identifier 使測試不影響使用者已安裝的 Kurabak 及其權限。
將產出放到 `~/Applications/KurabakDev/`（該子資料夾已存在時先詢問）。

暫存資料目錄中準備一個必定失敗的任務：可通過「檢查設定」，但 repo 指向不存在的 `/Volumes/…`。
以 `launchctl setenv` 暫時設定 `KURABAK_ROOT` 與 `KURABAK_RUSTIC_CONFIG_DIR`，讓由通知啟動的程式也使用暫存目錄；測試後以 `launchctl unsetenv` 清除。

- [ ] **Step 2: 請使用者操作並回報**

1. 開啟 Kurabak Dev，在右上角的詢問按「允許」。
2. 對測試任務按「立即備份」，看到失敗通知後點擊它：開啟執行紀錄頁並選取該次執行。
3. 再失敗一次，先關閉視窗，再從通知中心點擊：開啟視窗並選取該次執行。
4. 再失敗一次，結束 Kurabak Dev，再從通知中心點擊：程式啟動並選取該次執行。

- [ ] **Step 3: 確認由 LaunchAgent 啟動時可用**

以暫時的 plist（標籤 `test.kurabak.dev`，內容比照 `launch_agent_plist`，另加環境變數）`launchctl bootstrap`，
由使用者觸發一次失敗並確認通知出現。之後 `launchctl bootout`。

- [ ] **Step 4: 任務已移除時點擊通知**

移除測試任務後點擊留下的通知：程式不中止，執行紀錄頁沒有選取項目或顯示既有的錯誤。

- [ ] **Step 5: 清除並記錄**

`launchctl unsetenv`、刪除 `~/Applications/KurabakDev/` 與暫存目錄。將結果寫回設計文件的「風險」。

- [ ] **Step 6: Commit** `設計文件：記錄通知顯示與點擊的實測結果`

---

### Task 4: 設定頁的「通知」區塊

**Files:**
- Create: `gui/src/ui/notify_permission.rs`（macOS 專屬，比照 `ui/disk_access.rs`）
- Modify: `gui/src/ui/mod.rs`、`gui/src/ui/settings.rs`

**Interfaces:**
- Consumes: `notify::permission::{Permission, status, request, settings_url}`
- Produces:

```rust
/// 狀態文字與說明；`None` 為查詢中。
fn texts(p: Option<Permission>) -> (&'static str, &'static str);
pub fn notify_permission_section(
    p: Option<Permission>,
    on_open: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Div;
```

| 狀態 | 狀態文字 | 顏色 | 說明 |
|---|---|---|---|
| `None` | 查詢中… | `muted_foreground` | 備份或維護失敗時顯示通知。 |
| `Allowed` | 已允許 | `foreground` | 備份或維護失敗時顯示通知。 |
| `Denied` | 未允許 | `warning` | 備份或維護失敗時將不會顯示通知。請於系統設定允許 Kurabak 傳送通知。 |
| `Undecided` | 尚未決定 | `warning` | 同 `Denied` |
| `Rejected` | 無法使用 | `warning` | 系統不允許此程式傳送通知。請確認 Kurabak 位於「應用程式」資料夾，並重新開啟。 |
| `NoBundle` | 無法使用 | `muted_foreground` | 從原始碼執行時無法顯示通知。 |

- [ ] **Step 1: 寫測試**

```rust
/// 失敗代表通知不會顯示時，設定頁沒有說明，或已允許時仍要求使用者處理。
#[::core::prelude::v1::test]
fn only_allowed_promises_notifications() {
    let help = |p| texts(Some(p)).1;
    assert_eq!(texts(Some(Permission::Allowed)), ("已允許", "備份或維護失敗時顯示通知。"));
    for p in [Permission::Denied, Permission::Undecided] {
        assert!(help(p).contains("請於系統設定允許"), "{p:?}");
    }
    assert!(help(Permission::Rejected).contains("「應用程式」資料夾"));
    assert!(help(Permission::NoBundle).contains("從原始碼執行"));
}
```

- [ ] **Step 2: 執行，確認失敗；再實作**

- 標題「通知」，版面與 `disk_access_section` 相同。`NoBundle` 時不顯示「開啟系統設定」。
- `SettingsView` 加入 `#[cfg(target_os = "macos")] notify_permission: Option<Permission>`。查詢以 `cx.background_spawn` 執行
  `status()`，完成後更新並重繪；建立頁面時一次，`cx.observe_window_activation` 且視窗為使用中時再一次。
- 「開啟系統設定」：開啟 `settings_url()`；狀態為 `Undecided` 時另以 `std::thread::spawn` 執行 `request()`。
- 區塊放在 Telegram 區塊之前。

Run: `cargo test -p kurabak`、`cargo clippy --workspace --all-targets`
Expected: 全部通過，沒有新的警告

- [ ] **Step 3: 目視**

以 `target/debug/kurabak` 截圖：顯示「無法使用」與「從原始碼執行時無法顯示通知。」。
再依 Task 3 Step 1 的方式打包，請使用者確認：已允許時顯示「已允許」；按「開啟系統設定」到達該程式的通知設定；
關閉通知後切回，變為「未允許」。

- [ ] **Step 4: Commit** `設定頁顯示通知權限的狀態`

---

### Task 5: 文件

**Files:**
- Modify: `README.md`

- [ ] **Step 1: 修改**

- 「失敗通知」：「跳出 Windows 通知」改為「跳出系統通知」；補上 macOS 首次開啟時的詢問、錯過時到設定頁的「通知」重新允許、
  橫幅數秒後消失但留在通知中心，可在系統設定將樣式改為「提示」使其停留；macOS 上結束程式後仍可從通知中心點擊開啟。
- 「在 Mac 上安裝」：在授予完整磁碟取用權限之前，加上允許通知。
- 「在 macOS 上開發與使用」：「尚未支援」移除「失敗通知」；「macOS 上失敗通知只寫進 `gui.log`」改為從原始碼執行時才如此。
- 「尚未實測」：依 Task 3 的結果調整。

- [ ] **Step 2: 檢查**

Run: `grep -n '失敗通知\|此平台不顯示' README.md gui/src -r`
Expected: 沒有殘留的舊說法

- [ ] **Step 3: Commit** `文件加入 macOS 通知的說明`

---

### 完成後

1. 完整檢查：`cargo fmt --all --check`、`cargo clippy --workspace --all-targets`、`cargo test --workspace`、
   `cargo check --target x86_64-pc-windows-msvc --lib`。
2. 使用者同意後 push。`notify/windows.rs` 無法在 macOS 編譯，須由 CI 的 Windows job 確認。
3. 發佈前請使用者在 Windows 確認失敗通知與點擊行為不變（驗收第 8 項）。
