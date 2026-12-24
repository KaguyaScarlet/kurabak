# 重構設計：從「一份 D: 備份設定」到「可複用的備份工具」

本文是重構方案。決策經過逐項討論，每項都附理由與被否決的替代方案。

第一版實作採「`job.toml` 產生 rustic 設定檔」；之後改為**直接編輯 rustic 自己的 profile**，產生層整個拿掉（決策 4、9、16，理由見 §17 最後一列）。本文已照現行設計更新。

交付形式為 Rust 單一執行檔，不支援 VSS。這兩項的理由見 §2 決策 7 與決策 11；它們連帶簡化了安全模型（§10）與防護清單（§13）。

---

## 1. 現況與問題

目前舊工作區是**一份特定備份工作的設定與腳本**：D:\ 全碟 → Google Drive。要再備份 E:\ 或某個資料夾，只能複製整份設定檔手動改。

實際寫死的位置：

| 寫死的值 | 出現位置 |
|---|---|
| profile 名 `gdrive`（決定設定檔名 `%APPDATA%\rustic\config\gdrive.toml`） | 7 支腳本的 `$ProfileName` 預設值 |
| repo 路徑 `rclone:gdrive:rustic/d-drive` | `config/gdrive.toml`、`gen-perfolder-config.ps1:21` |
| 來源 `D:\`、`--as-path 'D:\'`、`-Volume 'D:\'` | `02`、`03`、`vss-helper`、`gen-perfolder-config` |
| label `d-drive`、tags `["windows","d-drive","gdrive"]` | toml 的 `[backup]`／`[forget].filter-labels`，**且 `03-backup.ps1:56` 有第二份副本** |
| excludes 檔名 `d-drive.iglobs` | `00-install.ps1:113`、toml 的 `iglob-files` |
| `C:/rustic/...`（log-file、password-file、cache-dir、iglob-files） | toml 內 5 處，**`-Root` 參數改不到** |
| 排程工作名 `rustic-d-backup` / `rustic-d-maintain`、`ScriptDir` | `06-register-task.ps1` |

最後兩列說明了問題的本質：上一個 commit 把腳本的工作根目錄參數化成 `-Root`，但 toml 裡的 `C:/rustic` 沒跟著動。**同一個值散落在 toml 與 ps1 兩邊，改一邊就漂移。** `03-backup.ps1:56` 那份 `$baseTags` 是同一個病灶的第二個病例。

目標：把這個 repo 變成一個工具，建立一個 job 就能開始備份，工具處理細節。**job 的設定與資料不放在這個 repo 裡。**

---

## 2. 決策總表

