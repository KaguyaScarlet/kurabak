# macOS 自動更新 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Mac 上按「立即更新」即下載、驗證簽章、替換 `Kurabak.app` 並重新啟動，與 Windows 相同。

**Architecture:** `update` 改為平台檔案，兩個平台提供同一組 `Install` 介面（準備、檢查、替換、重新啟動、放棄），
`ui/updater.rs` 的流程不再判斷平台。macOS 在 `.app` 旁解壓縮新版，以執行中程式的 designated requirement 驗證，
再以單一操作交換新舊 `.app`。Release 新增 `Kurabak.app.zip` 與校驗檔。

**Tech Stack:** 現有的 `ureq`、`sha2`、`semver`、`self-replace`；`rustix` 1（已在 `Cargo.lock`，1.1.4）；系統內建的 `ditto`、`codesign`、`open`。

**Spec:** `docs/superpowers/specs/2026-12-24-macos-self-update-design.md`

## Global Constraints

- Windows 的更新行為、`kurabak.exe`、`kurabak.exe.sha256` 與 `Kurabak.dmg` 的檔名和內容不得改變。
- 任何一步失敗後，原位置都必須有完整的 `Kurabak.app`。
- `ui/updater.rs` 不判斷平台。cfg 只用 `windows`／`unix`，macOS 專屬者用 `target_os = "macos"`，不新增 `not(windows)`。
- 系統工具一律用絕對路徑：`/usr/bin/ditto`、`/usr/bin/codesign`、`/usr/bin/open`。
- 查詢網址只在 debug 建置可由環境變數 `KURABAK_UPDATE_API` 指定，release 建置不讀取它。
- GUI 畫面文字用書面語與「」；註解與測試 doc 遵循 `~/.claude/CLAUDE.md`。GUI 測試屬性為 `#[::core::prelude::v1::test]`。
- cargo 不在預設 PATH：`export PATH="$HOME/.cargo/bin:$PATH"`，**並確認 `cargo --version` 成功後才往下執行**。改碼後跑 `cargo fmt --all`。
- 執行 GUI 一律以 `KURABAK_ROOT`、`KURABAK_RUSTIC_CONFIG_DIR` 指向暫存目錄，且 `settings.toml` 含 `autostart = false`。
- 系統權限與「強制打開」只能由使用者操作。不讀取 `~/kurabak-signing/`；本機測試只用 `target/signing.p12` 的開發憑證。
- 不 push。commit 訊息結尾加 `Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>`。

## Review Focus

- 使用者把 `Kurabak.app` 改了名字或放在 `~/Applications`：照常更新，名稱與位置不變 → Task 3 測試。
- 上次更新中途當掉，留下 `.Kurabak-update`：下次更新照常進行 → Task 3 測試。
- 路徑含空白或中文：`ditto`、`codesign`、`open` 照常運作 → Task 3 測試（測試目錄名稱含兩者）。
- 使用者在詢問時按「取消」：舊版不變，暫存資料夾刪除，可再次更新 → Task 5 Step 4。
- 新版已就位但無法啟動：顯示「請重新啟動 Kurabak」，不得再提供「更新」 → 既有的 `RestartRequired` 測試；Task 4 不得更動其判斷。

---

### Task 1: 確認從瀏覽器安裝的 App 能否替換自己

結果決定失敗訊息的內容，不產生程式碼。

- [ ] **Step 1: 準備測試 App**

以拋棄式程式（名稱 `KurabakUpdTest`、識別碼 `io.github.kaguyascarlet.updtest`、以開發憑證簽章）製作 zip：啟動後在自己旁邊建立資料夾、
複製並驗證另一個版本、以 `RENAME_SWAP` 交換、以 `open -n` 重新啟動，每一步寫入記錄檔。
放在暫存目錄，以 `python3 -m http.server --bind 127.0.0.1` 提供下載。

- [ ] **Step 2: 使用者操作**

請使用者以平常用的瀏覽器下載、解壓縮、拖進「應用程式」、開啟，被擋下時到「隱私權與安全性」按「強制打開」。

