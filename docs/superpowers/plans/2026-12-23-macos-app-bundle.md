# macOS .app 打包 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 每次發佈同時產生以固定自簽憑證簽章的 `Kurabak.dmg`，並讓程式在 `.app` 中的行為正確。

**Architecture:** cargo-bundle 依 `gui/Cargo.toml` 的 metadata 產生 `.app` 與 DMG 並簽章；`script/bundle-mac.sh`
是本機與 CI 共用的唯一入口，負責備妥憑證與檢查產出。程式端改三處：Dock 圖示跟著主視窗、暫時路徑不登記
登入時啟動、macOS 的「更新」改為開啟 Release 頁面。

**Tech Stack:** cargo-bundle 0.12.0、bash、macOS 內建的 `/usr/bin/openssl`（LibreSSL）與 `codesign`、gpui-kit 0.11、GitHub Actions。

**Spec:** `docs/superpowers/specs/2026-12-23-macos-app-bundle-design.md`

## Global Constraints

- 只支援 Apple Silicon。不做公證、自動更新、失敗通知。
- Bundle identifier：`io.github.kaguyascarlet.kurabak`。Release 附件：`Kurabak.dmg`；`kurabak.exe`、`kurabak.exe.sha256` 與 Windows artifact 名稱 `kurabak` 不得改變。
- 憑證路徑 `target/signing.p12`，密碼環境變數 `KURABAK_SIGNING_PASSWORD`。私鑰與密碼不得進版控，也不得印在輸出或 log。
- cfg 分支只用 `windows` 與 `unix`；macOS 專屬功能用 `target_os = "macos"`；單一值用成對 `#[cfg]` 常數；不新增 `not(windows)`。
- GUI 畫面文字用書面語與「」；註解與測試 doc 遵循 `~/.claude/CLAUDE.md`。
- GUI 測試屬性為 `#[::core::prelude::v1::test]`。改碼後跑 `cargo fmt --all`。
- cargo 不在預設 PATH：先執行 `export PATH="$HOME/.cargo/bin:$PATH"`。
- 從 `target/` 或打包後執行 GUI 測試時，一律以 `KURABAK_ROOT`、`KURABAK_RUSTIC_CONFIG_DIR` 指向暫存目錄，並先寫入 `settings.toml`（`autostart = false`），否則會改寫使用者真正的 LaunchAgent。
- 不 push。commit 訊息結尾加 `Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>`。

## 已實測的 cargo-bundle 行為

- metadata 中的路徑（`icon`、`info_plist_exts`、`apple_signing_p12`）都相對於**執行時的目錄**，不是 `gui/`。一律從 repo 根目錄執行，路徑以 `gui/` 開頭。
- 找不到 `icon` 或 `info_plist_exts` 的檔案時**不報錯，直接略過**；找不到 `.p12` 時則失敗。
- `-f dmg` 輸出 `target/release/bundle/dmg/Kurabak.dmg`，同目錄留有 `Kurabak.app`。
- 能讀取 LibreSSL 產生的 `.p12`。Homebrew 的 OpenSSL 3 預設演算法未測，所以指定 `/usr/bin/openssl`。

## Review Focus

- 圖示或 `CFBundleLocalizations` 被默默略過：腳本必須失敗 → Task 1 Step 5。
- CI 缺少 secret 時改用自動產生的憑證並發佈：必須失敗 → Task 6 Step 3。
- 以暫時路徑啟動且登入時啟動為開啟：不得改寫既有的 plist，設定頁須說明 → Task 3 測試。
- 關閉視窗後從選單列或再次開啟程式叫回視窗：Dock 圖示與選單須恢復，視窗在最前 → Task 4 Step 4。
- 自動檢查發現新版而使用者按頁腳按鈕：macOS 不得凍結作業或開始下載 → Task 5。

---

### Task 1: 打包設定與腳本

**Files:**
- Modify: `gui/Cargo.toml`
- Create: `gui/assets/macos/Info.plist.ext`
- Create: `script/bundle-mac.sh`（可執行）

**Interfaces:**
- Produces: `script/bundle-mac.sh`，無參數，從任何目錄執行皆可。成功時最後一行印出 DMG 路徑。
  環境變數 `KURABAK_SIGNING_FINGERPRINT`（選填，SHA-1 十六進位小寫）有值時：禁止自動產生憑證，且簽章憑證須與它相符。

- [ ] **Step 1: 在 `gui/Cargo.toml` 加入設定**

`[package]` 加上 `description = "圍繞 rustic 自己的 profile 運作的備份工作管理工具"`，檔尾加上：

