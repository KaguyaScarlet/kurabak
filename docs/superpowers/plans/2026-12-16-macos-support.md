# macOS 支援（第一階段）Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 讓 Kurabak 在 macOS（Apple Silicon）上能建立任務、備份、中止、還原，並訂下平台程式碼的組織慣例。

**Architecture:** 平台差異依設計文件的「平台程式碼慣例」處理：行為差異放 `windows.rs`／`unix.rs` 由
`#[cfg_attr(..., path = ...)] mod imp;` 選取；可資料化的寫成帶 `Os` 參數的純函式；單一值用成對 `#[cfg]` 常數。
新增 core 模組 `tools` 統一決定子行程的 PATH 與 rustic 執行檔，GUI 設定頁可覆寫。

**Tech Stack:** Rust（core 2021 edition、GUI 2024 edition、MSRV 1.89、toolchain 1.100.0）、gpui-kit 0.11、
`which` 8（已在 Cargo.lock）、`libc` 0.2（Unix）。

**Spec:** `docs/superpowers/specs/2026-12-10-macos-support-design.md`

## Global Constraints

- cfg 分支只用 `windows` 與 `unix`；`unix` 分支內容以 macOS 為準。只有 macOS 才有的功能（完整磁碟取用權限）用 `target_os = "macos"`。不新增 `not(windows)`。
- 不用 trait 物件做平台抽象；不建立集中的 `platform` 模組。
- `notify`、`autostart`、`updater` 本階段不動。
- 不保留向後相容：`KURABAK_RUSTIC_EXE` 環境變數刪除（Task 4），不留相容層。
- GUI 畫面文字一律書面語、引號用「」（CLAUDE.md「畫面文字」）；只寫進 `gui.log` 的不受限。
- 註解遵循 `~/.claude/CLAUDE.md` 的註解規則；測試的 doc comment 寫「什麼情況下會失敗」。
- GUI crate 的測試屬性沿用 `#[::core::prelude::v1::test]`（gpui 的 prelude 另有 `test` 巨集），core 用 `#[test]`。
- 改碼後跑 `cargo fmt --all`（CI 會檢查）。
- Windows 專屬程式碼在 macOS 上以 `cargo check --target x86_64-pc-windows-msvc --lib` 檢查 core（README「在非 Windows 平台開發」）；GUI 的 Windows 部分靠 CI。
- 每個 commit 訊息結尾加 `Co-Authored-By: Claude Opus 5.5 (1M context) <noreply@anthropic.com>`。

## Review Focus

- macOS 本機 repo 路徑含 `:`（`/Volumes/a:b`）：應拒絕，不得因 scheme 規則被放行 → Task 1 測試。
- 設定頁指定的 rclone 檔名不是 `rclone`（例如 `rclone-v1.68`）：應拒絕儲存並說明 → Task 4 測試。
- 搜尋目錄重複（使用者 PATH 已含 `/opt/homebrew/bin`）：PATH 不得重複、順序須為「設定 → 繼承 → 常見目錄」→ Task 4 測試。
- rustic 正常結束後 rclone 仍持有 stdout：guard drop 時須結束整個行程群組，否則任務永遠停在「執行中」→ Task 3 測試。
- 從精簡 PATH 啟動（`env -i`）時找不到任何 rustic：錯誤訊息須指向設定頁，而非環境變數 → Task 4 測試。

---

### Task 1: `Os` 與依平台的本機 repo 路徑檢查

**Files:**
- Create: `src/os.rs`
- Modify: `src/lib.rs`（加 `pub mod os;`）
- Modify: `src/profile.rs:225-270`（`check_repository`）、`src/profile.rs:418-450`（測試）
- Modify: `src/verbs/new.rs:91-98`（`default_repo_path`）
- Modify: `src/template.rs:186-218`（測試改用 `check_repository_for(…, Os::Windows)`）
- Modify: `gui/src/ui/wizard.rs:953`（repo 說明）
- Modify: `gui/src/model/wizard.rs:358-380`（測試）