| # | 決策 | 選擇 | 核心理由 |
|---|---|---|---|
| 1 | 多個備份工作是否同機共存 | 是 | 三顆碟在同一台 Windows |
| 2 | repo 拓樸 | **每個 job 一個獨立 repository** | init 參數（chunk／pack／compression）只能在 init 時決定且全 repo 共用；不同性質的資料需要不同調校。跨碟去重收益接近零 |
| 3 | job 粒度 | 一組來源路徑，可以是整顆碟，也可以是單一資料夾 | |
| 4 | 設定來源 | **rustic 自己的 profile 就是設定**，直接編輯；rustic 不管的排程時間、init 與 prune 參數放 `kurabak.toml` | 每個值只存在一處，而且那一處就是 rustic 讀的檔案。見 §6 |
| 5 | 命名 | 一個 job 名稱推導 profile 名、label 與 job 目錄 | 見 §5 |
| 6 | 排除清單 | 共用清單庫 `<root>\excludes\`，profile 以 `iglob-files` 直接引用多份 | 系統層級的排除規則沒理由存在三份；rustic 本來就接受多份清單，不必合併 |
| 7 | 交付形式 | **Rust 單一執行檔，只有 GUI** | serde 的 `deny_unknown_fields` 驗證 `kurabak.toml`，且能直接重用 rustic 自己的設定型別在測試裡驗證模板（§3.6）。所有操作（建立 job、init、備份、維護、verify、檢查、離線保存、匯入、移除）都在 GUI 裡，排程由 GUI 常駐執行（決策 15、18）。不另出命令列版：Windows 的 exe 只能二選一 subsystem，GUI 版無法正常輸出到終端機，主控台版每次啟動都會跳出主控台視窗 |
| 8 | `kurabak.toml` 格式 | **TOML** | 與 rustic profile 同格式，少一套語法要記；`deny_unknown_fields` 讓打錯 key 直接報錯而非靜默忽略；可寫註解 |
| 9 | 模板 | **帶註解的 rustic profile 原文，新增 job 時只做佔位符代換** | profile 的註解（「為什麼是這個參數」）是這個工具一半的價值，而使用者之後直接編輯的就是那份檔案。模板在測試裡用 `RusticConfig` 反序列化驗證，見 §14 |
| 10 | rustic 呼叫方式 | **呼叫 `rustic.exe` 子行程**，不直接用 `rustic_core` | 保留 `rustic -P d-drive snapshots` 這條手動逃生口；`rustic_core` 的 API 自述 early stage 會變。見 §17 |
| 11 | VSS | **不支援** | 使用場景不需要。連帶讓排程不需要管理員權限，整個 SYSTEM／ACL 安全模型消失（§10）。代價見 §11 |
| 12 | 設定檔落地 | **各留原生位置 + 絕對路徑**，零副本 | 見 §4 |
| 13 | 後端抽象 | 每種後端一份模板 | Drive 專屬的 `RCLONE_DRIVE_*` 換後端就無意義甚至有害 |
| 14 | init 參數 | 由模板給預設，寫在 `kurabak.toml` 的 `[init]`，init 前可改 | 見 §7 |
| 15 | 併發控制 | **不跨 job 上鎖**，改為新增 job 時自動錯開排程時間；同一 job 同時只有一個作業 | 見 §12 |
| 16 | 手改的保護 | **「檢查設定」（`verbs::doctor`）與執行前檢查**，抓 rustic 不會報錯的手改錯誤 | 見 §9 |
| 17 | perfolder 模式 | **刪除** | 不在使用場景；`layout` 這個維度會乘進精靈、模板與測試 |
| 18 | 排程方式與執行身分 | **GUI 常駐工作列、自帶排程器，以登入使用者身分執行，不用 SYSTEM、不用 Windows 工作排程器**；只在登入且程式開著時備份，錯過的排程不補跑 | 不用 VSS 就不需要管理員權限；使用者只需要登入時備份，不需要服務。取代原先的工作排程器方案（logon type 的取捨見 §3.7）。設計見 `docs/superpowers/specs/2026-11-10-gui-resident-scheduler-design.md` |
| 19 | 工具安裝方式 | **單一 exe，放哪都可以**；登入時啟動的登錄值在 GUI 每次啟動時改寫為目前 exe 的路徑。macOS 為 `Kurabak.dmg` 內的 `.app`，以固定的自簽憑證簽章；自動更新使用同一個 `.app` 的 `Kurabak.app.zip` | 見 §10。macOS 依簽章憑證認定更新前後是同一個程式，憑證固定才能保留完整磁碟取用權限；設計見 `docs/superpowers/specs/2026-12-23-macos-app-bundle-design.md` 與 `2026-12-24-macos-self-update-design.md` |
| 20 | 工作根目錄 `<root>` | **`%LOCALAPPDATA%\kurabak\data\`** | 使用者設定檔目錄預設只有本人讀得到，密碼檔不必另鎖 ACL；不用 Roaming 是因為 `cache\` 可達數 GB。見 §4、§10 |

---

## 3. 查證過的平台事實

以下幾點是方案的前提，已查 rustic／rclone 原始碼與文件確認。

### 3.1 `rustic -P` 可以吃絕對路徑

`rustic -P C:\rustic\jobs\d-drive\rustic.toml snapshots` 可行，v0.11.1 起（[PR #1687](https://github.com/rustic-rs/rustic/pull/1687)）。原理：rustic 把 profile 字串當檔名用 `PathBuf::push()` 接到候選目錄後面，而 Rust 的 `push` 遇到絕對路徑會取代整個路徑。副檔名可加可不加（v0.11.0 加了會變成 `.toml.toml`，本工具要求 0.11.4 以上）。

環境變數 `RUSTIC_USE_PROFILE` 語意相同。沒有 `--config` 之類的旗標。

**⚠ 陷阱：`-P` 指到不存在的檔案時 rustic 不會報錯**，只在 `Warn` 等級記一行 `using no config file, none of these exist: ...` 然後帶著預設值繼續。排程裡打錯一個字，症狀是「看起來有跑但行為完全不對」。對策見 §13。

### 3.2 profile 搜尋順序與官方文件相反

原始碼實際順序：

1. `%APPDATA%\rustic\config\<profile>.toml`
2. `%PROGRAMDATA%\rustic\config\<profile>.toml`
3. `.\<profile>.toml`（**目前工作目錄排最後**）

[官方文件](https://rustic.cli.rs/docs/commands/init/configuration_file.html)寫的是 global → user → cwd，前兩者順序寫反了。本方案走絕對路徑，不依賴搜尋順序，但「cd 到 job 目錄讓 rustic 自己找」這條退路不成立（會被 `%APPDATA%` 蓋掉）。

### 3.3 `RCLONE_CONFIG` 可指定 rclone.conf 絕對路徑

rclone 的環境變數通則（`--config` → `RCLONE_CONFIG`）成立，且是**取代**預設搜尋而非追加。rustic 的 `[global.env]` 走 `std::env::set_var()` 設進自己的行程環境，而 `rclone serve restic` 子行程沒有 `env_clear()`，完整繼承。

備份改以登入使用者身分執行後（決策 18），`%APPDATA%` 本來就解析得到 rclone.conf，這一招不再是必要手段。rclone 模板仍然寫入絕對路徑，理由有二：profile 自我描述，換使用者或改以其他身分執行時不會靜默失敗；檢查設定可以直接驗證這個路徑存在。

（rustic 會用 `.env()` 顯式注入隨機的 `RCLONE_USER` / `RCLONE_PASS`，這兩個會蓋掉 `[global.env]` 的同名設定。我們不使用它們。）

### 3.4 rustic 設定檔是 `deny_unknown_fields`

`RusticConfig`、`GlobalOptions`、`[backup]`、`[forget]`、`[repository]` 等全部標了 `#[serde(deny_unknown_fields)]`，多一個欄位就啟動失敗。

所以**排程時間、init 與 prune 參數必然放在獨立的 `kurabak.toml`**，不能塞進 rustic 的 profile。唯一能自由放 key 的是型別為 `BTreeMap<String,String>` 的幾個表：`[global.env]`、`[repository.options]`、`[global.metrics-labels]` —— 拿它們存工具的設定會變成 rustic 的環境變數或後端參數，不採用。

### 3.5 支援的後端與字串格式

| 後端 | repository 字串 |
|---|---|
| local | `C:\rustic\repo`（無 scheme 即 local） |
| rclone | `rclone:<remote>:<path>` |
| rest | `rest:http://host:8000/` |
| opendal | `opendal:<service>`（s3、b2、gdrive、sftp、webdav…，細項放 `[repository.options]`） |

**⚠ 陷阱：Windows 本機路徑不能用正斜線。** 解析規則是「取第一個 `:` 前的當 scheme」，`C:/rustic/repo` 會被判成 scheme `C` 而失敗（rustic_core 的測試裡這個 case 標了 `#[should_panic]`）。要用 `C:\rustic\repo` 或 `local:C:/rustic/repo`。

toml 的其他路徑（`log-file`／`cache-dir`）用正斜線沒問題，但 `repository` 是地雷。新增 job 與檢查設定都會檢查它（`profile::check_repository`）。