- [ ] **Step 3: 判讀並記錄**

Run: `xattr -p com.apple.quarantine`（交換前，由測試程式寫入記錄檔）、記錄檔、`defaults read …/Info CFBundleShortVersionString`
Expected: 有隔離標記、交換成功、新版由 `open` 啟動且沒有被擋。

- 成功：將設計文件「風險」第一項改為實測結果。
- 交換失敗：記下系統錯誤與是否出現提示；Task 3 的 `check` 在該錯誤時回傳
  「系統不允許更新 Kurabak，請到「系統設定 › 隱私權與安全性 › App 管理」允許 Kurabak」。
- 新版被 Gatekeeper 擋下：停止，回報使用者；設計須重新考慮。

- [ ] **Step 4: 清理並 commit**

刪除 `/Applications/KurabakUpdTest.app`，停止 http server。

```bash
git add docs/superpowers/specs/2026-12-24-macos-self-update-design.md
git commit -m "設計文件：記錄從瀏覽器安裝的 App 替換自己的實測結果"
```

---

### Task 2: 打包腳本與 CI 產生 `Kurabak.app.zip`

**Files:**
- Modify: `script/bundle-mac.sh`、`.github/workflows/build.yml`

**Interfaces:**
- Produces: `target/release/bundle/dmg/Kurabak.app.zip`，解開後最上層為 `Kurabak.app`。
  `script/bundle-mac.sh --debug` 的輸出在 `target/debug/bundle/dmg/`。

- [ ] **Step 1: 腳本接受 `--debug`**

不帶參數為 release，`--debug` 為 debug 建置，其他參數以 `die` 結束。`cargo build`、`cargo bundle`、`--binary-path` 與 `OUT` 都依此決定；
`KURABAK_SIGNING_FINGERPRINT` 有值時不接受 `--debug`。檔頭的用法註解同步更新。

- [ ] **Step 2: 腳本產生 zip**

在既有檢查與指紋比對之後：

```bash
ditto -c -k --keepParent "$APP" "$OUT/Kurabak.app.zip"
ditto -x -k "$OUT/Kurabak.app.zip" "$TMP/unzipped"
codesign --verify --strict "$TMP/unzipped/Kurabak.app" || die "Kurabak.app.zip 解壓縮後簽章驗證失敗"
```

結尾同時印出 DMG 與 zip 的路徑。

- [ ] **Step 3: 執行**

cargo-bundle 0.12.0 未安裝時，以 `cargo install cargo-bundle --version 0.12.0 --locked --root <暫存目錄>` 安裝並加入 PATH。

Run: `script/bundle-mac.sh && script/bundle-mac.sh --debug && script/bundle-mac.sh --foo; echo $?`
Expected: 前兩次各印出兩個路徑且檔案存在；最後一次失敗，結束碼 1。

- [ ] **Step 4: CI**

- `build-macos` 的 artifact `path` 改為 `Kurabak.dmg` 與 `Kurabak.app.zip` 兩行（同一資料夾，下載後皆在最上層）。
- `release` 加入 `sha256sum Kurabak.app.zip > Kurabak.app.zip.sha256`，`files` 加入兩個新檔案。
- 其他 job 不變。

Run: `python3 -c "import yaml,sys;yaml.safe_load(open('.github/workflows/build.yml'))"`（沒有 pyyaml 時用 `ruby -ryaml -e 'YAML.load_file(ARGV[0])' <檔案>`）
Expected: 沒有錯誤。

- [ ] **Step 5: Commit**

```bash
git add script/bundle-mac.sh .github/workflows/build.yml
git commit -m "打包時產生更新用的 Kurabak.app.zip，並可產生 debug 版"
```

---

### Task 3: `update` 拆成平台檔案，實作 macOS 的 `Install`