```toml
# 路徑相對於執行 cargo bundle 的目錄（repo 根目錄），見 script/bundle-mac.sh
[package.metadata.bundle]
name = "Kurabak"
identifier = "io.github.kaguyascarlet.kurabak"
icon = ["gui/assets/icon.svg"]
category = "public.app-category.utilities"
apple_signing_p12 = "target/signing.p12"
apple_signing_password_env = "KURABAK_SIGNING_PASSWORD"

[package.metadata.bundle.osx]
minimum_system_version = "11.0"
info_plist_exts = ["gui/assets/macos/Info.plist.ext"]
```

- [ ] **Step 2: 建立 `gui/assets/macos/Info.plist.ext`**

```xml
  <key>CFBundleLocalizations</key>
  <array>
    <string>zh-Hant</string>
  </array>
```

- [ ] **Step 3: 建立 `script/bundle-mac.sh`**

`#!/bin/bash`、`set -euo pipefail`，先 `cd` 到 repo 根目錄。依序：

1. `cargo bundle --version` 不是 0.12.0（含未安裝）→ 印出 `cargo install cargo-bundle --version 0.12.0 --locked` 並以 1 結束。
2. `target/signing.p12` 不存在時：
   - `KURABAK_SIGNING_FINGERPRINT` 有值 → 印出「缺少簽章憑證」並以 1 結束。
   - 否則以 `/usr/bin/openssl` 產生開發憑證，匯出為 `target/signing.p12`；中間檔放 `mktemp -d` 並以 `trap` 刪除。
     憑證參數：RSA 2048、`-days 7300`、`CN=Kurabak Development`、
     `basicConstraints=critical,CA:false`、`keyUsage=critical,digitalSignature`、`extendedKeyUsage=critical,codeSigning`。
     密碼固定為 `development`。
3. `KURABAK_SIGNING_PASSWORD` 未設定時設為 `development` 並 export。
4. `rm -rf target/release/bundle/dmg`，再執行 `cargo bundle --release --package kurabak --format dmg`。
5. 檢查 `target/release/bundle/dmg/Kurabak.app`，任一不符即以 1 結束並說明原因：
   - `Contents/Resources/Kurabak.icns` 存在。
   - `plutil -extract CFBundleLocalizations json -o - Contents/Info.plist` 為 `["zh-Hant"]`。
   - `codesign --verify --strict` 成功。
   - `KURABAK_SIGNING_FINGERPRINT` 有值時：`codesign -d --extract-certificates=<暫存>/cert` 取出的 `cert0`，其 `shasum -a 1` 與之相同。
6. `echo target/release/bundle/dmg/Kurabak.dmg`。

- [ ] **Step 4: 執行並檢查**

Run: `script/bundle-mac.sh`（首次 release 建置需數分鐘）
Expected: 最後一行為 DMG 路徑。
`codesign -d -r- target/release/bundle/dmg/Kurabak.app` 含 `identifier "io.github.kaguyascarlet.kurabak" and certificate root`。

- [ ] **Step 5: 驗證失敗路徑**

各試一次後還原：

- 暫時將 `icon` 改成不存在的檔名 → 結束碼 1，指出缺少圖示。
- 暫時將 `info_plist_exts` 改成不存在的檔名 → 結束碼 1。
- `KURABAK_SIGNING_FINGERPRINT=0000 script/bundle-mac.sh` → 結束碼 1，指紋不符。
- 將 `target/signing.p12` 暫時改名並設定 `KURABAK_SIGNING_FINGERPRINT=0000` → 結束碼 1「缺少簽章憑證」，且沒有產生新的 `.p12`。

- [ ] **Step 6: Commit** `加入 macOS 打包設定與腳本，以固定憑證簽章`

---

### Task 2: 確認授權能跨版本保留（需要使用者操作）

設計文件列出的最大風險。結果為否時，**停止計畫**並與使用者重新討論簽章方式；Task 3–5 不依賴此結果，
等待使用者期間可先進行，Task 6–7 必須等到通過。

**Files:** 無（只產生測試用的檔案）

- [ ] **Step 1: 準備兩個版本**

以 Task 1 的腳本建置 A，將 `Kurabak.app` 複製到暫存目錄。暫時將兩個 `Cargo.toml` 的版本改為 `0.1.13`，
建置 B 並另外複製，再還原版本號與 `Cargo.lock`。確認兩者 `codesign -d -r-` 相同，而 `codesign -dvvv` 的 `CDHash` 不同。