**Interfaces:**
- Produces:
  - `kurabak_core::os::Os { Windows, Macos }`（`Clone, Copy, Debug, PartialEq, Eq`），`Os::HOST: Os`（`cfg!(windows)` 為 Windows，否則 Macos）
  - `profile::check_repository_for(repo: &str, os: Os) -> Result<()>`
  - `profile::check_repository(repo: &str) -> Result<()>` ＝ `check_repository_for(repo, Os::HOST)`
  - `profile::example_local_repo(os: Os, name: &str) -> String`：Windows `E:\rustic\{name}`，Macos `/Volumes/Backup/rustic/{name}`

- [ ] **Step 1: 寫失敗的測試**（`src/profile.rs` tests）

```rust
/// 失敗代表 macOS 上合法的本機 repo 被擋下，或含 `:`、相對路徑、`~` 開頭的被放行
/// （rustic 會把冒號前當 scheme，`~` 不會展開）。
#[test]
fn macos_local_repository_rules() {
    check_repository_for("/Volumes/Backup/rustic/x", Os::Macos).unwrap();
    for bad in ["/Volumes/a:b", "rustic/x", "~/rustic/x", r"E:\rustic\x"] {
        assert!(check_repository_for(bad, Os::Macos).is_err(), "{bad}");
    }
    check_repository_for("rclone:gdrive:rustic/x", Os::Macos).unwrap();
    let err = check_repository_for("rustic/x", Os::Macos).unwrap_err().to_string();
    assert!(err.contains("/Volumes/Backup/rustic/"), "{err}");
}
```

  既有四個 repo 測試改呼叫 `check_repository_for(…, Os::Windows)`。

- [ ] **Step 2: 執行確認失敗**

Run: `cargo test -p kurabak-core profile::`
Expected: 編譯失敗（`Os`、`check_repository_for` 未定義）

- [ ] **Step 3: 實作**

  `check_repository_for` 的判斷順序（設計 §1）：Macos 時以 `/` 開頭者為本機路徑，含 `:` 即錯誤，否則通過；
  接著兩平台都套用「多字元 scheme 放行」；剩下的 Windows 走現有規則，Macos 一律錯誤
  （「本機 repo 路徑 {repo:?} 不是絕對路徑…請寫成 '{example}' 這種形式。」，example 取自 `example_local_repo(os, "<name>")`）。
  Windows 的錯誤訊息也改用 `example_local_repo`。doc comment 中 rustic_backend 的依據補上非 Windows 的規則。

- [ ] **Step 4: 改呼叫端**
  - `default_repo_path`：本機模板回傳 `example_local_repo(Os::HOST, name)`，doc comment 同步。
  - `src/template.rs` 測試：`check_repository` → `check_repository_for(…, Os::Windows)`（該測試的 vars 全是 Windows 路徑）。
  - `gui/src/ui/wizard.rs:953`：`format!("本機或 NAS 的絕對路徑，例如 {}。若沿用既有 repo，請填入既有的值。", example_local_repo(Os::HOST, "<名稱>"))`。
  - `gui/src/model/wizard.rs` 測試 `basics_ok_and_repo_path_checks`：合法路徑改為 `default_repo_path(Template::find("local").unwrap(), "d-drive")`；刪掉 `/mnt/backup/d-drive` 的斷言（平台規則已由 core 測試涵蓋），doc comment 中「init 會拒絕的 POSIX 路徑」一併刪除。

- [ ] **Step 5: 執行測試**

Run: `cargo test --workspace`
Expected: PASS

- [ ] **Step 6: Commit**

```bash
git add src/os.rs src/lib.rs src/profile.rs src/verbs/new.rs src/template.rs gui/src/ui/wizard.rs gui/src/model/wizard.rs
git commit -m "本機 repo 路徑依平台檢查，macOS 接受 /Volumes 下的絕對路徑"
```

---

### Task 2: rclone 設定檔路徑與 rclone 的規則一致

**Files:**
- Modify: `src/paths.rs:224-233`（`rclone_config_path`）與其測試

**Interfaces:**
- Produces: `paths::rclone_config_path() -> Option<PathBuf>`（簽名不變）

- [ ] **Step 1: 寫失敗的測試**（`src/paths.rs` tests，`#[cfg(unix)]`）

  把 Unix 的規則抽成純函式 `fn unix_rclone_config(home: &Path, xdg: Option<&Path>) -> PathBuf`：

