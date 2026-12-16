# macOS 支援（第一階段）

## 為什麼

Kurabak 目前只以 Windows 為目標。macOS 上能編譯、能用 `cargo run -p kurabak` 開發，但實際使用會卡在幾個地方：
本機 repo 路徑一律被判定為錯誤、從 Finder 啟動時找不到 rustic 與 rclone、中止備份後 rclone 殘留、
rclone 設定檔路徑錯誤、macOS 隱私權限擋下讀取時沒有任何說明。畫面上的範例路徑與用詞也全是 Windows 的。

本階段讓 macOS（Apple Silicon）上的核心流程可用：建立任務、備份、中止、還原。
同時訂下平台相關程式碼的組織慣例，之後補通知、登入時啟動、自動更新、打包時沿用同一套做法。

## 目標

- macOS 上可建立並執行本機 repo（`/Volumes/...`）與 Google Drive（rclone）任務。
- 從 Finder、Dock 啟動也能找到 Homebrew、MacPorts、cargo 安裝的 rustic 與 rclone；找不到時可在設定頁指定位置。
- 中止備份或結束程式時，rustic 與它啟動的 rclone 一起結束。
- 隱私權限（完整磁碟取用權限）擋下讀取時，使用者看得到原因與處理方式。
- 畫面上的範例路徑、預設值、用詞依平台顯示。
- 平台相關程式碼有一致、可維護的組織方式（見「平台程式碼慣例」）。

## 非目標

- 失敗通知、登入時啟動、內建更新、.app 打包、程式碼簽章與公證、發佈流程（下一階段）。
- Intel Mac、Linux。Linux 不是支援目標，但不刻意讓它無法編譯（見慣例 4）。
- 從 macOS 還原 Windows 建立的快照，或反之。

## 反目標（做了反而算失敗）

- Windows 上的行為因本次改動而改變（除了設定頁新增的執行檔欄位，以及 Telegram 說明文字改為平台中立）。
- 平台差異散落成到處的 `if cfg!(windows)`，或出現「`not(windows)` 就等於 macOS」卻沒有註明的分支。
- 為了平台抽象引入 trait 物件或執行期多型。

## 使用者決定的事

- 範圍：只做先前盤點的第一節（無法使用的問題）與第三節（畫面文字與預設值）。
- 架構：只支援 Apple Silicon（`aarch64-apple-darwin`）。
- 尋找 rustic、rclone：**兩種都做**——程式內補上常見安裝目錄，且設定頁可指定執行檔位置。
- 簽章與公證：先不處理。
- CI：新增 macOS 測試 job，失敗時擋發佈。

## 平台程式碼慣例

參考的做法：

- **Rust 標準函式庫** `std::sys`：每個平台一個檔案，對外介面相同，由 `mod.rs` 依 `cfg` 選一個再 re-export；
  平台專屬程式碼集中在該層，由 tidy 腳本強制（`library/std/src/sys/pal/mod.rs`、`tools/tidy/src/pal.rs`）。
- **restic、rclone（Go）**：同一個套件內以檔名後綴 `_windows.go`、`_unix.go` 分開實作，函式簽名一致，
  共用邏輯留在無後綴的檔案。
- **Zed／gpui**：每個平台一個子模組（`gpui/src/platform/mac`、`windows`、`linux`）。Zed 用 trait 是為了
  測試用的假平台；本專案沒有這個需求，所以不採用 trait。

本專案的慣例：

1. **行為差異 → 平台檔案。** 呼叫作業系統 API 或外部程式、且兩平台做法不同的模組，改成目錄模組，平台實作放
   `windows.rs`、`unix.rs`，`mod.rs` 以下列方式選取，對外只暴露相同簽名的函式：

   ```rust
   #[cfg_attr(windows, path = "windows.rs")]
   #[cfg_attr(unix, path = "unix.rs")]
   mod imp;
   ```

   （`cfg_select!` 需要的 Rust 版本高於 crate 的 `rust-version = "1.89"`，所以用 `cfg_attr(path)`。）
   共用邏輯與測試留在 `mod.rs`。

