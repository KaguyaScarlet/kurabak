# 內建更新 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Kurabak 啟動時與每 24 小時檢查 GitHub 最新 Release，以右下角卡片與頁腳提示，按一下即下載、驗證、替換 exe 並重新啟動。

**Architecture:** `gui/src/update.rs` 放純邏輯與網路（解析 Release、比較版本、下載、SHA-256 驗證），以可注入的 base URL 用假伺服器測試。`gui/src/ui/updater.rs` 的 `Updater` entity 持有更新狀態、定時檢查與更新流程，存在 `AppState`；頁腳與卡片由 Shell 在所有畫面底部繪製。更新期間 `OpsState` 凍結，拒絕啟動任何作業；替換用 `self-replace`，新版以 `--updated` 啟動並等候舊版釋放單一實體鎖。

**Tech Stack:** Rust、GPUI（gpui-kit 0.11）、ureq 3（既有）、sha2（新增至 GUI，核心已用 0.10）、semver 1、self-replace 1.5。

**Spec:** `docs/superpowers/specs/2026-11-30-self-update-design.md`

## Global Constraints

- repo 固定為 `KaguyaScarlet/kurabak`；API：`https://api.github.com/repos/KaguyaScarlet/kurabak/releases/latest`。
- Release asset 名稱：`kurabak.exe`、`kurabak.exe.sha256`（內容為 SHA-256 十六進位字串，可帶結尾換行或 `  kurabak.exe`）。
- 程式版本：`env!("CARGO_PKG_VERSION")`（GUI crate）；兩個 `Cargo.toml` 版本號一致。
- 定時檢查間隔 24 小時；不提供關閉自動檢查的設定。
- 不送 Windows 通知；不看 pre-release；不做降版。
- GUI 畫面文字一律書面語、引號用「」（CLAUDE.md「畫面文字」）；只寫進 `gui.log` 的不受限。
- 新依賴的 rust-version 不得高於 1.89（`gui/Cargo.toml`）；在 `Cargo.toml` 旁註明（比照既有寫法）。
- 改碼後跑 `cargo fmt --all`（CI 會檢查）。

## Review Focus

1. **檢查時斷線或 GitHub 回 403（匿名額度用完）／404（repo 尚未公開或沒有 Release）**：頁腳顯示「無法檢查更新：原因」，不浮出卡片，程式其餘功能不受影響。→ Task 2 測試 404 與 403。
2. **下載到一半斷線、或 sha256 不符**：暫存檔刪除，舊版繼續執行，頁腳「更新失敗：原因」，作業凍結解除。→ Task 2 測試截斷下載；Task 1 測試 sha 不符；Task 6 測試失敗後解凍。
3. **下載期間排程時間到、或使用者按「立即備份」**：作業被拒絕，不得啟動後再被終止。→ Task 3 測試凍結時 `start`／`start_export` 被拒。
4. **新版啟動時舊版還持有 `gui.lock`**：新版等鎖，不得叫出舊視窗後結束。→ Task 4 測試鎖晚釋放仍取得 Primary。
5. **按下更新後才開始的還原**：替換前若有還原或作業，仍要先詢問；不得在未詢問的情況下終止。→ Task 6：詢問改在下載驗證完成、替換之前（見該 task 說明）。

---

### Task 1: 版本比較、Release 解析、SHA-256 驗證、是否浮出卡片

**Files:**
- Create: `gui/src/update.rs`
- Modify: `gui/src/main.rs`（`mod update;`）、`gui/Cargo.toml`（加 `semver = "1"`、`sha2 = "0.10"`）