```rust
/// 失敗代表 macOS 上模板寫進 profile 的 RCLONE_CONFIG 不是 rclone 實際讀的檔案。
#[cfg(unix)]
#[test]
fn unix_rclone_config_follows_rclone() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    assert_eq!(unix_rclone_config(h, None), h.join(".config/rclone/rclone.conf"));
    assert_eq!(unix_rclone_config(h, Some(Path::new("/x"))), Path::new("/x/rclone/rclone.conf"));
    std::fs::write(h.join(".rclone.conf"), "").unwrap();
    assert_eq!(unix_rclone_config(h, None), h.join(".rclone.conf"));
    std::fs::create_dir_all(h.join(".config/rclone")).unwrap();
    std::fs::write(h.join(".config/rclone/rclone.conf"), "").unwrap();
    assert_eq!(unix_rclone_config(h, None), h.join(".config/rclone/rclone.conf"));
}
```

- [ ] **Step 2: 執行確認失敗**

Run: `cargo test -p kurabak-core paths::`
Expected: 編譯失敗（`unix_rclone_config` 未定義）

- [ ] **Step 3: 實作**

  `rclone_config_path`：`RCLONE_CONFIG` 優先（兩平台）；其後以成對 `#[cfg]` 函式 `default_rclone_config() -> Option<PathBuf>`：
  Windows 為 `%APPDATA%\rclone\rclone.conf`；Unix 呼叫 `unix_rclone_config(home, $XDG_CONFIG_HOME)`，home 取 `std::env::home_dir()`。
  `unix_rclone_config`：XDG（或 `~/.config`）下的檔案存在就用它；否則 `~/.rclone.conf` 存在就用它；否則回傳 XDG（或 `~/.config`）下的路徑。
  註解引用 rclone `fs/config/config.go` 的 `makeConfigPath`。

- [ ] **Step 4: 執行測試**

Run: `cargo test -p kurabak-core paths::`
Expected: PASS

- [ ] **Step 5: Commit**

```bash
git add src/paths.rs
git commit -m "rclone 設定檔在 macOS 上改為 ~/.config/rclone/rclone.conf，與 rclone 的規則一致"
```

---

### Task 3: `process` 拆成平台檔案，Unix 以行程群組結束 rclone

**Files:**
- Move: `src/process.rs` → `src/process/mod.rs`
- Create: `src/process/windows.rs`（現有的 `CREATE_NO_WINDOW`、`taskkill`、`mod job`）
- Create: `src/process/unix.rs`
- Modify: `Cargo.toml`（`[target.'cfg(unix)'.dependencies] libc = "0.2"`）

**Interfaces:**
- Produces（`imp` 的介面，兩個檔案簽名相同，只供 `mod.rs` 使用）：
  - `pub(super) fn configure(cmd: &mut Command)`：Windows 設 `CREATE_NO_WINDOW`；Unix 設 `CommandExt::process_group(0)`
  - `pub(super) fn kill_pid(pid: u32)`：Windows `taskkill /T /F /PID`；Unix `libc::killpg(pid, SIGTERM)`
  - `pub(super) struct Job`，`Job::assign(child: &Child) -> Option<Job>`、`Job::terminate(&self)`、`impl Drop`
    - Unix：`Job(libc::pid_t)`，`assign` 一律回傳 `Some(Job(child.id()))`；`terminate` 與 `Drop` 都 `killpg(pgid, SIGTERM)`（與 Windows 的 `KILL_ON_JOB_CLOSE` 對應），忽略 `ESRCH`
- `process` 的公開 API 不變。

- [ ] **Step 1: 把兩個孫行程測試改成跨平台**

  `dropping_guard_ends_orphaned_grandchild`、`kill_all_ends_orphaned_grandchild`、`stdout_closes_within_5s` 拿掉 `#[cfg(windows)]`。
  `spawn_with_orphan` 補 Unix 版：`command("sh").args(["-c", "sleep 30 &"])`，stdin null、stdout piped。
  doc comment 的「失敗代表…」維持（rclone 佔著 pipe／關閉程式後 rclone 殘留）。

- [ ] **Step 2: 執行確認失敗**

Run: `cargo test -p kurabak-core process::`
Expected: 兩個孫行程測試 FAIL（Unix 只結束 sh，`sleep 30` 佔著 stdout）