rustic 另有原生的 `opendal:gdrive`（不經 rclone），但那套 Drive 調校（`RCLONE_DRIVE_*` 與 `RCLONE_TPSLIMIT`）全是 rclone 的旋鈕，換 opendal 等於整組重做，沒有理由換。

### 3.6 `rustic-rs` 可以當 library 依賴，設定型別是公開的

crates.io 上的 `rustic-rs` 有 lib target，`rustic_rs::config::RusticConfig` 是公開型別，欄位為 `global` / `repository` / `snapshot_filter` / `backup` / `forget` / `copy` / `mount` / `webdav`（查證：docs.rs 上 0.11.4）。

所以每份模板代換後的 profile 可以用**真正那個型別**反序列化驗證一遍：欄位名打錯、巢狀層級放錯、型別不符，全部在這一步爆掉，而不是在半夜的排程裡爆。

caveat：`rustic-rs` 是 abscissa 應用程式的 lib target，不是設計給外部使用的公開 API，跨版本可能無預警改動。因此它只放 `[dev-dependencies]`，見 §14。

### 3.7 工作排程器的 logon type（歷史紀錄，已不適用）

排程原本打算註冊成 Windows 工作排程，當時評估過 logon type 的三個選項。後來改為 GUI 常駐排程（決策 18，
設計見 `docs/superpowers/specs/2026-11-10-gui-resident-scheduler-design.md`），這一節的待查證項隨之取消，
`schedule`、`unschedule` 與 `src/schedule.rs` 已移除。下表留作取捨紀錄：

| logon type | 免密碼 | 使用者未登入時會跑 | 備註 |
|---|---|---|---|
| `TASK_LOGON_INTERACTIVE_TOKEN` | 是 | **否** | 最簡單，但關機／登出期間不備份 |
| `TASK_LOGON_S4U` | 是 | 是 | 需要「以批次工作登入」權限；**無法用使用者憑證存取網路資源** |
| `TASK_LOGON_PASSWORD` | 否 | 是 | 要把密碼存進排程，明確不採用 |

GUI 常駐排程的效果等同 `INTERACTIVE_TOKEN`：使用者未登入時不備份，這是使用者的決定（只需要在有登入時備份）。

---

## 4. 檔案佈局

原則：**每個檔案只有一份**，位置各有理由。`%PROGRAMDATA%\rustic\config\` 與 `C:\Windows\System32\config\systemprofile\AppData\Roaming\rclone\` 兩個位置**完全不再使用**。

```
<任意位置>\kurabak.exe    ← 工具本身，單一檔案（macOS：/Applications/Kurabak.app）
rustic.exe                          ← PATH 上任何位置

%LOCALAPPDATA%\kurabak\data\  ← 即 <root>，可用 KURABAK_ROOT 覆寫
  excludes\                         ← 排除清單庫，新增 job 時寫入內建清單（已存在不覆寫）
    common.iglobs                     各 job 的 profile 以絕對路徑引用，改一份影響所有引用者
    dev-artifacts.iglobs
    ...
  jobs\
    d-drive\
      kurabak.toml                   ← 排程時間、init 與 prune 參數（手改）
      secrets\
        repo-password.txt
        repo-config.json            ← init 時匯出，可讀性參考
      cache\                        ← rustic 索引 + tree pack 快取
      logs\                         ← rustic 自己的 log
      state\                        ← 本工具的執行紀錄
    photos\
      ...

%APPDATA%\rustic\config\
  d-drive.toml                      ← rustic profile（手改）。Kurabak 以絕對路徑 `-P` 指它，
  photos.toml                         你也可以 rustic -P d-drive 手動操作

%APPDATA%\rclone\rclone.conf        ← 原地不動
```

工具本身是單一 exe，內建模板與排除清單庫（`include_str!`），所以不再有一棵需要同步的安裝目錄。這一次解掉三個舊問題：不再需要「部署」步驟、不再有兩份腳本會漂移、不再需要 `Split-Path -Parent $PSScriptRoot` 去定位相鄰的 `config\` 與 `excludes\`（複製到別處就找不到）。

### 要離線保存的檔案

執行期產物（cache、logs、state）不必保存。

| 檔案 | 遺失的後果 |
|---|---|
| `%APPDATA%\rustic\config\<job>.toml` | 重新新增 job 再把手改的部分補回去；`repository` 與 `label` 必須填回原值 |
| `jobs\<job>\kurabak.toml` | 重新新增 job |
| `jobs\<job>\secrets\repo-password.txt` | **資料永久無法還原**，rustic 無救援機制 |
| `%APPDATA%\rclone\rclone.conf` | 重新 OAuth 授權即可，不會失去資料 |
| profile 引用的 `*.iglobs` | 只影響排除規則，不影響還原 |

離線保存（`verbs::portable`）負責把它們打包並**驗證完整性**（密碼檔在不在、`rclone.conf` 裡真的有 profile 指名的那個 remote）。手動複製的風險不是「檔案在兩個目錄」，是「以為備份了但少一個，要到還原那天才發現」。

**export 產物的安全要求**：裡面同時有 repo 密碼與 Drive 的 OAuth refresh token，等於整個 Drive 的鑰匙。備份包是未加密的 zip（不壓縮），用任何解壓工具都打得開；保管責任交給使用者（加密隨身碟、密碼管理器），畫面上明確警告。**不能存進同一個 Drive**。

---

## 5. 識別字推導

job 名稱 `d-drive`（即 job 目錄名）推導出：

| 用途 | 值 | 可改 |
|---|---|---|
| rustic profile 名／設定檔名 | `%APPDATA%\rustic\config\d-drive.toml` | 否 |
| 快照 `label` 與 `[forget].filter-labels` | `d-drive` | 否，檢查設定會檢查，維護不符就拒絕執行 |
| repo 路徑尾段 | `rustic/d-drive` | 是，精靈問的預設值；之後直接改 profile |
| job 目錄 | `<root>\jobs\d-drive\` | 否 |

label 寫在使用者手改的 profile 裡，所以「不可改」只能靠檢查擋。改錯的後果是 forget 把保留策略套到別人的快照上，或永遠找不到自己的快照。

舊設計是 profile 名 `gdrive`、label `d-drive`、路徑 `rustic/d-drive` 三套命名，沒帶來任何好處，只讓每支腳本都要記兩個名字。

### tags 預設為空

舊 toml 的 `tags = ["windows","d-drive","gdrive"]` 在 `03-backup.ps1:56` 有第二份副本要人工同步 —— 因為 rustic 的 tag 合併策略是 `overwrite_empty`，命令列給了 `--tag` 就會整組覆蓋設定檔的 tags，所以腳本必須自己把基礎標籤補回去。

新設計**預設不設 tags**。理由：

- `label` 已經是 job 識別，`[forget].filter-labels` 用 label 就夠
- 父快照比對的分組鍵是 `host,label,paths`，與 tags 無關
- tags 的剩餘用途只有「手動標記 `keep` / `archive` 讓 forget 永久保留」

設定檔 tags 為空，`--tag keep` 就不需要補回任何東西，那份副本從根本消失。

**對既有 D: 的影響**：切換後的新快照不再帶 `windows` / `gdrive` 這兩個 tag。不影響 forget（走 label）、不影響父快照比對（走 host+label+paths），只影響 `rustic snapshots --filter-tags` 這類手動查詢的一致性。可接受。

---

## 6. 兩個設定檔

每個 job 是兩個手改的檔案，各管各的，沒有任何值同時存在兩邊。

**rustic profile**（`%APPDATA%\rustic\config\<job>.toml`）：rustic 讀的一切 —— repository、密碼檔、cache、log、來源、排除清單、保留策略、rclone 環境變數。它就是 rustic 原生的設定檔，文件看 rustic 的；`rustic -P <job>` 直接可用。頻寬上限寫成 `[global.env]` 的 `RCLONE_BWLIMIT`，per-job 而非帳號級共享：目的地不一定是 Google Drive，且通常只有首次種子備份容易撞 750 GB/日。

**`kurabak.toml`**（`<root>\jobs\<job>\kurabak.toml`）：rustic 不管、但本工具需要的東西。

```toml
backup = 'daily 02:00'
maintain = 'weekly sun 04:00'