**Interfaces:**
- Produces（全在 `gui/src/update.rs`）：
  - `pub const API: &str = "https://api.github.com/repos/KaguyaScarlet/kurabak/releases/latest";`
  - `pub const EXE_ASSET: &str = "kurabak.exe";` `pub const SHA_ASSET: &str = "kurabak.exe.sha256";`
  - `#[derive(Clone, Debug, PartialEq)] pub struct Release { pub version: semver::Version, pub html_url: String, pub exe_url: String, pub sha256_url: String }`
  - `pub fn current() -> semver::Version`（解析 `CARGO_PKG_VERSION`）
  - `pub fn parse_release(json: &str) -> anyhow::Result<Release>`：取 `tag_name`（去掉開頭 `v`）、`html_url`、`assets[].name/browser_download_url`；缺任一個 asset 時 Err，訊息含缺少的檔名。
  - `pub fn is_newer(current: &semver::Version, release: &Release) -> bool`
  - `pub fn should_pop(release: &semver::Version, dismissed: Option<&str>, manual: bool) -> bool`：`manual` 為 true 一律 true；否則 `dismissed` 不等於該版本字串才 true。
  - `pub fn verify_sha256(path: &Path, sha_file: &str) -> anyhow::Result<()>`：取 `sha_file` 第一個以空白分隔的 token，不分大小寫比對；不符時 Err「檔案驗證不符」。

- [ ] **Step 1: 寫失敗的測試**（`update.rs` 內 `#[cfg(test)] mod tests`，每個測試附 doc 說明何時會失敗）

```rust
#[test] fn parse_release_reads_tag_and_assets() {
    let r = parse_release(r#"{"tag_name":"v0.3.0","html_url":"https://h",
      "assets":[{"name":"kurabak.exe","browser_download_url":"https://e"},
                {"name":"kurabak.exe.sha256","browser_download_url":"https://s"}]}"#).unwrap();
    assert_eq!(r, Release { version: semver::Version::new(0,3,0), html_url: "https://h".into(),
        exe_url: "https://e".into(), sha256_url: "https://s".into() });
}
#[test] fn parse_release_requires_both_assets() {
    let e = parse_release(r#"{"tag_name":"v0.3.0","html_url":"h","assets":[{"name":"kurabak.exe","browser_download_url":"e"}]}"#).unwrap_err();
    assert!(format!("{e:#}").contains("kurabak.exe.sha256"));
}
#[test] fn newer_compares_semver() {
    // 0.10.0 > 0.9.0（字串比較會錯）；相同版本不算新版
    let rel = |v: &str| Release { version: v.parse().unwrap(), html_url: String::new(), exe_url: String::new(), sha256_url: String::new() };
    assert!(is_newer(&"0.9.0".parse().unwrap(), &rel("0.10.0")));
    assert!(!is_newer(&"0.3.0".parse().unwrap(), &rel("0.3.0")));
    assert!(!is_newer(&"0.4.0".parse().unwrap(), &rel("0.3.0")));
}
#[test] fn pop_once_per_version_unless_manual() {
    let v = semver::Version::new(0,3,0);
    assert!(should_pop(&v, None, false));
    assert!(!should_pop(&v, Some("0.3.0"), false));
    assert!(should_pop(&v, Some("0.2.0"), false));
    assert!(should_pop(&v, Some("0.3.0"), true));
}
#[test] fn verify_sha256_accepts_sha256sum_format_and_rejects_mismatch() {
    // 內容 "abc" 的 SHA-256
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("f"); std::fs::write(&p, "abc").unwrap();
    let h = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    verify_sha256(&p, &format!("{h}\n")).unwrap();
    verify_sha256(&p, &format!("{}  kurabak.exe\n", h.to_uppercase())).unwrap();
    assert!(format!("{:#}", verify_sha256(&p, &"0".repeat(64)).unwrap_err()).contains("檔案驗證不符"));
}
```

- [ ] **Step 2: 執行確認失敗**：`cargo test -p kurabak update::` → 編譯失敗（函式未定義）。
- [ ] **Step 3: 實作上述函式**；JSON 以 `serde` derive 的私有 struct 解析。
- [ ] **Step 4: 執行確認通過**：`cargo test -p kurabak update::` → 5 passed。
- [ ] **Step 5: Commit**：`git commit -m "更新：解析 Release、比較版本與驗證 SHA-256"`

---

### Task 2: 取得最新 Release 與下載

**Files:**
- Modify: `gui/src/update.rs`