2. **差異能化為資料的 → 參數化的純函式，所有主機都測。** 例如 repo 路徑檢查寫成
   `check_repository_for(repo, Os::Windows | Os::Macos)`，對外的 `check_repository(repo)` 傳入 `Os::HOST`。
   這延續既有做法（`to_snapshot_path(tree, windows: bool)`、`build_tree_with_sep`），也滿足專案規則
   「以 `\` 分隔的輸入撰寫測試」：macOS 上的 `cargo test` 照樣涵蓋 Windows 分支。

3. **單一值（字串、路徑、指令名）→ 相鄰的成對 `#[cfg]` 常數**，不必開檔案：

   ```rust
   #[cfg(windows)]
   pub const TRAY_NAME: &str = "工作列圖示";
   #[cfg(unix)]
   pub const TRAY_NAME: &str = "選單列圖示";
   ```

   既有的 `ui/mod.rs:118` `if cfg!(windows) { "explorer" } else { "open" }` 屬於此類，可留著。

4. **cfg 的分支只用 `windows` 與 `unix`。** `unix` 分支的內容以 macOS 為準（文字、範例路徑都寫 macOS 的），
   在 `unix.rs` 檔頭註明。只有 macOS 才有的功能（完整磁碟取用權限）用 `target_os = "macos"`，
   其他平台不提供該功能。不用 `not(windows)`：它在閱讀時看不出指的是哪個平台。

5. **不建立「平台抽象層」模組。** 平台差異留在各自的功能模組裡（`process`、`profile`、`tools`…），
   不集中到一個 `platform` 大雜燴；std 的集中是因為它要支援數十個平台，本專案只有兩個。

**套用範圍〔設計者的決定〕**：本階段改動到的模組（`process`、新的 `tools`、`profile` 的 repo 檢查、`paths` 的
rclone 設定檔路徑）依慣例整理。`notify`、`autostart`、`updater` 目前只有 Windows 實作加一個空殼，等下一階段補上
macOS 實作時再改成平台檔案，本階段不動。

## 行為

### 1. 本機 repo 路徑檢查

`src/profile.rs` 的 `check_repository` 目前只接受 Windows 路徑，含 `/` 就拒絕。

改為 `check_repository_for(repo, os)`（慣例 2）：

- **macOS**：以 `/` 開頭的是本機路徑，**先於** scheme 規則判斷——不得含 `:`。
  不以 `/` 開頭的才套用下一條 scheme 規則；兩者皆不符即為錯誤。
- 開頭是多字元 scheme（`rclone:`、`rest:`、`opendal:`…）→ 兩平台都放行，同現在。
- **Windows**：維持現有規則（不含 `/`、須為碟符或 UNC 絕對路徑）。
- macOS 規則的依據：rustic_backend 0.7.0 `util.rs` 的 `location_to_type_and_path`，在非 Windows 上只要含 `:` 就把冒號前的部分當
  scheme，`/Volumes/a:b` 會被判成不存在的 backend。`~` 開頭不會被展開，屬於「不以 `/` 開頭」，一併擋下。
- 錯誤訊息的範例路徑依 `os` 給：Windows `E:\rustic\<name>`，macOS `/Volumes/Backup/rustic/<name>`。

呼叫端（精靈 `gui/src/model/wizard.rs:226`、`src/template.rs` 的測試等）改用 `check_repository`（主機平台）。
既有以 Windows 路徑寫成的測試改呼叫 `check_repository_for(…, Os::Windows)`，另補 macOS 的案例。

### 2. 尋找 rustic 與 rclone

**問題**：從 Finder、Dock、登入項目啟動的 app 只拿到 launchd 的 PATH（`/usr/bin:/bin:/usr/sbin:/sbin`），
Homebrew 的 `/opt/homebrew/bin` 不在其中。`src/rustic.rs` 的 `exe_path()` 回傳 `"rustic"` 靠 PATH 找；
rustic 再以 `Command::new("rclone")` 啟動 rclone（rustic_backend 0.7.0 `rclone.rs` 的 `RcloneBackend::new`），
同樣靠 rustic 行程的 PATH。

**做法**：新增 core 模組 `tools`，統一決定「子行程看到的 PATH」與「rustic 執行檔」：