- [ ] **Step 3: 實作**

  依 Interfaces 拆檔。`mod.rs` 頂部：

```rust
#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(unix, path = "unix.rs")]
mod imp;
```

  `command()` 呼叫 `imp::configure`；`Entry::kill` 用 `imp::kill_pid`；`job::Job` 改為 `imp::Job`。
  `unix.rs` 檔頭註明「Unix 分支以 macOS 為準」。`ChildGuard`、`kill_all` 的 doc comment 中「Windows 上…」「Unix 只對登記的行程送 SIGTERM」改寫為兩平台皆結束整個 job／行程群組。
  `long_running` 測試輔助函式的 `#[cfg(not(windows))]` 改為 `#[cfg(unix)]`。

- [ ] **Step 4: 執行測試與 Windows 檢查**

Run: `cargo test -p kurabak-core process:: && cargo check --target x86_64-pc-windows-msvc --lib`
Expected: PASS；Windows target 編譯通過

- [ ] **Step 5: Commit**

```bash
git add Cargo.toml Cargo.lock src/process
git commit -m "process 拆成平台檔案；Unix 以行程群組結束 rustic 與它啟動的 rclone"
```

---

### Task 4: core `tools` 模組：搜尋目錄、rustic 執行檔、子行程 PATH

**Files:**
- Create: `src/tools.rs`
- Modify: `src/lib.rs`、`Cargo.toml`（`which = "8"`）
- Modify: `src/process/mod.rs`（`command()` 設 PATH）
- Modify: `src/rustic.rs:21,119-130,140-142,395-400,444-451,502-508`
- Modify: `src/verbs/doctor.rs:145-154`
- Modify: `src/test_support.rs`

**Interfaces:**
- Produces:

```rust
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ToolPaths {
    pub rustic: Option<PathBuf>,
    pub rclone: Option<PathBuf>,
}
pub fn configure(paths: ToolPaths);          // 行程內全域一份（static RwLock）
pub fn search_path() -> OsString;             // 給子行程的 PATH
pub fn find_rustic() -> Option<PathBuf>;      // 指定的就用它（存在才算），否則在搜尋目錄找
pub fn find_rclone() -> Option<PathBuf>;
pub fn rustic_exe() -> PathBuf;               // find_rustic()，找不到時指定值或 "rustic"（讓 SpawnFailed 顯示）
pub fn check_rustic_path(path: &Path) -> Result<()>;  // 須為存在的檔案
pub fn check_rclone_path(path: &Path) -> Result<()>;  // 須存在，且 file_stem 為 "rclone"
```

- 刪除：`rustic::RUSTIC_EXE_ENV`、`rustic::exe_path`（呼叫端改用 `tools::rustic_exe`）

- [ ] **Step 1: 寫失敗的測試**（`src/tools.rs` tests）

  純函式 `fn search_dirs(cfg: &ToolPaths, inherited: Option<&OsStr>, well_known: &[PathBuf]) -> Vec<PathBuf>`：

```rust
/// 失敗代表設定頁指定的位置沒有優先、常見安裝目錄沒有補上，或 PATH 出現重複目錄。
#[test]
fn search_dirs_order_and_dedup() {
    let cfg = ToolPaths { rustic: Some("/a/rustic".into()), rclone: Some("/b/rclone".into()) };
    let inherited = std::env::join_paths(["/usr/bin", "/opt/homebrew/bin"]).unwrap();
    let wk = [PathBuf::from("/opt/homebrew/bin"), PathBuf::from("/usr/local/bin")];
    assert_eq!(
        search_dirs(&cfg, Some(&inherited), &wk),
        ["/a", "/b", "/usr/bin", "/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from)
    );
}

/// 失敗代表檔名不是 rclone 的執行檔被接受；rustic 以 `rclone` 為名呼叫，這種設定不會生效。
#[test]
fn rclone_path_must_be_named_rclone() {
    let d = tempfile::tempdir().unwrap();
    let bad = d.path().join("rclone-v1.68");
    std::fs::write(&bad, "").unwrap();
    assert!(format!("{:#}", check_rclone_path(&bad).unwrap_err()).contains("rclone"));
    let good = d.path().join(if cfg!(windows) { "rclone.exe" } else { "rclone" });
    std::fs::write(&good, "").unwrap();
    check_rclone_path(&good).unwrap();
    assert!(check_rclone_path(&d.path().join("missing/rclone")).is_err());
}
```

  `src/rustic.rs` 既有 `installed_version_reports_missing_and_version` 照舊通過（經 Step 3 改寫的 `FakeRustic`）。