- [ ] **Step 2: 請使用者操作**

`/Applications/Kurabak.app` 已存在時先詢問，不得覆蓋。經使用者同意後將 A 複製到 `/Applications`，請使用者：

1. 以 `open --env KURABAK_ROOT=… --env KURABAK_RUSTIC_CONFIG_DIR=… /Applications/Kurabak.app` 開啟，在設定頁按「開啟系統設定」，授予 Kurabak 完整磁碟取用權限，重新啟動後確認顯示已授權。
2. 結束程式，換成 B，以相同方式開啟，頁腳為 v0.1.13，確認設定頁**仍**顯示已授權。

- [ ] **Step 3: 記錄結果並清除**

將結果寫回設計文件的「風險」與簽章表格（「應可保留（待驗收）」改為實測結果與 macOS 版本）。
刪除 `/Applications/Kurabak.app` 前先徵得使用者同意，並提醒可在系統設定移除該項授權。

- [ ] **Step 4: Commit** `設計文件：記錄更新後授權是否保留的實測結果`

---

### Task 3: 暫時路徑不登記登入時啟動

**Files:**
- Modify: `gui/src/autostart/mod.rs`、`gui/src/autostart/unix.rs`

**Interfaces:**
- Produces: `fn is_translocated(exe: &Path) -> bool`（`autostart/mod.rs`，純函式，供 `unix.rs` 使用；Windows 上比照同檔的 `launch_agent_plist` 標註 `allow(dead_code)`）

- [ ] **Step 1: 寫測試**

```rust
/// 失敗代表登入時啟動登記到 App Translocation 的暫時路徑（下次登入時程式不啟動），
/// 或安裝在正常位置時被誤判而無法啟用。
#[::core::prelude::v1::test]
fn translocated_path_is_detected() {
    let t = |p: &str| is_translocated(Path::new(p));
    assert!(t("/private/var/folders/x4/abc/T/AppTranslocation/0F1E-22/d/Kurabak.app/Contents/MacOS/kurabak"));
    assert!(!t("/Applications/Kurabak.app/Contents/MacOS/kurabak"));
    assert!(!t("/Users/a/AppTranslocation-notes/Kurabak.app/Contents/MacOS/kurabak"));
}
```

- [ ] **Step 2: 執行，確認失敗**

Run: `cargo test -p kurabak autostart`
Expected: 編譯失敗，找不到 `is_translocated`

- [ ] **Step 3: 實作**

`is_translocated`：路徑的任一元件等於 `AppTranslocation`（比對元件，不比對子字串）。
`unix.rs` 的 `apply(true)` 在取得 `current_exe()` 後、讀寫 plist 之前檢查，成立時
`bail!("請將 Kurabak 移至「應用程式」資料夾後重新開啟")`。`apply(false)` 不變。
呼叫端已會顯示錯誤（`app.rs` 的 `autostart_error` 與 `set_autostart`），不需修改。

- [ ] **Step 4: 執行，確認通過**

Run: `cargo test -p kurabak autostart`
Expected: 3 passed

- [ ] **Step 5: Commit** `從暫時路徑執行時不登記登入時啟動，提示先移至「應用程式」`

---

### Task 4: Dock 圖示跟著主視窗

**Files:**
- Modify: `gui/src/app.rs`（`show_main_window`）、`gui/src/main.rs`（`main` 的 `application.run`）

**Interfaces:**
- Consumes: `App::set_activation_policy(ActivationPolicy)`、`App::on_window_closed`、`App::windows()`、
  `Application::with_windowing(WindowingRequest::Headless)`（gpui-pre 0.3.14）

- [ ] **Step 1: 實作**

`set_activation_policy` 在 Windows 上沒有作用，直接呼叫，不加 cfg。

- `show_main_window`：開啟新視窗**之前**設為 `ActivationPolicy::Regular`；既有的 `cx.activate(true)` 在其後，符合 gpui 文件的順序。開啟視窗失敗時設回 `Accessory`。
- `main`：以 `cx.on_window_closed` 註冊，`cx.windows()` 為空時設為 `Accessory`；`Subscription` 以 `.detach()` 保留。
- 背景啟動：以 `with_windowing(WindowingRequest::Headless)` 建立 application，避免 Dock 圖示在啟動時閃現。
  只在 macOS 且 `background` 為真時設定：gpui 文件說其他平台沒有作用，但 gpui-pre-windows 0.3.14 在 Headless 下
  拒絕開啟視窗（`src/platform.rs` 的 `open_window`）。