- **搜尋目錄**，依序：
  1. 設定頁指定的 rustic、rclone 執行檔所在目錄（有指定才加）。
  2. 繼承的 PATH。
  3. 平台常見安裝目錄（慣例 3 的成對常數）：
     - macOS：`/opt/homebrew/bin`（Homebrew，Apple Silicon）、`/usr/local/bin`（Homebrew 舊位置、手動安裝）、
       `/opt/local/bin`（MacPorts）、`~/.cargo/bin`（`cargo install rustic-rs`）。
     - Windows：無。winget、scoop、安裝程式都會寫入使用者 PATH，現況沒有問題。
- **rustic 執行檔**：設定頁有指定就用它；否則在搜尋目錄中找 `rustic`。
- **所有外部程式**：`process::command` 為每個 Command 設定 `PATH` 環境變數為上述搜尋目錄。
  rustic 啟動 rclone 時繼承這個 PATH，所以不必改 profile 的 `rclone-command`。
  `Command::new("rustic")` 在 Unix 與 Windows 上都會以子行程被設定的 PATH 搜尋程式（std `Command` 文件的
  Platform-specific behavior）；實作時仍以明確解析出的絕對路徑啟動 rustic，畫面才能顯示「目前使用」的位置。
- 搜尋目錄裡找執行檔用 `which` crate 的 `which_in`（成熟、處理 Windows 的 `PATHEXT` 與 Unix 的執行權限），
  不自己寫。〔設計者的決定〕

**設定**：GUI 的 `settings.toml` 新增兩個選填欄位 `rustic_path`、`rclone_path`（預設空白，表示自動偵測）。
GUI 啟動時與設定變更時把它們交給 core（`tools::configure(...)`，行程內全域一份，如同 `process::GLOBAL`）。

- rclone 欄位只用來把它的目錄加進搜尋目錄。rustic 一律以 `rclone` 為名呼叫，所以檔名不是 `rclone`
  （Windows 為 `rclone.exe`）時，設定頁拒絕儲存並說明原因。
- 指定的檔案不存在時，設定頁顯示錯誤，不儲存。

**設定頁**（兩平台都有，位於現有「rustic」區塊）：

- 「rustic 執行檔」「rclone 執行檔」兩列，各有輸入框、「選擇」按鈕（檔案挑選）、清除即回到自動偵測。
- 每列下方顯示「目前使用：/opt/homebrew/bin/rustic」或「找不到 rclone」。
- 變更後重新執行現有的 rustic 版本偵測（`rustic_check`）。

**錯誤訊息**：`src/rustic.rs` 的 `SpawnFailed` 目前說「設定 KURABAK_RUSTIC_EXE 或把 rustic 放進 PATH」，改為指向設定頁的
「rustic 執行檔」。`explain_failure` 的「找不到 rclone：未安裝或不在 PATH 中」同樣改為提示設定頁的「rclone 執行檔」。

**留給實作者**：`KURABAK_RUSTIC_EXE` 環境變數（測試的 `FakeRustic` 依賴它）要保留為開發用覆寫，或讓測試改走
`tools::configure`。依專案規則不保留向後相容，擇一即可；README「在非 Windows 平台開發」一節要同步。

### 3. rclone 設定檔路徑

`src/paths.rs` 的 `rclone_config_path()` 在沒有 `APPDATA` 時用 `directories` 的 `config_dir()`，macOS 上是
`~/Library/Application Support/rclone/rclone.conf`，但 rclone 在 macOS 上讀的是 `~/.config/rclone/rclone.conf`。
模板因此把錯誤的路徑寫進 profile 的 `RCLONE_CONFIG`。

改為與 rclone 自己的規則一致（rclone `fs/config/config.go` 的 `makeConfigPath`）：

- 兩平台：`RCLONE_CONFIG` 有設定就用它（同現在）。
- Windows：`%APPDATA%\rclone\rclone.conf`（同現在）。
- macOS：`$XDG_CONFIG_HOME/rclone/rclone.conf`，未設定時 `~/.config/rclone/rclone.conf`。
  rclone 另會沿用舊版的 `~/.rclone.conf`（若存在）——此檔存在而前者不存在時用它。