- [ ] **Step 2: 執行確認失敗**

Run: `cargo test -p kurabak-core tools::`
Expected: 編譯失敗

- [ ] **Step 3: 實作**
  - 常見目錄以成對 `#[cfg]` 函式 `fn well_known_dirs() -> Vec<PathBuf>`：Unix 為 `/opt/homebrew/bin`、`/usr/local/bin`、`/opt/local/bin`、`~/.cargo/bin`（home 取 `std::env::home_dir()`）；Windows 回傳空。
  - 尋找用 `which::which_in(name, Some(search_path()), cwd)`；cwd 用 `std::env::temp_dir()` 之類一定存在的目錄（`which_in` 需要它，但搜尋路徑皆為絕對路徑）。
  - `process::command()` 加 `cmd.env("PATH", tools::search_path())`。
  - `Rustic::new`、`installed_version`、doctor 改用 `tools::rustic_exe()`。
  - 畫面文字（設計 §2）：
    - `SpawnFailed`：「啟動 {exe} 失敗。請安裝 rustic，或於設定頁的「rustic 執行檔」指定位置。」
    - `explain_failure`：「找不到 rclone：請安裝 rclone，或於設定頁的「rclone 執行檔」指定位置」
    - doctor：「找不到 rustic，跳過 profile 的欄位驗證（請於設定頁的「rustic 執行檔」指定位置）」
    - `check_rclone_path` 檔名錯誤：「檔名須為 rclone：rustic 以此名稱呼叫 rclone」；兩者不存在：「找不到檔案：{path}」
  - `test_support::FakeRustic`：改以 `tools::configure(ToolPaths { rustic: Some(exe), rclone: None })` 指向假 rustic，`Drop` 時 `configure(ToolPaths::default())`；guard 名稱與說明改為保護 `tools` 的全域設定。

- [ ] **Step 4: 執行測試與 Windows 檢查**

Run: `cargo test --workspace && cargo check --target x86_64-pc-windows-msvc --lib`
Expected: PASS；`grep -rn KURABAK_RUSTIC_EXE src gui` 無結果（README 在 Task 8 更新）

- [ ] **Step 5: Commit**

```bash
git add Cargo.toml Cargo.lock src
git commit -m "新增 tools 模組：子行程 PATH 補上常見安裝目錄，rustic 執行檔可由設定指定"
```

---

### Task 5: GUI 設定頁「rustic 執行檔」「rclone 執行檔」

**Files:**
- Modify: `gui/src/settings.rs`（`Settings` 加 `pub tools: ToolPaths`）
- Modify: `gui/src/app.rs:67-125`（啟動時 `tools::configure`）、新增 `set_tool_paths`
- Create: `gui/src/ui/tool_paths.rs`（`ToolPathsView`）
- Modify: `gui/src/ui/mod.rs`、`gui/src/ui/settings.rs`（「rustic」區塊內嵌入 `ToolPathsView`）

**Interfaces:**
- Consumes: Task 4 的 `ToolPaths`、`configure`、`find_rustic`、`find_rclone`、`check_rustic_path`、`check_rclone_path`
- Produces:
  - `app::set_tool_paths(paths: ToolPaths, cx: &mut App) -> Result<(), String>`：驗證（有值才驗）→ 存檔（同 `set_telegram` 的錯誤處理）→ `tools::configure` → `rustic.update(cx, |r, cx| r.refresh(cx))`；驗證失敗時不存、不套用
  - `ui::tool_paths::ToolPathsView`（`Entity`，`new(window, cx)`）

- [ ] **Step 1: 寫失敗的測試**（`gui/src/settings.rs` tests）