- `show_error_and_quit` 維持預設的 `Regular`。

此行為取決於視窗系統，沒有單元測試，由 Step 3、4 驗證。

- [ ] **Step 2: 編譯與既有測試**

Run: `cargo clippy --workspace --all-targets` 與 `cargo test -p kurabak`
Expected: 沒有新的警告，全部通過

- [ ] **Step 3: 驗證背景啟動**

以暫存目錄（`autostart = false`）執行 `target/debug/kurabak --background`，再執行
`lsappinfo info -only ApplicationType <pid>`。
Expected: `"UIElement"`（修改前為 `"Foreground"`）。

- [ ] **Step 4: 驗證視窗開關**

對同一個實體依序確認：

1. 以相同環境再執行一次 `target/debug/kurabak`（不帶參數）→ 第二個行程結束，第一個開啟視窗，`ApplicationType` 為 `"Foreground"`，且為最前面的程式（`lsappinfo front`）。
2. 關閉視窗 → 變回 `"UIElement"`，行程仍在執行。
3. 重複 1 → 再度為 `"Foreground"`，視窗可接受點擊，選單列的 Kurabak 選單可開啟。

- [ ] **Step 5: Commit** `Dock 圖示只在主視窗開啟時出現`

---

### Task 5: macOS 的更新改為前往下載

**Files:**
- Modify: `gui/src/ui/updater.rs`（`start_update`、`render_footer`）、`gui/src/ui/settings.rs`（新版區塊）

**Interfaces:**
- Produces（`ui::updater`，成對 `#[cfg(windows)]`／`#[cfg(unix)]` 常數）：

| 常數 | Windows | unix |
|---|---|---|
| `FOOTER_UPDATE_LABEL` | `更新` | `前往下載` |
| `SETTINGS_UPDATE_LABEL` | `立即更新` | `前往下載` |
| `UPDATE_HINT` | `更新後將自動重新啟動。` | `請下載 Kurabak.dmg，結束 Kurabak 後取代「應用程式」中的舊版。` |

- [ ] **Step 1: 實作**

- 兩處按鈕文字與設定頁說明改用上表的常數，Windows 的文字不變。
- `start_update` 開頭取得 `release` 後，將 `if cfg!(not(windows))` 區塊改為 `if cfg!(unix)`：
  `cx.open_url(&release.html_url)` 後返回。狀態維持 `Available`，不呼叫 `set_frozen`。
- 刪除「此平台不支援自動更新」。

以 `cfg!` 而非 `#[cfg]` 分支，使下載與替換的程式碼在 macOS 上仍會編譯並由既有測試涵蓋，不產生 dead code 警告。

- [ ] **Step 2: 檢查**

Run: `cargo clippy --workspace --all-targets`、`cargo test -p kurabak`、`grep -rn '此平台不支援' gui/src`
Expected: 沒有新的警告，全部通過，grep 沒有結果

- [ ] **Step 3: 目視**

暫時將 `gui/Cargo.toml` 與 `Cargo.toml` 的版本改為 `0.1.1`，以暫存目錄啟動：頁腳與設定頁顯示「前往下載」，
按下後瀏覽器開啟 Release 頁面，頁腳仍為「有新版本」。之後還原版本號與 `Cargo.lock`。

- [ ] **Step 4: Commit** `macOS 上「更新」改為開啟 Release 頁面`

---

### Task 6: CI 建置與發佈 DMG

前提：Task 2 已通過。

**Files:**
- Modify: `.github/workflows/build.yml`

- [ ] **Step 1: 產生正式憑證**

在 repo 之外、只有使用者可讀的目錄（`~/kurabak-signing/`，`chmod 700`）產生 `signing.p12`，參數同 Task 1，
但 `CN=Kurabak`，密碼以 `/usr/bin/openssl rand -base64 24` 產生並存成同目錄的 `password.txt`（600）。
目錄已存在時停止並詢問。計算 SHA-1 指紋。不得在輸出中顯示密碼或私鑰。

- [ ] **Step 2: 修改 workflow**

新增 job，指紋填入 Step 1 的值：