**Interfaces:**
- Consumes: Task 1 的 `Release`、`parse_release`。
- Produces:
  - `pub fn fetch_latest(api: &str) -> anyhow::Result<Release>`：GET，header `Accept: application/vnd.github+json`、`User-Agent: kurabak/<版本>`；逾時 15 秒（比照 `notify/telegram.rs` 的 agent 設定，`http_status_as_error(false)`）。404 → Err「找不到 Release」；403 → Err「GitHub 拒絕存取（可能超過查詢次數上限）」；其他非 200 → Err 含 HTTP 狀態。
  - `pub fn fetch_text(url: &str) -> anyhow::Result<String>`（取 sha256 檔）
  - `pub fn download(url: &str, dest: &Path, progress: impl FnMut(u64, Option<u64>)) -> anyhow::Result<()>`：串流寫入 `dest`，每讀一塊回報（已下載, Content-Length）；整體逾時不設，連線與讀取各 30 秒；實際位元組數少於 Content-Length 時 Err「下載不完整」；任何失敗都刪除 `dest`。

- [ ] **Step 1: 寫失敗的測試**：沿用 `notify/telegram.rs` 測試的 `fake_api` 寫法（一次性 `TcpListener`），放進 `update.rs` 測試模組。
  - `fetch_latest_parses_200`：回 Task 1 的 JSON → `version == 0.3.0`，且請求列為 `GET /...`、含 `User-Agent: kurabak/`。
  - `fetch_latest_404_and_403_have_reasons`：404 → 訊息含「找不到 Release」；403 → 含「查詢次數上限」。
  - `download_writes_file_and_reports_progress`：回 1000 bytes、`Content-Length: 1000` → 檔案大小 1000、最後一次 progress 為 `(1000, Some(1000))`。
  - `truncated_download_fails_and_removes_file`：宣告 `Content-Length: 1000` 但只送 10 bytes 後關閉 → Err 含「下載不完整」，`dest` 不存在。
- [ ] **Step 2: 執行確認失敗**：`cargo test -p kurabak update::` → 新測試編譯失敗。
- [ ] **Step 3: 實作三個函式**。
- [ ] **Step 4: 執行確認通過**：`cargo test -p kurabak update::` → 9 passed。
- [ ] **Step 5: Commit**：`git commit -m "更新：取得最新 Release 與下載"`

---

### Task 3: 更新期間凍結作業

**Files:**
- Modify: `gui/src/ui/ops.rs`

**Interfaces:**
- Produces（`OpsState`）：
  - `pub fn set_frozen(&mut self, frozen: bool, cx: &mut Context<Self>)`
  - `pub fn running_list(&self) -> Vec<(String, &'static str)>`：執行中與建立備份包中的 job 名稱與作業標籤（`OpKind::label()`），依 job 名稱排序。
- 內部：`Ops` 加 `frozen: bool`；`Ops::start` 與 `Ops::start_export` 開頭檢查，凍結時回 `Err(UPDATING)`，`const UPDATING: &str = "正在更新，無法啟動作業";`。排程器與按鈕都經這兩處，不另改排程器。

- [ ] **Step 1: 寫失敗的測試**（`ops.rs` 測試模組）
  - `frozen_rejects_every_start`：`ops.frozen = true` 後 `start("a", OpKind::Backup, at)` 與 `start_export("a", at)` 都是 `Err(UPDATING)`；`frozen = false` 後可啟動。
  - `running_list_includes_exports_sorted`：`b` 備份中、`a` 建立備份包中 → `[("a", OpKind::Export.label()), ("b", OpKind::Backup.label())]`（`running_list` 的純邏輯放在 `Ops` 上測）。
- [ ] **Step 2: 執行確認失敗**：`cargo test -p kurabak ops::` → 編譯失敗。
- [ ] **Step 3: 實作**。
- [ ] **Step 4: 執行確認通過**：`cargo test -p kurabak ops::`。
- [ ] **Step 5: Commit**：`git commit -m "更新期間拒絕啟動作業"`

---

### Task 4: 更新後重啟等候單一實體鎖

**Files:**
- Modify: `gui/src/instance.rs`、`gui/src/main.rs`

**Interfaces:**
- Produces:
  - `instance.rs`：`pub fn acquire_waiting(root: &Path, attempts: u32, every: Duration) -> io::Result<Instance>`：重試 `acquire`，取得 Primary 即回傳；用完次數仍為 Secondary 時回傳 `Ok(Instance::Secondary)`。
  - `main.rs`：`pub const UPDATED_ARG: &str = "--updated";`。帶此參數時改用 `acquire_waiting(root, 100, 100ms)`（等候上限 10 秒），並寫 `gui.log`「更新後重新啟動」；仍是 Secondary 時照原本流程叫出既有視窗後結束。