# ⚠ 以下都是 TOML table。table 標頭之後的裸 key 都屬於那個 table，
#   所以新增頂層設定要加在這一行之上。

# 只在建立 repository 時生效
[init]
chunk-size = '2MiB'
pack-size = '128MiB'
pack-growfactor = 32
compression = 1

# 維護時傳給 rustic prune（rustic 的 profile 沒有 prune 區段）
[prune]
max-unused = '20%'
```

`[prune].max-unused` 省略時為 20%，不沿用 rustic 的 5%：在 Google Drive 這類慢速後端上，5% 會為了回收少量空間把大量部分使用的 pack 下載、重打包、再上傳（實測一次要搬 1.8 TiB 只回收 365 GiB）。rustic 0.11.4 的設定檔沒有 `[prune]`，`[forget]` 又是 `deny_unknown_fields`，所以只能由本工具從命令列傳。

排程字串只有四種形式：`daily HH:MM`、`every N days HH:MM`（1–365）、`weekly mon,thu HH:MM`、`monthly D HH:MM`（1–28）。由 GUI 的內建排程器解讀（`job::Schedule::next_after`，規則見設計文件 `docs/superpowers/specs/2026-11-10-gui-resident-scheduler-design.md` §3.2）。每月只到 28 號，因為 29–31 號在小月份不存在。「每 N 天」以該 job 最近一次執行的開始時間為基準，沒有紀錄時用程式啟動時間。

`kurabak.toml` 的 Rust 結構標 `#[serde(deny_unknown_fields, rename_all = "kebab-case")]`：`chunck-size` 打錯一個字母會直接報錯並指出行號，而不是靜默沿用預設值。job 名稱不寫在檔案裡，由目錄名決定，所以不會有「檔案裡的名字和目錄名不一致」這種狀態。

---

## 7. 模板

每份模板是 `templates/<name>/` 下的兩個檔案：帶註解的 `rustic.toml` 與 `kurabak.toml`。新增 job 時只做 `{{…}}` 佔位符代換（名稱、來源、remote、repo 路徑、備份時間、幾個絕對路徑）後原樣寫出。模板決定的是預設值：後端專屬環境變數、init 參數、引用哪幾份排除清單、保留策略。這些精靈預設不問（收在「進階」區），寫在檔案裡讓使用者直接改。

| 模板 | 後端 env | init 參數 | 預設排除 | 適用 |
|---|---|---|---|---|
| `gdrive-media` | 完整 Drive 那組（750 GB 限速、pacer、`USE_TRASH=true`、`ACKNOWLEDGE_ABUSE`） | 大 pack（128 MiB + growfactor 32）、chunk 2 MiB、zstd 1 | common | 媒體／已壓縮檔為主 |
| `gdrive-general` | 同上 | 大 pack、chunk 1 MiB、zstd 6 | common + dev-artifacts | 文件／原始碼／資料庫傾印 |
| `local` | 無 | rustic 預設 pack、chunk 1 MiB、zstd 6 | common | 外接硬碟、NAS |
| `default` | 無 | 全部 rustic 原生預設 | common | 其他 rclone remote，細節自己調 |

模板以 `include_str!` 編進 exe。要做出第二個相似的 job，直接複製一份既有的 profile 改就好，不需要自訂模板的機制。

`local` 模板的 `repository` 必須是反斜線的絕對路徑（見 §3.5），精靈在寫檔前檢查。