**Files:**
- Move: `gui/src/update.rs` → `gui/src/update/mod.rs`
- Create: `gui/src/update/windows.rs`、`gui/src/update/unix.rs`
- Modify: `gui/Cargo.toml`、`gui/src/autostart/mod.rs`（`is_translocated` 改為 `pub`）、`gui/src/ui/updater.rs`（僅欄位改名）

**Interfaces:**
- Consumes: Task 2 的 zip 內容（最上層為 `Kurabak.app`）。
- Produces（`update`）：

```rust
pub struct Release { pub version: semver::Version, pub html_url: String, pub url: String, pub sha256_url: String }

/// 一次更新的安裝位置與暫存檔。各方法都會阻塞，不得在主執行緒呼叫。
pub use imp::Install;

impl Install {
    /// 檢查安裝位置並備妥暫存處；失敗時尚未下載。
    pub fn prepare() -> anyhow::Result<Self>;
    /// 下載檔的位置。
    pub fn download_path(&self) -> &Path;
    /// 下載並比對 SHA-256 之後：確認新版可用且可以替換，不改變目前安裝的版本。
    pub fn check(&self) -> anyhow::Result<()>;
    /// 替換並清除暫存檔，不論成敗；清除失敗只寫 gui.log。
    pub fn replace(&self) -> anyhow::Result<()>;
    /// 啟動安裝位置上的程式，帶 `crate::UPDATED_ARG`。
    pub fn restart(&self) -> anyhow::Result<()>;
    /// 放棄更新，清除暫存檔。
    pub fn discard(&self);
}
```

- `mod.rs` 的 cfg 常數：`ASSET`／`SHA_ASSET` 為 Windows `kurabak.exe`／`kurabak.exe.sha256`，unix `Kurabak.app.zip`／`Kurabak.app.zip.sha256`。
  取代 `EXE_ASSET`；`parse_release` 其餘不變。
- `mod.rs` 的純函式（所有平台測試）：
  `fn bundle_of(exe: &Path) -> anyhow::Result<PathBuf>`、`fn designated_requirement(codesign_output: &str) -> Option<&str>`。

- [ ] **Step 1: 搬移檔案並改名，既有測試照常通過**

`parse_release` 的測試 JSON 改用 `ASSET`、`SHA_ASSET` 組成。`ensure_exe` 與它的兩個測試移到 `windows.rs`。

- [ ] **Step 2: 寫純函式的失敗測試（`mod.rs`）**