- [ ] **Step 1: 寫失敗的測試**（`instance.rs`）
  - `acquire_waiting_gets_lock_released_later`：先 `acquire` 取得 Primary，另一執行緒 300ms 後 drop 它；`acquire_waiting(root, 20, 50ms)` 回傳 Primary。
  - `acquire_waiting_gives_up_as_secondary`：持有 Primary 不放，`acquire_waiting(root, 3, 10ms)` 回傳 Secondary。
- [ ] **Step 2: 執行確認失敗**：`cargo test -p kurabak instance::` → 編譯失敗。
- [ ] **Step 3: 實作 `acquire_waiting` 與 `main` 的參數分支**。
- [ ] **Step 4: 執行確認通過**：`cargo test -p kurabak instance::`。
- [ ] **Step 5: Commit**：`git commit -m "更新後重啟時等候舊版釋放單一實體鎖"`

---

### Task 5: 檢查更新、頁腳、浮動卡片、設定頁按鈕

**Files:**
- Create: `gui/src/ui/updater.rs`
- Modify: `gui/src/ui/mod.rs`、`gui/src/app.rs`（`AppState` 加 `pub updater: Entity<Updater>`，`new` 中建立）、`gui/src/main.rs`（Shell render）、`gui/src/settings.rs`（`pub dismissed_update: Option<String>`，預設 None）、`gui/src/ui/settings.rs`、`gui/src/app.rs`（`pub fn set_dismissed_update(version: String, cx: &mut App)`，比照 `set_dark_mode` 的錯誤處理，失敗只寫 `gui.log`）

**Interfaces:**
- Consumes: Task 1 `Release`、`is_newer`、`should_pop`；Task 2 `fetch_latest`。
- Produces（`gui/src/ui/updater.rs`）：
  - `#[derive(Clone, Debug, PartialEq)] pub enum Status { Idle, Checking, UpToDate, Available(Release), Downloading { version: semver::Version, percent: Option<u8> }, CheckFailed(String), UpdateFailed { release: Release, reason: String } }`
  - `pub struct Updater { pub status: Status, pub card: bool, ... }`
  - `pub const CHECK_EVERY: Duration = Duration::from_secs(24 * 60 * 60);`
  - `impl Updater { pub fn new(cx: &mut Context<Self>) -> Self; pub fn check(&mut self, manual: bool, cx: &mut Context<Self>); pub fn dismiss(&mut self, cx: &mut Context<Self>) }`
    - `new` 啟動迴圈：立即 `check(false)`，之後每 `CHECK_EVERY`。檢查在 `background_spawn` 執行 `fetch_latest(update::API)`；`Checking` 中再呼叫 `check` 直接忽略；`Downloading` 中不檢查。
    - 結果：新版 → `Available`，`card = should_pop(.., settings.dismissed_update, manual)`；非新版 → `UpToDate`；失敗 → `CheckFailed(原因)`，`card = false`，原因寫 `gui.log`。
    - `dismiss`：`card = false`，`app::set_dismissed_update(版本)`。
  - `pub fn footer_text(status: &Status) -> (String, Option<FooterAction>)`，`pub enum FooterAction { Update, Retry }`。文字（書面語，逐字）：
    - `Idle`／`UpToDate`：「已是最新版本」（Idle 時也顯示，啟動瞬間即開始檢查）
    - `Checking`：「正在檢查更新…」
    - `Available(r)`：「有新版本 v{r.version}」＋ `Update`
    - `Downloading`：「正在下載 v{version}… {percent}%」（percent 為 None 時省略百分比）
    - `CheckFailed(e)`：「無法檢查更新：{e}」＋ `Retry`
    - `UpdateFailed{reason,..}`：「更新失敗：{reason}」＋ `Update`
  - `pub fn render_footer(cx: &mut App) -> AnyElement`、`pub fn render_card(cx: &mut App) -> Option<AnyElement>`：卡片只在 `card && matches!(status, Available(_))` 時出現。卡片標題「發現新版本 v{新}」，內文「目前版本 v{目前}。更新後將自動重新啟動。」，按鈕「版本說明」（`cx.open_url(html_url)`）、「稍後」（`dismiss`）、「立即更新」。頁腳「更新」與卡片「立即更新」都呼叫 `Updater::start_update(&mut self, window: &mut Window, cx: &mut Context<Self>)`；本 task 先以只寫 `gui.log`「尚未實作更新」的空殼定義它，Task 6 實作。頁腳左側「Kurabak v{目前}」。