排除清單庫（`common`、`dev-artifacts`、`games`、`vm-images`）同樣編進 exe，新增 job 時寫進 `<root>\excludes\`（已存在的不覆寫，那可能是改過的版本）。profile 以 `iglob-files` 直接引用多份，模板裡沒啟用的寫成註解行，取消註解即可。

---

## 8. 作業

所有作業都從 GUI 啟動，實作在 `src/verbs/`：

| 作業 | 實作 | 作用 |
|---|---|---|
| 新增 job | `new::create_job` | 精靈：選模板 → 問名稱、來源、目的地、排程 → 寫出 profile 與 `kurabak.toml`（不動遠端） |
| 建立 repository | `run::init_with` | chunk／pack／compression 只能在這一步決定，取自 `kurabak.toml` 的 `[init]` |
| 沿用既有 repository | `run::adopt_repo` | 放入原本的密碼檔，確認打得開 |
| 備份 | `run::backup_with` | 增量備份；首次備份失敗或中止後再備份一次即可，已上傳的資料會沿用 |
| 維護 | `run::maintain_with` | forget + prune + check |
| verify | `run::verify_with` | 還原演練：還原一小塊並逐檔比對 SHA256 |
| 檢查設定 | `doctor::check_job` | 見 §9 |
| 離線保存／匯入 | `portable::export_to`／`import_from` | 打包成 zip／還原備份設定 |
| 移除 job | `run::remove_job` | 含 `%APPDATA%` 那份 profile，不動遠端資料 |

其餘 rustic 操作（`snapshots`、`ls`、`restore`…）直接用 `rustic -P <job>`，不經本工具轉發。

有幾個決定**只能在 init 時做且事後不可改**（chunk size、compression、pack size —— 改了只影響新資料，舊 pack 要全量 repack 等於重傳整個 repo）。它們的選值理由寫在 `kurabak.toml` 的註解裡，精靈的「進階」區可以在建立 job 前修改。

---

## 9. 手改的檢查

profile 是使用者直接編輯的檔案。rustic 自己會擋掉打錯的欄位名（§3.4），擋不到的是「欄位合法、值錯了、備份悄悄失效」的那一類。本工具的檢查只針對這一類：

| 檢查 | rustic 不擋的後果 | 誰在檢查 |
|---|---|---|
| `[backup].label` 與 `[forget].filter-labels` 都是 job 名稱 | forget 把保留策略套到別人的快照上，或永遠找不到自己的快照 | 檢查設定；維護不符就拒絕執行 |
| `password-file` 指向 job 目錄那一份 | init 在別處產生密碼、離線保存打包錯的檔案 | 檢查設定、init、離線保存 |
| 本機 `repository` 是反斜線的絕對路徑 | 被判成 scheme、或 repo 建在啟動行程的當前目錄 | 檢查設定、init、新增 job |
| 每份 `iglob-files` 存在，每一行都以 `!` 開頭 | 一行不帶 `!` 就讓整顆碟只剩那一行匹配到的檔案（§13 防護 7） | 檢查設定；備份不符就拒絕執行 |
| 來源路徑存在 | rustic 只記 warning，快照照樣建立但少了整顆碟 | 檢查設定；備份不符就拒絕執行 |
| rustic 接受這份 profile | 啟動失敗（`deny_unknown_fields`） | 檢查設定跑 `rustic -P <profile> show-config` |

另外檢查設定也檢查密碼檔、`RCLONE_CONFIG` 指向的檔案與 rclone remote。

---

## 10. 安全模型

不支援 VSS 之後，備份不需要管理員權限（決策 11、18），**舊設計的整套 SYSTEM／ACL 模型隨之消失**：

- 排程由 GUI 以登入使用者身分執行，因此「能修改工具就等於取得 SYSTEM」這條推論不成立，exe 所在目錄不必鎖 ACL
- `%APPDATA%` 由 GUI 行程自己解析得到，不必複製任何檔案到 systemprofile
- 登入時啟動寫在 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`，單一實體與通知也都是一般使用者權限；不必存任何密碼（歷史上的 logon type 取捨見 §3.7）
- repo 密碼在 `<root>\jobs\<job>\secrets\`。`<root>` 位於使用者設定檔目錄下，繼承 `C:\Users\<user>` 的預設 ACL（本人、SYSTEM、Administrators），其他一般使用者讀不到，工具不另外設定 ACL

**不得把 `<root>` 改到使用者設定檔目錄之外**（例如 `C:\rustic` 或 exe 旁邊）而不補上 ACL：`C:\` 底下新建的目錄預設 Users 群組讀得到，密碼檔會對機器上所有使用者公開。`KURABAK_ROOT` 指到別處時，這件事由使用者自己負責。

備份內部呼叫 `rustic -P C:\Users\<user>\AppData\Roaming\rustic\config\d-drive.toml ...`。代價是綁定到特定使用者的 profile 路徑；換使用者要把 profile 搬到新使用者的 `%APPDATA%\rustic\config\`。

GUI 的登入時啟動登錄值形如 `"C:\Tools\kurabak.exe" --background`，每次啟動都改寫為目前 exe 的路徑，所以搬動 exe 後開啟一次即可。macOS 上對應的是 `~/Library/LaunchAgents/io.github.kaguyascarlet.kurabak.plist`（`RunAtLoad`，不設 `KeepAlive`），同樣每次啟動改寫。設計見 `docs/superpowers/specs/2026-11-10-gui-resident-scheduler-design.md`。

---

## 11. 不支援 VSS 的後果

唯一的行為改變：**被獨占鎖定的檔案會讀取失敗**。rustic 記一筆 warning 後繼續，那個檔案不會進快照。

實務上會中的是：開著的資料庫檔、Outlook `.ost`、正在寫入的日誌、某些同步用戶端的狀態檔。對一顆以媒體與文件為主的資料碟，這通常是零星幾個檔案。

**這是使用場景的判斷，不是技術限制。** 如果日後 D: 上出現「必須一致快照」的資料（例如常駐的資料庫），就得回頭加 VSS，而那會把決策 11、18 與 §10 整節推翻（需要管理員權限 → 需要 SYSTEM 或提權 → 需要鎖工具的 ACL）。屆時請把這段連帶關係一起重新評估，不要只加一個 `use-vss` 欄位。

備份完成後報告被跳過的檔案數；數字異常增長是「有東西常駐鎖檔」的訊號。

---

## 12. 併發

**不跨 job 上鎖。**同一 job 同時只有一個作業（排程時間到了但同一 job 有作業在跑時，等它結束後執行，見設計文件 §3.2）；不同 job 之間不互斥。

原先考慮全機一把 mutex，理由是三個 job 同時跑會互搶記憶體、日誌交錯、cache I/O 疊加。但在新佈局下這些理由大多不成立：

- 日誌：`log-file` 與 `state\` 都在 `jobs\<job>\` 底下，本來就分開了
- 記憶體：每個進行中的分塊上傳緩衝一塊 `RCLONE_DRIVE_CHUNK_SIZE`（64M），同時幾個由 rustic 的並行請求數決定，實務上不是問題
- 上行頻寬：確實會互相擠壓，但已歸到「使用者自行管理」

真正會發生的狀況是：連建三個 job、每次都接受預設的 `02:00`，三個排程同時啟動。對策是 **精靈建立新 job 時讀一遍既有 job 的 `backup` 時刻（不論頻率），撞時間就自動往後推一小時並告知**：

```
  偵測到 d-drive 已排在 02:00，本 job 改排 03:00（可自行修改）