```rust
/// 失敗代表更新會替換錯誤的資料夾，或改過名稱、不在「應用程式」的 Kurabak 無法更新。
fn bundle_of_finds_app_from_exe() {
    let f = |p: &str| bundle_of(Path::new(p));
    assert_eq!(f("/Applications/Kurabak.app/Contents/MacOS/kurabak").unwrap(), Path::new("/Applications/Kurabak.app"));
    assert_eq!(f("/Users/a/Applications/備份 工具.app/Contents/MacOS/kurabak").unwrap(), Path::new("/Users/a/Applications/備份 工具.app"));
    // 上層資料夾碰巧以 .app 結尾，但執行檔不在 .app 的標準位置
    for p in ["/repo/target/debug/kurabak", "/x/My.app/target/debug/kurabak"] {
        assert!(format!("{:#}", f(p).unwrap_err()).contains("不是從 Kurabak.app 執行，無法更新"));
    }
    let e = f("/private/var/folders/x/AppTranslocation/1/d/Kurabak.app/Contents/MacOS/kurabak").unwrap_err();
    assert!(format!("{e:#}").contains("請將 Kurabak 移至「應用程式」資料夾後重新開啟"));
}

/// 失敗代表取不到目前程式的簽章條件，所有更新都會被拒絕。
fn designated_requirement_reads_codesign_output() {
    let out = "Executable=/A.app/Contents/MacOS/kurabak\ndesignated => identifier \"a.b\" and certificate root = H\"00\"\n";
    assert_eq!(designated_requirement(out), Some("identifier \"a.b\" and certificate root = H\"00\""));
    // ad-hoc 簽章時 codesign 在前面加上 `# `
    assert_eq!(designated_requirement("# designated => cdhash H\"00\"\n"), Some("cdhash H\"00\""));
    assert_eq!(designated_requirement("code object is not signed at all\n"), None);
}
```

Run: `cargo test -p kurabak update::`
Expected: 編譯失敗，找不到 `bundle_of`、`designated_requirement`。

- [ ] **Step 3: 實作兩個純函式，測試通過**

- [ ] **Step 4: 寫 `unix.rs` 的失敗測試**

`Install::at(app: PathBuf) -> anyhow::Result<Self>` 供 `prepare` 與測試共用（`prepare` = `bundle_of(current_exe)` 後呼叫 `at`）。
測試輔助函式在 `tempdir/備份 工具/` 建立最小的 `.app`（`Contents/Info.plist` 與複製自 `/usr/bin/true` 的 `Contents/MacOS/kurabak`，
外加一個內容可指定的 `Contents/Resources/mark`），以 `codesign --force --sign -` 簽章；新版以 `ditto -c -k --keepParent` 壓成 `download_path()`。
ad-hoc 的條件是雜湊，所以「相同的副本」通過、「內容不同」不通過。

| 測試名稱 | 斷言 |
|---|---|
| `at_replaces_leftover_dir` | `.Kurabak-update` 事先存在且有檔案 → `at` 成功，資料夾是空的 |
| `at_reports_unwritable_parent` | 上層權限 `0o555` → 錯誤含「無法寫入「」與該路徑；`.app` 不變（結束前還原權限） |
| `check_accepts_same_identity_and_keeps_app` | 新版為相同副本 → `Ok`；安裝位置的 inode 與檢查前相同 |
| `check_rejects_other_signature` | 新版 `mark` 不同 → 錯誤含「新版的簽章與目前版本不符」；安裝位置的 `mark` 不變 |
| `check_rejects_broken_zip` | 下載檔為隨意位元組 → `Err`；安裝位置不變 |
| `replace_swaps_and_removes_temp` | `check` 後 `replace` → 安裝位置的 inode 變成新版的；`.Kurabak-update` 不存在；名稱仍為原名 |
| `replace_without_new_app_keeps_old` | 未解壓縮就 `replace` → `Err`；安裝位置不變；`.Kurabak-update` 不存在 |
| `discard_removes_temp` | `.Kurabak-update` 不存在 |

Run: `cargo test -p kurabak update::`
Expected: 編譯失敗，找不到 `Install`。

- [ ] **Step 5: 實作 `unix.rs`**

- 暫存資料夾 `.Kurabak-update` 在 `.app` 的上層；下載檔與解壓縮後的 `Kurabak.app` 都在其中。
- `check`：`ditto -x -k` → `codesign -d -r- <目前的 .app>`（輸出分散在 stdout 與 stderr，合併後交給 `designated_requirement`）→
  `codesign --verify --strict -R=<條件> <新的 .app>` → 交換兩次。取不到條件時：「無法讀取目前版本的簽章」。
  指令失敗時錯誤附上其 stderr。
- 交換：`rustix::fs::renameat_with(CWD, a, CWD, b, RenameFlags::EXCHANGE)`；錯誤為「無法替換 Kurabak.app：<系統錯誤>」，並套用 Task 1 Step 3 的結論。
- `restart`：`open -n <.app> --args --updated`，結束碼不為 0 即失敗。

`gui/Cargo.toml`：`rustix = { version = "1", features = ["fs"] }` 放在 `[target.'cfg(unix)'.dependencies]`；
`self-replace` 移到 `[target.'cfg(windows)'.dependencies]`；各附 rust-version 註解（rustix 1.1.4 為 1.63）。

- [ ] **Step 6: 實作 `windows.rs`**

由 `ui/updater.rs` 現有的程式搬入，行為相同：`prepare` 取得 `current_exe` 與旁邊的 `kurabak.exe.download`；`check` 回傳 `Ok(())`；
`replace` 為 `self_replace::self_replace` 後接 `ensure_exe`（整理失敗寫 `gui.log`，錯誤文字「無法替換執行檔：…」不變）；
`restart` 直接啟動 `prepare` 時取得的 exe 路徑；`discard` 刪除下載檔。

- [ ] **Step 7: 測試通過後 commit**

`Install` 尚無呼叫端，此時允許 `dead_code` 警告，Task 4 消除。

Run: `cargo fmt --all && cargo test --workspace`
Expected: 全部通過。

```bash
git add -A gui Cargo.lock
git commit -m "更新的安裝步驟拆成平台檔案，並實作 macOS 的替換"
```

---

### Task 4: 更新流程改用 `Install`

**Files:**
- Modify: `gui/src/ui/updater.rs`、`gui/src/ui/settings.rs`、`gui/src/update/mod.rs`

**Interfaces:**
- Consumes: Task 3 的 `Install`。
- Produces: `update::api() -> String`，取代 `update::API` 的使用處。

- [ ] **Step 1: `api()`**

release 建置固定回傳 `API`；debug 建置時 `KURABAK_UPDATE_API` 有值則回傳它。以 `#[cfg(debug_assertions)]` 包住讀取環境變數的程式。
rustic 版本查詢（`rustic_version.rs`）不受影響。