- Shell render 改為：`v_flex().size_full()` → 畫面（`flex_1`, `min_h_0`）＋ 頁腳；卡片以 `absolute().right_3().bottom(頁腳高度+間距)` 疊在上層，動畫沿用 `ui::fade_in`。Shell 需 `cx.observe(&updater)` 以重繪。
- 設定頁：新增「更新」區塊，顯示「目前版本 v{目前}」與「檢查更新」按鈕（`check(true)`；`Checking`／`Downloading` 時 disabled）。
- 「只有工作列圖示時不提示」：卡片只畫在主視窗，視窗未開時不需額外處理；開窗時依當下 `card` 顯示。

- [ ] **Step 1: 寫失敗的測試**（`updater.rs`）
  - `footer_text_for_each_status`：逐一斷言上列七種狀態的文字與 action（`Available` 0.3.0 → `("有新版本 v0.3.0", Some(Update))`；`Downloading{0.3.0, Some(42)}` → `"正在下載 v0.3.0… 42%"`；`CheckFailed("連線逾時")` → `("無法檢查更新：連線逾時", Some(Retry))`）。
  - `settings.rs` 的 `settings_default_and_round_trip`：補上 `dismissed_update` 的預設 None 與存取往返。
- [ ] **Step 2: 執行確認失敗**：`cargo test -p kurabak updater:: settings::` → 編譯失敗。
- [ ] **Step 3: 實作 Updater、頁腳、卡片、設定頁按鈕與 Shell 版面**。
- [ ] **Step 4: 執行確認通過**：`cargo test -p kurabak`；`cargo clippy --workspace --all-targets` 無警告。
- [ ] **Step 5: 目視確認**：在 macOS 以沙箱資料目錄啟動（`KURABAK_ROOT`、`KURABAK_RUSTIC_CONFIG_DIR` 指到 scratchpad），repo 尚未公開時頁腳應顯示「無法檢查更新：找不到 Release」與「重試」，截圖確認頁腳在總覽與設定頁都出現。
- [ ] **Step 6: Commit**：`git commit -m "檢查更新：頁腳、右下角卡片與設定頁按鈕"`

---

### Task 6: 執行更新

**Files:**
- Modify: `gui/src/ui/updater.rs`、`gui/src/app.rs`（把 `busy` 改為 `pub(crate)`，供更新流程共用）、`gui/Cargo.toml`（`self-replace = "1.5"`，註明 rust-version 1.63）

**Interfaces:**
- Consumes: Task 2 `download`、`fetch_text`；Task 1 `verify_sha256`；Task 3 `set_frozen`、`running_list`；Task 4 `UPDATED_ARG`；`app::busy`、`app::ABORT_WAIT`（改為 `pub(crate)`）、`kurabak_core::process::kill_all`。
- Produces:
  - `impl Updater { pub fn start_update(&mut self, window: &mut Window, cx: &mut Context<Self>) }`（頁腳「更新」與卡片「立即更新」都呼叫它）
  - `pub fn confirm_message(running: &[(String, &str)], restoring: bool) -> Option<String>`：無作業且非還原 → None；否則逐行列出，例如「「d-drive」正在備份。」，還原為「還原正在進行。」，最後一行固定「更新需要重新啟動，將終止上述作業。」。

**流程**（順序是本 task 的決定，與設計 §7 的差異見說明）：
1. `ops.set_frozen(true)`；狀態 `Downloading`，`card = false`。
2. 背景執行：`fetch_text(sha256_url)` → `download(exe_url, <exe 目錄>/kurabak.exe.download, 進度回報)` → `verify_sha256`。進度經 channel 回 GPUI 更新 percent。
3. 驗證完成後才檢查 `app::busy`：有作業或還原時以 `window.prompt(PromptLevel::Warning, confirm_message(..), None, &["終止並更新", "取消"])` 詢問。取消 → 刪暫存檔、`set_frozen(false)`、狀態回 `Available`。
   - 說明：設計寫「按下時詢問」，改為「替換前詢問」：下載期間才開始的還原（不經 OpsState，凍結擋不住）也會被問到，且只問一次。