```

---

## 13. 實作時必須寫進去的防護

| # | 風險 | 對策 |
|---|---|---|
| 1 | `-P` 指到不存在的檔案時 rustic 靜默使用預設值（§3.1） | 每個作業呼叫 rustic 前先驗證解析出的 toml 存在，不存在就中止 |
| 2 | Windows 本機 repo 路徑用正斜線會被判成 scheme（§3.5） | 新增 job、init、檢查設定都檢查 `repository`：本機路徑在 Windows 必須是反斜線的絕對路徑；macOS 須以 `/` 開頭且不得含 `:` |
| 3 | rustic 設定檔 `deny_unknown_fields`，舊版不認得新選項會直接報錯 | 版本檢查（`rustic --version` 低於 `MIN_RUSTIC_VERSION` 就警告） |
| 4 | 模板或手改寫錯欄位名，要到執行才發現 | 測試對每份模板都用 `RusticConfig` 反序列化驗證（§14）；手改由檢查設定跑 `rustic show-config` 抓（§9） |
| 5 | 密碼檔被覆蓋 = 既有 repo 永久打不開 | `init` 偵測到既有密碼檔一律保留不動，提示改用 `rustic key add` |
| 6 | `.toml` 不可含 BOM、`.iglobs` 行尾不可變動 | Rust 寫檔預設無 BOM；寫檔時明確寫 `\n` 而非依賴平台預設，並在 `.gitattributes` 對 `templates/` 標 `-text` |
| 7 | iglobs 每一行都必須以 `!` 開頭，否則變成白名單、其餘檔案全被排除 | 備份前與檢查設定驗證 profile 引用的每份清單，違反就中止 |
| 8 | `sources` 用雙引號寫 `"D:\"` 會是 TOML 語法錯誤，寫 `"D:\temp"` 則 `\t` 被轉義成 tab | 精靈寫出時一律用 literal string（單引號）；備份前驗證每個 source 路徑存在 |
| 9 | 手改 `kurabak.toml` 時把新的頂層 key 加在 `[init]` 之後，該 key 會被解成 `init` 的欄位並報錯（§6） | 錯誤訊息要指出「這個 key 目前屬於哪個 table」，而不是只說 unknown field |
| 10 | 子行程的 stderr 含進度輸出，不等於失敗 | 以 exit code 判定成敗；stderr 原文寫進 `state\` 供事後追查 |

---

## 14. 專案結構與依賴

```
gui/                  ← GUI（kurabak），出貨的 exe
src/                  ← library：GUI 呼叫的備份邏輯
  job.rs              ← kurabak.toml 的結構、驗證、識別字推導
  profile.rs          ← 讀取 rustic profile，以及 §9 的檢查
  template.rs         ← 內建模板與佔位符代換
  rustic.rs           ← 呼叫 rustic.exe 的封裝
  verbs/              ← 各作業（新增 job、init、備份、維護、verify、檢查、離線保存、移除）