```yaml
  build-macos:
    runs-on: macos-latest
    env:
      KURABAK_SIGNING_PASSWORD: ${{ secrets.MACOS_SIGNING_PASSWORD }}
      # 簽章憑證的 SHA-1。憑證改變時，使用者須重新授予完整磁碟取用權限
      KURABAK_SIGNING_FINGERPRINT: <指紋>
    steps:
      - uses: actions/checkout@v4
      - run: rustup toolchain install
      - uses: Swatinem/rust-cache@v2
      - run: cargo install cargo-bundle --version 0.12.0 --locked
      - env:
          SIGNING_P12: ${{ secrets.MACOS_SIGNING_P12 }}
        run: |
          mkdir -p target
          if [ -n "$SIGNING_P12" ]; then
            printf %s "$SIGNING_P12" | base64 --decode > target/signing.p12
          else
            rm -f target/signing.p12
          fi
      - run: script/bundle-mac.sh
      - run: rm -f target/signing.p12
        if: always()
      - uses: actions/upload-artifact@v4
        with:
          name: kurabak-macos
          path: target/release/bundle/dmg/Kurabak.dmg
```

`rm -f target/signing.p12` 是為了不讓憑證進入 rust-cache 的快取。

`release`：`needs` 加入 `build-macos`；加一個 `download-artifact` 步驟取得 `kurabak-macos`；`files` 加上 `Kurabak.dmg`。
既有的 Windows 步驟與檔名不變。

- [ ] **Step 3: 本機驗證**

- `ruby -ryaml -e 'YAML.load_file(".github/workflows/build.yml")'` 沒有錯誤。
- 將本機的 `target/signing.p12` 暫時換成正式憑證，帶密碼與指紋執行腳本 → 成功。
- 移除 `target/signing.p12`、只帶指紋執行 → 結束碼 1「缺少簽章憑證」。
- 還原本機的開發憑證。

- [ ] **Step 4: Commit** `CI 建置並發佈 macOS 的 Kurabak.dmg`

- [ ] **Step 5: 交給使用者**

請使用者在 push 之前完成（`gh` 目前憑證失效，須先 `gh auth login`；也可在 GitHub 網頁的
Settings › Secrets and variables › Actions 操作）：

```
base64 -i ~/kurabak-signing/signing.p12 | gh secret set MACOS_SIGNING_P12 --repo KaguyaScarlet/kurabak
tr -d '\n' < ~/kurabak-signing/password.txt | gh secret set MACOS_SIGNING_PASSWORD --repo KaguyaScarlet/kurabak
```

並將 `signing.p12` 與密碼存入密碼管理器，確認後自行刪除 `~/kurabak-signing/`。

---

### Task 7: 文件

**Files:**
- Modify: `README.md`、`DESIGN.md`

- [ ] **Step 1: README**

- 「準備」表格：加入 `Kurabak.dmg`（macOS，Apple Silicon），連到新的「在 Mac 上安裝」。
- 新增「在 Mac 上安裝」：下載 DMG → 拖進「應用程式」→ 首次開啟被擋下時，到「系統設定 › 隱私權與安全性」按「強制打開」→
  於設定頁授予完整磁碟取用權限。說明被擋下是因為程式未經 Apple 公證；更新時結束程式後以新版取代。
- 「登入時啟動」：補上從「下載項目」直接開啟時不登記、須先移至「應用程式」；「按 X 只是收到工作列」補上 macOS 的 Dock 圖示隨視窗出現與消失。
- 「更新」：補上 macOS 顯示「前往下載」並開啟 Release 頁面。
- 「建置」：`script/bundle-mac.sh` 的用法、cargo-bundle 安裝指令、本機開發憑證與正式版的授權互不相通。
- 「發版」：附件加上 `Kurabak.dmg`；兩個 secret 的名稱、指紋位置、遺失憑證的後果。
- macOS 一節的「尚未支援」改為「失敗通知、自動更新、公證」，刪除「目前以 `cargo run`…執行」的說法。
- 「尚未實測」：移除「此平台不支援自動更新」。

- [ ] **Step 2: DESIGN.md**

交付形式（表格 #19 與檔案配置處）補上 macOS 的 `.app`、固定自簽憑證與理由，指向設計文件。

- [ ] **Step 3: 檢查**

Run: `grep -n '此平台不支援\|\.app 打包' README.md DESIGN.md`
Expected: 沒有殘留的舊說法

- [ ] **Step 4: Commit** `文件加入 Mac 的安裝、打包與憑證保管方式`

---

### 完成後

1. 完整檢查：`cargo fmt --all --check`、`cargo clippy --workspace --all-targets`、`cargo test --workspace`、
   `cargo check --target x86_64-pc-windows-msvc --lib`。
2. 使用者設定好 secret 並同意後才 push。版本號不變的 push 只建置、不發佈，先以此確認 `build-macos` 通過。
3. 發佈新版後，依設計文件「驗收」逐項在實機確認。