4. 同意（或本來就沒有作業）：`kill_all()`，等 `busy` 為 false（最多 `ABORT_WAIT`，比照 `request_quit`）。
5. `self_replace::self_replace(暫存檔)`，刪暫存檔；`std::process::Command::new(current_exe).arg(UPDATED_ARG).spawn()`；`applog` 記錄後 `cx.quit()`。
6. 第 2、5 步任一步失敗：刪暫存檔、`set_frozen(false)`、狀態 `UpdateFailed{release, reason}`，寫 `gui.log`；已終止的作業不重跑。替換已成功但 spawn 失敗時，原因寫「已更新，但無法重新啟動，請手動開啟 Kurabak」且不結束程式。
- macOS（`cfg!(not(windows))`）：`start_update` 直接設 `UpdateFailed{reason: "此平台不支援自動更新"}`，不下載。

- [ ] **Step 1: 寫失敗的測試**
  - `confirm_message_lists_ops_and_restore`：`[]`,false → None；`[("d-drive","備份")]`,false → 含「「d-drive」正在備份。」與「將終止上述作業」；`[]`,true → 含「還原正在進行。」。
- [ ] **Step 2: 執行確認失敗**：`cargo test -p kurabak updater::confirm` → 編譯失敗。
- [ ] **Step 3: 實作 `confirm_message` 與 `start_update`**。
- [ ] **Step 4: 執行確認通過**：`cargo test -p kurabak`；`cargo clippy --workspace --all-targets`。
- [ ] **Step 5: Commit**：`git commit -m "執行更新：下載、驗證、替換並重新啟動"`

---

### Task 7: CI 發版檢查與文件

**Files:**
- Modify: `.github/workflows/build.yml`、`README.md`、`Cargo.toml` 與 `gui/Cargo.toml`（不改版本號，只確認一致）

**Interfaces:**
- Consumes: Task 1 的 asset 名稱。

- [ ] **Step 1: `release` job 加檢查**：checkout 後以 shell 讀 `gui/Cargo.toml` 的 `version`，與 `${GITHUB_REF_NAME#v}` 比較，不符即 `exit 1` 並印出兩者；同時比對根目錄 `Cargo.toml` 的版本。
- [ ] **Step 2: 產生 sha256**：下載 artifact 後 `sha256sum kurabak.exe > kurabak.exe.sha256`，`files:` 改為兩個檔案。
- [ ] **Step 3: README**：新增「更新」一節（啟動時與每 24 小時檢查、頁腳與卡片、更新時終止作業的詢問）與「發版」一節（兩個 `Cargo.toml` 改版本 → commit → 推 `vX.Y.Z` tag；repo 須為 `KaguyaScarlet/kurabak` 且公開）。
- [ ] **Step 4: 驗證**：`grep -n 'sha256sum\|GITHUB_REF_NAME' .github/workflows/build.yml` 有輸出；在本機以 `GITHUB_REF_NAME=v0.1.0` 執行該段檢查腳本 → 通過，`v0.9.9` → 失敗。
- [ ] **Step 5: Commit**：`git commit -m "CI：發版時檢查版本並附上 SHA-256"`

---

## 驗收（Windows，手動）

1. repo 改名為 `KaguyaScarlet/kurabak` 並公開；發 `v0.1.0`（含本功能）。
2. 安裝 v0.1.0，`gui/Cargo.toml` 改 0.1.1 發版 → 啟動後右下角出現卡片、頁腳有「更新」。
3. 按「稍後」→ 重啟程式不再浮出卡片，頁腳仍提示；設定頁「檢查更新」→ 卡片再出現。
4. 備份進行中按「立即更新」→ 出現詢問；取消 → 備份繼續；同意 → 備份終止、程式以 v0.1.1 重啟並開啟視窗。
5. 斷網時按「檢查更新」→ 頁腳顯示原因與「重試」。