```rust
/// 失敗代表設定頁指定的執行檔位置存檔後讀不回來，或未指定時寫出多餘的欄位。
#[::core::prelude::v1::test]
fn tool_paths_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Settings::default();
    s.tools.rustic = Some("/opt/x/rustic".into());
    save(dir.path(), &s).unwrap();
    assert_eq!(load(dir.path()).unwrap().tools, s.tools);
    let text = toml::to_string_pretty(&Settings::default()).unwrap();
    assert!(!text.contains("rustic ="), "{text}");
}
```

- [ ] **Step 2: 執行確認失敗**

Run: `cargo test -p kurabak settings::`
Expected: 編譯失敗（`tools` 欄位不存在）

- [ ] **Step 3: 實作設定與套用**
  - `ToolPaths` 的 `Option` 欄位加 `#[serde(skip_serializing_if = "Option::is_none")]`（在 core 的定義上）。
  - `AppState::new`：把讀設定移到建立 `Scheduler` 之前，讀到後立刻 `tools::configure(settings.tools.clone())`，再建立排程器與 `RusticCheck`。

- [ ] **Step 4: 實作 `ToolPathsView`**
  - 兩列，每列：標籤（「rustic 執行檔」「rclone 執行檔」）、輸入框（placeholder「留空即自動偵測」，預設值為目前設定）、「選擇」按鈕（`prompt_for_paths`，`files: true`，prompt「選擇 rustic 執行檔」／「選擇 rclone 執行檔」，比照 `wizard.rs` 的 `pick_source` 處理錯誤）。
  - 每列下方：「目前使用：{path}」或「找不到 rustic」／「找不到 rclone」，取自 `find_rustic`／`find_rclone`，在建立時與儲存後重算。
  - 「儲存」按鈕：輸入框 trim 後空字串為 `None`，呼叫 `app::set_tool_paths`；成功顯示「已儲存」，失敗以 danger 色顯示原因。
  - `settings.rs` 在「rustic」區塊的「重新偵測」那一列之後加入此 view。

- [ ] **Step 5: 執行測試並以 GUI 確認**

Run: `cargo test -p kurabak && cargo run -p kurabak`
Expected: 測試 PASS；設定頁出現兩列，指定 rustic 後「目前使用」更新、版本偵測重跑；檔名不是 rclone 時顯示「檔名須為 rclone…」且未存檔

- [ ] **Step 6: Commit**

```bash
git add gui/src
git commit -m "設定頁可指定 rustic 與 rclone 執行檔，啟動時套用"
```

---

### Task 6: 完整磁碟取用權限（macOS）

**Files:**
- Modify: `src/verbs/run.rs:624-655`（`report_skipped`）
- Modify: `src/rustic.rs:502-522`（`explain_failure`）
- Create: `gui/src/disk_access.rs`（`#[cfg(target_os = "macos")]`）
- Create: `gui/src/ui/disk_access.rs`（`#[cfg(target_os = "macos")]`）
- Modify: `gui/src/main.rs`、`gui/src/ui/mod.rs`、`gui/src/ui/settings.rs`

**Interfaces:**
- Produces:
  - `disk_access::granted() -> Option<bool>`：讀 `~/Library/Application Support/com.apple.TCC/TCC.db`（`File::open`），成功 `Some(true)`、`raw_os_error() == Some(1)`（EPERM；GUI crate 不依賴 libc）為 `Some(false)`、其他錯誤 `None`
  - `disk_access::SETTINGS_URL: &str = "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles"`
  - `ui::disk_access::disk_access_section(cx: &App) -> Div`

- [ ] **Step 1: 寫失敗的測試**（core）