templates/
  <name>/rustic.toml  ← 以 include_str! 編進 exe
  <name>/kurabak.toml
  excludes/*.iglobs
tests/
  templates.rs        ← 每份模板代換後 → RusticConfig 反序列化
```

依賴，以及為什麼是它：

| crate | 用途 |
|---|---|
| `serde` + `toml` | `kurabak.toml` 與讀取 rustic profile |
| `anyhow` | 錯誤 |
| `rustic-rs`（**dev-dependency**） | 只為 `config::RusticConfig` 型別，用於測試驗證 |

`rustic-rs` 放 dev-dependency 而非正式依賴的理由：「模板欄位寫錯」是開發期的錯誤類別，抓在測試裡就夠，不需要讓出貨的 exe 背上整套 CLI 的依賴樹（clap、abscissa_core…）；而它不是公開 API，跨版本可能改（§3.6），放在測試裡壞掉是 CI 紅燈，放在正式依賴裡壞掉是使用者的事。

執行期的驗證因此不靠 `RusticConfig`，改為檢查設定以 `rustic -P <profile> show-config` 探測，讓 rustic 自己報 unknown field。這對「使用者手改 profile 改錯」有效，而那是測試管不到的情況。

---

## 15. D: 的遷移步驟

前提：**種子備份跑完之前完全不碰 D:。** 現在能做的只有用新工具建 E:／H: 的 job 走一遍流程 —— 但如果它們也備到同一個 Drive 帳號，**種子備份也要等 D: 跑完再開**，否則兩個種子一起撞 750 GB/日。

### 階段 0 — 判定種子完成

```powershell
Get-Content C:\rustic\state\seed-*.log -Tail 20     # 找「✔ 快照建立成功」
rustic -P gdrive snapshots                          # 要看到至少一個 d-drive 快照
```

`02-seed-backup.ps1` 的重試迴圈必須已自行結束，不是被 Ctrl+C 掉的。

### 階段 1 — 記下三個不可變的值

切換後必須逐字一致，否則 forget 對不上舊快照、或下次備份找不到父快照而重讀 10 TB：

```powershell
rustic -P gdrive snapshots --json | ConvertFrom-Json |
    Select-Object -First 1 -Property label, tags, paths, hostname
```

- `label` 維持 `d-drive`
- `paths` 維持 `D:\`
- `hostname` 不變（別在切換時改機器名）

父快照比對的分組鍵是 `host,label,paths`，任一變動即找不到父快照。

**`paths` 這一項要特別確認。** 舊的 VSS 流程是掛載卷影再用 `--as-path 'D:\'` 把路徑改寫回去，所以快照裡的 `paths` 是 `D:\`。新流程直接以 `D:\` 為來源，`paths` 自然也是 `D:\` —— 兩者應該一致，但這是整個遷移最值得先驗的一個值。若階段 0 查出來的不是 `D:\`，改 profile 的 `sources` 去對齊它，不要反過來。

### 階段 2 — 建立新 job（尚未影響任何東西）

在 GUI 按「新增 job」：模板 `gdrive-media`、名稱 `d-drive`。

目的地填**既有值**：remote `gdrive`、repo 路徑 `rustic/d-drive`。repo 已 init 過，精靈做到「確認並建立檔案」就關閉，**不要建立 repository**，`kurabak.toml` 的 `[init]` 對它沒有作用。

### 階段 3 — 搬移狀態（搬移，不是重建）

```powershell
# cache 重建的話第一次跑要從 Drive 重抓整份索引（10 TB 規模可能數小時）
$job = "$env:LOCALAPPDATA\kurabak\data\jobs\d-drive"
Move-Item C:\rustic\cache "$job\cache"

Move-Item C:\rustic\secrets\repo-password.txt "$job\secrets\"
Move-Item C:\rustic\secrets\repo-config.json  "$job\secrets\"
```

### 階段 4 — 逐項比對新舊 toml

```powershell
Compare-Object (Get-Content "$env:APPDATA\rustic\config\gdrive.toml") `
               (Get-Content "$env:APPDATA\rustic\config\d-drive.toml")
```

之後在 job 頁按「檢查設定」。

新 profile 是手改的檔案，舊 `gdrive.toml` 裡要保留的調校（例如 `RCLONE_BWLIMIT`）直接搬進來。

`[backup]` 段特別盯這四個，它們直接決定父快照比對行為，不一致就是重讀 10 TB：

```
ignore-inode = true
ignore-ctime = false
set-devid    = "hardlink"
set-ctime    = "yes"
```

### 階段 5 — 三道驗證

```powershell
rustic -P d-drive repoinfo          # 連得上、密碼對、rclone 找得到
rustic -P d-drive snapshots         # 看得到既有快照 → repo 路徑對
rustic -P d-drive backup --dry-run  # 排除規則沒變樣
```

第三步的檔案數與總量要跟種子備份當時相近。差很多有兩個可能：排除清單組錯了（「一大包 iglobs 拆成分層」這個改動唯一能驗出來的地方），或是少了 VSS 導致一批鎖定中的檔案讀不到（§11）。dry-run 的 warning 會區分這兩者。

### 階段 6 — 真實增量，唯一的成敗判準

在 job 頁按「立即備份」。

在任務頁的 log 盯 `Files: x new, y changed, z unmodified` 的 `unmodified` 是否為絕大多數，耗時應該是分鐘到小時級。如果開始重讀整碟（進度從 0 爬 10 TB、預估十幾小時），立刻按「中止」，回階段 4 比對那四個欄位與階段 1 的三個值。

**此時舊的 `gdrive.toml` 還在，`rustic -P gdrive` 隨時可用 —— 階段 6 成功之前都可以完整回滾。**

### 階段 7 — 拆舊的（不歸點）

```powershell
# 先移除舊排程，否則舊排程與 GUI 的排程會同時對同一個 repo 跑備份
powershell -File <舊工作區>\scripts\06-register-task.ps1 -Remove

Remove-Item "$env:APPDATA\rustic\config\gdrive.toml"
# 新工具不使用 C:\rustic。先確認階段 3 的 cache 與 secrets 已經搬走
Remove-Item C:\rustic -Recurse
```

在 job 頁按「離線保存…」，存到離線位置。

之後 GUI 依 `kurabak.toml` 排程。**不移除舊的排程，舊排程與 GUI 就會同時對同一個 repo 備份。**

---

## 16. 舊工作區的處置

整個 PowerShell 工作區不再維護，但**不要在階段 6 通過之前刪掉**（那是回滾路徑）。其中這幾項即使日後要撈也沒有價值：

| 檔案 | 理由 |
|---|---|
| `config/gdrive-perfolder.toml.example` | perfolder 模式不在使用場景 |
| `scripts/gen-perfolder-config.ps1` | 同上 |
| `00-install.ps1` 的 `-Layout` 參數 | 同上 |
| `scripts/vss-helper.ps1` | 決策 11 |

取代 perfolder 的做法：profile 的 `sources` 就是一個陣列 —— 想備份三個資料夾就寫三個路徑進同一個快照，或建三個 job。這比 `-Layout` 更直白，也涵蓋「只備份單一資料夾」的場景。

有價值、要搬進 Rust 版的是**知識而非程式碼**：

- `config/gdrive.toml` 裡 rclone 調校的選值與理由 → `templates/gdrive-*/rustic.toml` 的註解（在 `rclone serve restic` 下無效的已刪除，模板 `[global.env]` 開頭有說明）
- `excludes/d-drive.iglobs` → 拆成 `common` / `dev-artifacts` / `games` / `vm-images`
- `02-seed-backup.ps1` 認出配額錯誤與無法重試錯誤的字串 → `src/rustic.rs` 的 `explain_failure`
- 各腳本裡「為什麼是這個參數」的註解 → 對應位置

---

## 17. 被否決的替代方案

| 方案 | 否決理由 |
|---|---|
| 全部 job 共用一個 repository，用 label 區分 | chunk／pack／compression 只能 init 時決定且全 repo 共用，不同性質的資料無法各自調校；prune 一次要掃全部；任一碟的 forget 誤設會動到別碟；repo 損壞是全損。跨碟去重收益接近零 |
| **繼續用 PowerShell 交付** | 原方案。它的優勢建立在「VSS、工作排程、icacls 在 PowerShell 裡是原生的」—— 不支援 VSS 且不需要 ACL 鎖工具之後，只剩工作排程一項，換不回 serde、`deny_unknown_fields` 的 `kurabak.toml` 驗證、以及重用 `RusticConfig` 驗證模板（§3.6）這三項收益 |
| **直接用 `rustic_core`，不呼叫 `rustic.exe`** | 最有吸引力：沒有 toml 要產生、沒有 profile、`-P` 靜默 fallback（§3.1）與正斜線 scheme（§3.5）兩個陷阱一併消失。但要自己重做 `snapshots` / `repoinfo` / `ls` 等查詢指令，否則 §15 階段 5 沒有工具可用；且失去 `rustic -P d-drive snapshots` 這條手動逃生口。`rustic_core` 自述 API early stage 會變（目前 0.13.0，MSRV 1.91）。留給第二版 |
| `kurabak.toml` 用 `.psd1` | 原方案。`Import-PowerShellDataFile` 零依賴且能寫註解，但打錯的 key 被靜默忽略，而且它綁定 PowerShell 交付 |
| `kurabak.toml` 用 `.json` | 不能寫註解，而這個工具的價值有一半在註解裡 |
| `rustic-rs` 當正式依賴，在執行期驗證 profile | 「模板欄位寫錯」是開發期錯誤，測試就抓得到；正式依賴要背整套 CLI 依賴樹，而 `rustic-rs` 的 lib 不是公開 API（§3.6）。執行期改用唯讀 rustic 指令探測，對手改的情況也有效（§14） |
| 模板編在程式裡（`match` 分支） | 模板本身就是使用者要讀的 profile 原文，放成獨立檔案才讀得到、測得到 |
| 允許外部目錄覆寫內建模板 | 模板只影響新增 job 時寫出的第一份檔案；要做出第二個相似的 job，複製既有的 profile 改就好 |
| 排程以 SYSTEM 執行 | 原方案的必要之惡（VSS 需要管理員權限）。不用 VSS 就不需要，而它的代價是「能改工具就等於取得 SYSTEM」，得連帶鎖整個 `bin\` 的 ACL |
| 排程存明文密碼（`TASK_LOGON_PASSWORD`） | 見 §3.7，有免密碼選項就不該存密碼 |
| 全部收攏到 `C:\rustic`（含 rclone.conf） | `rustic -P d-drive` 短指令失效；rclone.conf 要在 `C:\rustic` 放第二份，而它是**手改**的檔案，真的會漂移 |
| `<root>` 用 `C:\rustic` | 第一版實作。`C:\` 底下的新目錄預設 Users 群組讀得到，得另外用 icacls 鎖 `jobs\`，忘了跑就是密碼公開；而 profile 與排程本來就綁定使用者，全機共用的位置沒有換到任何東西 |
| `<root>` 放在 exe 旁邊（便攜式） | profile 與排程工作都寫絕對路徑，搬動資料夾就壞；排程工作與 rclone token 本來就不在資料夾裡，帶不走。密碼檔安全與否取決於 exe 放哪；exe 放在要備份的碟上時，`cache\`、`logs\` 會被備份進 repo。換機器用離線保存／匯入 |
| `<root>` 用 `%APPDATA%`（Roaming） | `cache\` 可達數 GB，漫遊設定檔會在每次登入登出時同步它 |
| `%APPDATA%` 那份 + 複製一份到 `%PROGRAMDATA%` | 絕對路徑已經解決讀取問題，不需要第二份；且 `%PROGRAMDATA%` 預設 ACL 允許一般使用者建檔，那份 toml 的 `password-file` / `repository` 可被竄改指向他處 |
| `%APPDATA%` 那份改成指向 job 目錄的 hardlink | 兼得自足與短指令，但引入 hardlink 概念且跨 volume 要退化成複製，複雜度不值得 |
| 帳號級共享設定（`accounts/<account>.toml` 放 bwlimit） | 目的地不一定是 Drive；通常只有首次種子容易撞配額，增量超標機率低 |
| 全機一把併發 mutex | 新佈局下日誌已分開、記憶體非瓶頸；真正會發生的是排程撞時間，精靈自動錯開即可 |
| perfolder 下一資料夾一 label | `filter-labels` 是一長串，新增頂層資料夾忘了更新就會讓那個資料夾的快照永不被 forget。（連同整個 perfolder 模式一併刪除） |
| **`job.toml` 為單一真實來源，rustic profile 由它產生**（第一版實作） | `job.toml` 的欄位大多只是 rustic profile 換個寫法，產生器、`apply` 的 diff 確認、檢查設定的一致性檢查、以及 rustic 新增欄位時要同步的 schema，全都是為了抵消「多一層格式」自己帶來的風險。產生層真正保護的只有 label／filter-labels 不被改錯與 iglobs 的 `!` 規則，這兩項改由檢查設定與執行前檢查擋住（§9）。代價是改模板不再影響既有 job |

---

## 18. 下一步

1. **GUI 常駐排程在 Windows 上的實機驗收**：工作列、通知、登入時啟動（驗收項目見設計文件與 README「尚未實測的部分」）
2. D: 種子備份完成後，照 §15 遷移