依慣例 1 或 3 放置；這是單一路徑的計算，實作者判斷用成對的 `#[cfg]` 函式即可。

### 4. 中止時連同 rclone 一起結束

`src/process.rs` 在 Unix 上只對登記的 rustic pid 送 SIGTERM，rclone 留在背景。Windows 由 Job Object 處理。

依慣例 1 把 `process` 的平台部分拆成 `process/windows.rs`（現有的 Job Object、`CREATE_NO_WINDOW`、`taskkill`）
與 `process/unix.rs`：

- `command()`：Unix 上 `CommandExt::process_group(0)`，子行程成為新行程群組的組長，它啟動的 rclone 預設在同一群組。
- 結束：對整個群組送 SIGTERM（`kill -TERM -- -<pid>`，沿用現在呼叫 `kill` 指令的方式）。
- `job` 的 Unix 空殼維持不變。

已知限制：rclone 若自行改變行程群組就不會被結束；rclone 不會這麼做，不另處理。

測試：啟動一個會再啟動孫行程的子行程（例如 `sh -c 'sleep 30 & wait'`），結束後確認孫行程也已結束。
此測試只在 Unix 執行，失敗代表中止後 rclone 會殘留。

### 5. 完整磁碟取用權限（僅 macOS）

macOS 的隱私權限（TCC）會擋下讀取 `~/Desktop`、`~/Documents`、`~/Library` 的部分內容、外接與網路磁碟，
錯誤為 `Operation not permitted (os error 1)`。權限的歸屬是啟動 rustic 的 app（`cargo run` 時是終端機）。

三處處理：

- **備份後的略過清單**：`src/verbs/run.rs` 的 `report_skipped` 加認 `operation not permitted`。
  最後那行說明改為平台文字（慣例 3）：Windows 維持 VSS 的說明；macOS 說明這些檔案被隱私權限擋下，
  並指向設定頁的「完整磁碟取用權限」。
- **整次失敗的解讀**：來源根目錄本身無法讀取時整次備份失敗。`explain_failure` 在 macOS 上認得
  `operation not permitted`，回傳「macOS 隱私權限阻擋讀取：請於設定頁授予完整磁碟取用權限」。
- **設定頁新區塊「完整磁碟取用權限」**（只在 macOS 顯示）：
  - 狀態「已授權」或「尚未授權」。偵測方式：嘗試讀取一個只有完整磁碟取用權限才能讀的位置
    （例如 `~/Library/Application Support/com.apple.TCC/TCC.db`），以 `EPERM` 判定為尚未授權。
    實作時以 macOS 實機確認所選位置的行為。
  - 「開啟系統設定」按鈕：開啟 `x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles`。
  - 說明文字：在清單中加入 Kurabak，若從終端機啟動則加入該終端機程式；授權後需要重新啟動該程式。
    本階段沒有 .app，實際上權限歸屬於啟動它的終端機；打包後（下一階段）改為只寫 Kurabak。
  - 每次顯示設定頁時重新偵測，不做常駐監看。

### 6. 畫面文字與預設值

依慣例 3 以成對常數提供，Windows 的值維持現狀：

| 位置 | Windows（不變） | macOS |
|---|---|---|
| `src/verbs/new.rs` 的 `default_repo_path`（本機模板） | `E:\rustic\<name>` | `/Volumes/Backup/rustic/<name>` |
| `gui/src/ui/wizard.rs:355` 來源輸入框提示 | `例如 D:\ 或 D:\Photos` | `例如 /Users/<使用者>/Documents 或 /Volumes/Photos`，`<使用者>` 代入實際的使用者目錄 |
| `gui/src/ui/wizard.rs:953` repo 說明 | `…例如 E:\rustic\<名稱>…` | `…例如 /Volumes/Backup/rustic/<名稱>…` |
| `gui/src/notify.rs:12` 關閉視窗提示 | 「工作列圖示的『結束』」 | 「選單列圖示的『結束』」 |
| `gui/src/ui/overview.rs:333` 錯誤 | 「無法建立工作列圖示」 | 「無法建立選單列圖示」 |