```rust
// src/verbs/run.rs tests
/// 失敗代表 macOS 隱私權限擋下的檔案沒算進「沒有進到快照」的清單。
#[test]
fn skipped_counts_operation_not_permitted() {
    struct Lines(std::sync::Mutex<Vec<String>>);
    impl Reporter for Lines {
        fn info(&self, t: &str) { self.0.lock().unwrap().push(t.to_string()); }
        fn rustic_line(&self, _: crate::report::Stream, _: &str) {}
    }
    let r = Lines(Default::default());
    report_skipped(
        "[WARN] /Users/u/Library/Mail: Operation not permitted (os error 1)\n",
        Path::new("full.log"),
        &r,
    );
    let out = r.0.lock().unwrap().join("\n");
    assert!(out.contains("有 1 個檔案沒有進到快照"), "{out}");
}

// src/rustic.rs tests
/// 失敗代表 macOS 上來源整個無法讀取時，使用者看不到要授予完整磁碟取用權限。
#[cfg(target_os = "macos")]
#[test]
fn explains_operation_not_permitted_on_macos() {
    assert_eq!(
        explain_failure("error: /Users/u/Documents: Operation not permitted (os error 1)"),
        Some("macOS 隱私權限阻擋讀取：請於設定頁授予完整磁碟取用權限")
    );
}
```

  （測試行刻意不含 `ignoring`：rustic 對無法讀取的來源也可能只印路徑與錯誤，必須單靠 `operation not permitted` 認出。）

- [ ] **Step 2: 執行確認失敗**

Run: `cargo test -p kurabak-core skipped_counts_operation_not_permitted explains_operation_not_permitted`
Expected: FAIL

- [ ] **Step 3: 實作 core**
  - `report_skipped` 的條件加 `lower.contains("operation not permitted")`。最後一行改為成對 `#[cfg]` 常數 `SKIPPED_HINT`：
    - Windows（維持）：「  （不支援 VSS，被獨占鎖定的檔案讀不到。這個數字異常增長代表有東西常駐鎖檔。）」
    - Unix：「  （出現 Operation not permitted 代表被 macOS 隱私權限擋下，請於設定頁授予完整磁碟取用權限。）」
  - `explain_failure` 在 `cfg!(target_os = "macos")` 時，`operation not permitted` 回傳上述字串；放在既有判斷之後、`explain_failed_requests` 之前。

- [ ] **Step 4: 實作 GUI**
  - `disk_access_section`：標題「完整磁碟取用權限」；狀態「已授權」／「尚未授權」（warning 色）／「無法判斷」；按鈕「開啟系統設定」→ `cx.open_url(SETTINGS_URL)`；說明（muted）：
    「備份「文件」「桌面」或外接磁碟等受保護位置時需要此權限。請在清單中加入 Kurabak；若從終端機啟動，則加入該終端機程式。授權後需要重新啟動該程式。」
  - 每次 render 呼叫 `granted()`（只開一個檔案），不做常駐監看。
  - `settings.rs` 在「rustic」區塊之後以 `#[cfg(target_os = "macos")]` 加入此區塊。

- [ ] **Step 5: 執行測試並以 GUI 確認**

Run: `cargo test --workspace && cargo run -p kurabak`
Expected: PASS；設定頁顯示權限區塊，按鈕開啟「完整磁碟取用權限」設定頁

- [ ] **Step 6: Commit**

```bash
git add src gui/src
git commit -m "macOS 隱私權限擋下讀取時說明原因，設定頁顯示完整磁碟取用權限狀態"
```

---

### Task 7: 畫面文字、預設值、排除清單、模板註解

**Files:**
- Modify: `gui/src/tray.rs`（`TRAY_NAME`）、`gui/src/notify.rs:12`、`gui/src/ui/overview.rs:333`
- Modify: `gui/src/ui/wizard.rs:355`（來源 placeholder）
- Modify: `gui/src/ui/settings.rs:198`（Telegram 說明）、`gui/src/settings.rs:13`（doc comment）
- Modify: `templates/excludes/common.iglobs`
- Modify: `templates/{default,local,gdrive-media,gdrive-general}/rustic.toml`（`ignore-inode` 註解）

**Interfaces:**
- Produces: `tray::TRAY_NAME: &str`（Windows「工作列圖示」、Unix「選單列圖示」）；`notify::close_hint_body() -> String`（取代 `CLOSE_HINT_BODY`，呼叫端同步）

- [ ] **Step 1: 寫失敗的測試**（`gui/src/notify.rs` tests）

```rust
/// 失敗代表關閉視窗的提示指向本平台不存在的圖示位置。
#[::core::prelude::v1::test]
fn close_hint_names_platform_tray() {
    assert!(close_hint_body().contains(crate::tray::TRAY_NAME));
}
```

- [ ] **Step 2: 執行確認失敗**

Run: `cargo test -p kurabak notify::`
Expected: 編譯失敗