- [ ] **Step 2: 改寫 `start_update`**

順序與凍結排程的時機不變：

1. 凍結、狀態設為 `Downloading`。
2. 背景執行：`prepare` → 下載校驗檔與新版 → `verify_sha256` → `check`。`prepare` 之後任一步失敗時呼叫 `discard`。
3. 失敗 → `fail(release, reason, cx)`（移除 `tmp` 參數）。
4. 有作業時詢問；取消 → 背景執行 `discard`，回到 `Available`。確認 → `kill_all` 與等待，不變。
5. 背景執行 `replace`；`must_restart` 的判斷不變。
6. 背景執行 `restart`；成功即 `quit`，失敗維持既有的 `RestartRequired` 處理。

`gui.log` 的既有訊息保留。刪除 `cfg!(unix)` 分支、三組平台文字常數，改用 Windows 的文字（「更新」「立即更新」「更新後將自動重新啟動。」）。
函式 doc 改為描述兩個平台共同的流程。

- [ ] **Step 3: 檢查**

Run: `cargo fmt --all && cargo test --workspace && cargo clippy --workspace --all-targets; grep -n 'cfg' gui/src/ui/updater.rs`
Expected: 測試通過；沒有新的警告（含 `dead_code`）；`grep` 只剩 `#[cfg(test)]`。

- [ ] **Step 4: 檢查 Windows 的程式**

本機無法完整建置 Windows 版。以暫存專案對 `x86_64-pc-windows-msvc` 做 `cargo check`，包含 `update/mod.rs`、`update/windows.rs` 與真正的
`self-replace`，其餘以替身代替。完整建置由 push 後的 CI 確認，最後報告須說明。

- [ ] **Step 5: Commit**

```bash
git add -A gui
git commit -m "macOS 支援自動更新"
```

---

### Task 5: 以兩個本機版本測試完整流程

**Files:** 不留下改動（暫時修改版本號與識別碼，結束後還原）。

- [ ] **Step 1: 準備**

- 確認 `/Applications/Kurabak.app` 不存在；存在就停止並詢問使用者，不得覆寫。
- 暫時將 `gui/Cargo.toml` 的識別碼改為 `io.github.kaguyascarlet.kurabak.dev`，避免開發憑證的授權紀錄影響正式版。
- 以 `script/bundle-mac.sh --debug` 產生版本 A（0.1.14）與 B（0.1.15），另產生一個以臨時憑證簽章的 C（0.1.15）。
- 以 `python3 -m http.server --bind 127.0.0.1` 提供 `latest.json`、zip 與校驗檔。
- `launchctl setenv` 設定 `KURABAK_ROOT`、`KURABAK_RUSTIC_CONFIG_DIR`、`KURABAK_UPDATE_API`；暫存的 `settings.toml` 含 `autostart = false`。
  沙盒中備妥一個執行時間夠長的備份任務。