「工作列圖示」與「選單列圖示」只定義一次（`tray.rs` 的常數），兩處引用。只寫進 `gui.log` 的訊息不改。

兩平台共用的修改：

- `gui/src/ui/settings.rs:198` Telegram 說明「備份或維護失敗時，除 Windows 通知外另傳送 Telegram 訊息。」改為
  「備份或維護失敗時另傳送 Telegram 訊息。兩欄皆留空即停用。」：macOS 目前沒有系統通知，原句在 macOS 上不成立。
- 四個模板的 `ignore-inode` 註解只講了 Windows，改為兩平台都成立的理由（檔案經複製、還原或磁碟重組後
  inode／檔案索引會變）。設定值不變。
- `gui/src/settings.rs:13` `autostart` 的 doc comment 拿掉「Windows」。

### 7. 排除清單

`templates/excludes/common.iglobs` 新增「macOS 系統檔」一節，與現有 Windows 一節並列；同一份清單兩平台共用，
對方平台的 pattern 不會匹配任何東西。〔設計者的決定：不拆成平台各自的清單檔，模板就不必依平台分支〕

至少包含：`.DS_Store`、`.Trashes`、`.Trash`、`.Spotlight-V100`、`.fseventsd`、`.DocumentRevisions-V100`、
`.TemporaryItems`、`Library/Caches`、`Library/Logs`、`.MobileBackups`。
每行以 `!` 開頭、註解頂格（`validate_iglobs` 的規則）。

iCloud Drive（`Library/Mobile Documents`）**不排除**〔設計者的決定〕：排除會讓使用者以為已備份的文件不在快照裡。
已知風險：開啟「最佳化 Mac 儲存空間」時，僅存在雲端的檔案在讀取時才下載，首次備份可能觸發大量下載。
本階段只在 README 記下，不在程式內處理。

### 8. 文件

- README「在非 Windows 平台開發」一節：改寫成同時說明 macOS 為支援平台、尚未支援的項目（通知、登入時啟動、
  自動更新、打包）、新的執行檔設定與搜尋目錄。
- `DESIGN.md` 若有寫死「只支援 Windows」的段落，同步修正。

### 9. CI

新增 `macos-latest`（Apple Silicon runner）的 `cargo test --workspace` job，與現有 Windows test job 並列，
設定比照（`rust-cache`、`CARGO_PROFILE_DEV_DEBUG: 0`）。**加入 `release` 的 `needs`**：macOS 測試失敗時不發佈。
（使用者決定）不建置 macOS 發佈檔。

## 驗收

本階段沒有 .app。在 Finder 雙擊裸執行檔會經由「終端機」啟動、帶著登入 shell 的 PATH，測不到第 2 節的問題。
因此以模擬 launchd 環境的方式啟動〔設計者的決定〕：

```
env -i HOME="$HOME" USER="$USER" PATH=/usr/bin:/bin:/usr/sbin:/sbin target/release/kurabak
```

- 以上述方式啟動：首頁偵測到 Homebrew 安裝的 rustic，Google Drive 任務能啟動 rclone。
- 建立本機模板任務，repo 為 `/Volumes/<外接磁碟>/rustic/<name>`，備份、還原成功。
- 建立 Google Drive 模板任務，產生的 profile 中 `RCLONE_CONFIG` 為 `~/.config/rclone/rclone.conf`，備份成功。
- 備份進行中按「中止」：`pgrep rclone` 找不到殘留。
- 未授予完整磁碟取用權限時備份 `~/Library`：略過清單出現隱私權限說明；設定頁顯示「尚未授權」，按鈕開啟正確的系統設定頁。
- 設定頁指定 rustic 執行檔後，「目前使用」更新且版本偵測重跑。
- Windows CI 全綠，Windows 上的畫面文字除 Telegram 說明外沒有變化。

## 留給實作者

- `tools` 模組的確切 API 與它和 `rustic::exe_path`、`installed_version` 的整併方式。
- `KURABAK_RUSTIC_EXE` 的去留（見第 2 節）。
- 完整磁碟取用權限偵測所讀取的確切位置。
- 排除清單除上列以外的項目。