- [ ] **Step 3: 實作文字**
  - `close_hint_body()`：`format!("排程將照常執行。如需結束程式，請使用{TRAY_NAME}的「結束」。")`
  - `overview.rs:333`：`format!("無法建立{TRAY_NAME}：{err}")`
  - 來源 placeholder 成對 `#[cfg]` 函式：Windows `例如 D:\ 或 D:\Photos`；Unix `format!("例如 {home}/Documents 或 /Volumes/Photos")`，home 取 `std::env::home_dir()`，取不到時用 `/Users/<使用者>`
  - Telegram 說明：「備份或維護失敗時另傳送 Telegram 訊息。兩欄皆留空即停用。」
  - `settings.rs:13`：「登入時自動啟動 GUI（只在背景執行，不開視窗）。」

- [ ] **Step 4: 排除清單與模板**
  - `common.iglobs` 在「Windows 系統檔」一節後加「── macOS 系統檔 ──」：`!**/.DS_Store`、`!**/.Trashes`、`!**/.Trash`、`!**/.Spotlight-V100`、`!**/.fseventsd`、`!**/.DocumentRevisions-V100`、`!**/.TemporaryItems`、`!**/Library/Caches`、`!**/Library/Logs`、`!**/.MobileBackups`。
  - 四個模板的註解改為：「# ignore-inode：檔案經複製、還原或磁碟重組後，inode（Windows 為檔案索引）會變，拿它判斷檔案未變更會誤判。」設定值不變。

- [ ] **Step 5: 執行測試**

Run: `cargo test --workspace`
Expected: PASS（含 `validate_iglobs` 對內建清單的檢查與 `tests/templates.rs`）

- [ ] **Step 6: Commit**

```bash
git add gui/src templates
git commit -m "畫面文字與範例路徑依平台顯示，排除清單加入 macOS 系統檔"
```

---

### Task 8: 文件與 CI

**Files:**
- Modify: `README.md:358-392`（「在非 Windows 平台開發」「尚未實測的部分」）
- Modify: `DESIGN.md:105,363`（本機 repo 規則補 macOS）
- Modify: `.github/workflows/build.yml`

- [ ] **Step 1: README**
  - 一節改名為「在 macOS 上開發與使用」：macOS（Apple Silicon）為支援平台；尚未支援：失敗通知、登入時啟動、自動更新、.app 打包與簽章。
  - 環境變數表刪除 `KURABAK_RUSTIC_EXE`，改說明設定頁的「rustic 執行檔」「rclone 執行檔」與 macOS 的常見搜尋目錄（`/opt/homebrew/bin`、`/usr/local/bin`、`/opt/local/bin`、`~/.cargo/bin`）。
  - 記下 iCloud Drive「最佳化 Mac 儲存空間」時首次備份可能觸發大量下載。
  - 記下驗收時以 `env -i HOME="$HOME" USER="$USER" PATH=/usr/bin:/bin:/usr/sbin:/sbin target/release/kurabak` 模擬從 Finder 啟動。

- [ ] **Step 2: DESIGN.md**：§3.5 陷阱與防護表第 2 列補上 macOS 規則（須以 `/` 開頭、不得含 `:`）。

- [ ] **Step 3: CI**：新增 job

```yaml
  test-macos:
    runs-on: macos-latest
    env:
      CARGO_PROFILE_DEV_DEBUG: 0
    steps:
      - uses: actions/checkout@v4
      - run: rustup toolchain install
      - uses: Swatinem/rust-cache@v2
      - run: cargo test --workspace
```

  `release.needs` 改為 `[fmt, test, test-macos, build, version]`。

- [ ] **Step 4: 驗證**

Run: `cargo fmt --all --check && cargo test --workspace`
Expected: PASS

- [ ] **Step 5: Commit**

```bash
git add README.md DESIGN.md .github/workflows/build.yml
git commit -m "文件說明 macOS 支援現況，CI 加入 macOS 測試且失敗時不發佈"
```

---

## 實機驗收（全部 task 完成後，由使用者執行）

依設計文件「驗收」一節，以 `env -i … target/release/kurabak` 啟動後逐項確認；Windows 由 CI 與 Windows 實機確認畫面文字除 Telegram 說明外沒有變化。