- [ ] **Step 2: 不需要使用者的情況**

逐一觸發並比對 `gui.log`、畫面與 `/Applications`：

| 情況 | Expected |
|---|---|
| 從 `/Applications` 更新到 B | 自動重新啟動，頁腳為 v0.1.15；`gui.log` 有「已替換為 v0.1.15」與「更新後重新啟動」；只剩一個行程；沒有 `.Kurabak-update` |
| 更新到 C | 「更新失敗：新版的簽章與目前版本不符」，版本不變，沒有 `.Kurabak-update` |
| 校驗檔不符；下載途中停止伺服器 | 顯示失敗；恢復後再按「更新」成功 |
| 從唯讀掛載的 DMG 開啟 | 「無法寫入…」；伺服器沒有收到 zip 的請求 |
| 下載途中關閉視窗 | 更新照常完成 |

需要點擊畫面時，先確認最前方的行程是測試版；無法可靠操作的項目移到 Step 4。

- [ ] **Step 3: 有問題就以 systematic-debugging 找出原因，補上會失敗的測試後修正**

- [ ] **Step 4: 使用者操作**

1. 授予測試版完整磁碟取用權限與通知權限，按「立即更新」，確認更新後兩者仍顯示已允許。
2. 備份進行中按「更新」：先按「取消」，備份繼續；再按一次並選「終止並更新」，更新完成。

- [ ] **Step 5: 清理**

移除測試版 App（先確認識別碼為 `.dev`）、`launchctl unsetenv` 三個變數、停止伺服器、還原 `gui/Cargo.toml` 與 `Cargo.lock`。

Run: `git status --short; ls -A /Applications | grep -i kurabak; launchctl getenv KURABAK_ROOT`
Expected: 沒有輸出。

---

### Task 6: 文件

**Files:**
- Modify: `README.md`、`DESIGN.md`、`docs/superpowers/specs/2026-12-24-macos-self-update-design.md`

- [ ] **Step 1: README**

- 「在 Mac 上安裝」：手動取代的段落改為「有新版時按「立即更新」即可，已授予的權限會保留。v0.1.14 以前的版本沒有自動更新，須先結束 Kurabak，
  再以新版 DMG 中的程式取代舊版一次。」
- 「更新」：移除「macOS 尚無自動更新」；「比對 `kurabak.exe.sha256` 後替換 exe」改為涵蓋兩個平台，並說明 macOS 另外驗證新版與目前版本的簽章相同；
  可寫入的要求加入 macOS（`Kurabak.app` 所在的資料夾）。
- 建置一節：`script/bundle-mac.sh` 的輸出加入 zip，說明 `--debug` 與 `KURABAK_UPDATE_API` 的用途。
- 「發版」：附件加入 `Kurabak.app.zip`、`Kurabak.app.zip.sha256`；遺失憑證的後果加入「舊版會拒絕自動更新，須手動安裝一次」。
- macOS 一節：尚未支援清單移除「自動更新」。

- [ ] **Step 2: `DESIGN.md` 第 19 項加入 `Kurabak.app.zip` 供自動更新使用；設計文件加入 Task 5 的實測結果**

- [ ] **Step 3: Commit**

Run: `grep -rn '前往下載\|尚無自動更新' README.md DESIGN.md gui/src`
Expected: 沒有輸出。

```bash
git add README.md DESIGN.md docs/superpowers/specs/2026-12-24-macos-self-update-design.md
git commit -m "文件加入 macOS 自動更新的說明"
```

---

## 完成之後（不屬於本計畫的執行範圍）

1. push 後由 CI 確認 Windows 建置，使用者在 Windows 測試更新流程沒有改變。
2. 發佈 v0.1.15。Mac 須手動安裝這一版；從 v0.1.15 到下一版才是第一次正式的自動更新，屆時完成設計文件的驗收第 1、2 項。
