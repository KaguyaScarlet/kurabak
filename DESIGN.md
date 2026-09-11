# 重構設計：從「一份 D: 備份設定」到「可複用的備份工具」

本文是重構方案，尚未實作。決策經過逐項討論，每項都附理由與被否決的替代方案。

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

目標：把這個 repo 變成一個 CLI 工具，`new` 一個 job 就能開始備份，工具處理細節。**job 的設定與資料不放在這個 repo 裡。**

---

## 2. 決策總表

| # | 決策 | 選擇 | 核心理由 |
|---|---|---|---|
| 1 | 多個備份工作是否同機共存 | 是 | 三顆碟在同一台 Windows |
| 2 | repo 拓樸 | **每個 job 一個獨立 repository** | init 參數（chunk／pack／compression）只能在 init 時決定且全 repo 共用；不同性質的資料需要不同調校。跨碟去重收益接近零 |
| 3 | job 粒度 | 一組來源路徑，可以是整顆碟，也可以是單一資料夾 | |
| 4 | 設定來源 | **`job.toml` 為單一真實來源**，rustic 設定檔由它產生 | 消滅「同一個值存在兩處」 |
| 5 | 命名 | 一個 `name` 推導所有識別字，個別欄位可覆寫 | 見 §5 |
| 6 | 排除清單 | 分層：內建清單庫可繼承 + 每個 job 可自訂 | 系統層級的排除規則沒理由存在三份 |
| 7 | 交付形式 | **Rust 單一執行檔 CLI** | 這個工具的核心是「schema → 驗證 → 產生 → diff」，那是 serde 的主場；且能直接重用 rustic 自己的設定型別驗證產生物（§3.6）。不支援 VSS 之後，Windows 平台工作只剩工作排程一項 |
| 8 | 描述檔格式 | **TOML** | 與產生物同格式，少一套語法要記；serde 的 `deny_unknown_fields` 讓打錯 key 直接報錯而非靜默忽略；可寫註解 |
| 9 | 產生方式 | **文字模板產生，再用 rustic 的型別反序列化驗證** | 序列化 `RusticConfig` 無法輸出註解，而產生物的註解（「為什麼是這個參數」）是這個工具一半的價值。驗證放在測試而非執行期，見 §14 |
| 10 | rustic 呼叫方式 | **呼叫 `rustic.exe` 子行程**，不直接用 `rustic_core` | 保留 `rustic -P d-drive snapshots` 這條手動逃生口；`rustic_core` 的 API 自述 early stage 會變。見 §17 |
| 11 | VSS | **不支援** | 使用場景不需要。連帶讓排程不需要管理員權限，整個 SYSTEM／ACL 安全模型消失（§10）。代價見 §11 |
| 12 | 設定檔落地 | **各留原生位置 + 絕對路徑**，零副本 | 見 §4 |
| 13 | 後端抽象 | 結構化 `backend` + 模板 | Drive 專屬的那 8 個 `RCLONE_DRIVE_*` 換後端就無意義甚至有害 |
| 14 | init 參數 | 由模板決定，模板數量少 | 見 §7 |
| 15 | 併發控制 | **不上鎖**，改為 wizard 自動錯開排程時間 | 見 §12 |
| 16 | 產生物保護 | **重產前顯示 diff 並要求確認**，允許手改 | 見 §9 |
| 17 | perfolder 模式 | **刪除** | 不在使用場景；`layout` 這個維度會乘進 wizard、schema、產生器與測試 |
| 18 | 排程執行身分 | **登入使用者，不用 SYSTEM** | 不用 VSS 就不需要管理員權限。見 §3.7 的待查證項 |
| 19 | 工具安裝方式 | **單一 exe 複製到 `C:\rustic\bin\`** | 見 §10 |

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

排程改以登入使用者身分執行後（決策 18），`%APPDATA%` 本來就解析得到 rclone.conf，這一招不再是必要手段。產生器仍然寫入絕對路徑，理由有二：產生的 toml 自我描述，換使用者或改以其他身分執行時不會靜默失敗；`doctor` 可以直接驗證這個路徑存在。

（rustic 會用 `.env()` 顯式注入隨機的 `RCLONE_USER` / `RCLONE_PASS`，這兩個會蓋掉 `[global.env]` 的同名設定。我們不使用它們。）

### 3.4 rustic 設定檔是 `deny_unknown_fields`

`RusticConfig`、`GlobalOptions`、`[backup]`、`[forget]`、`[repository]` 等全部標了 `#[serde(deny_unknown_fields)]`，多一個欄位就啟動失敗。

所以**描述檔必然是獨立檔案**，不能把 job 中繼資料塞進 rustic 的 toml。唯一能自由放 key 的是型別為 `BTreeMap<String,String>` 的幾個表：`[global.env]`、`[repository.options]`、`[global.metrics-labels]` —— 我們不需要用到，「此檔由工具產生」寫成 TOML 註解即可。

### 3.5 支援的後端與字串格式

| 後端 | repository 字串 |
|---|---|
| local | `C:\rustic\repo`（無 scheme 即 local） |
| rclone | `rclone:<remote>:<path>` |
| rest | `rest:http://host:8000/` |
| opendal | `opendal:<service>`（s3、b2、gdrive、sftp、webdav…，細項放 `[repository.options]`） |

**⚠ 陷阱：Windows 本機路徑不能用正斜線。** 解析規則是「取第一個 `:` 前的當 scheme」，`C:/rustic/repo` 會被判成 scheme `C` 而失敗（rustic_core 的測試裡這個 case 標了 `#[should_panic]`）。要用 `C:\rustic\repo` 或 `local:C:/rustic/repo`。

這會影響產生器：toml 的其他路徑（`log-file`／`cache-dir`）用正斜線沒問題，但 `repository` 是地雷。

rustic 另有原生的 `opendal:gdrive`（不經 rclone），但那套 Drive 調校（8 個 `RCLONE_DRIVE_*`）全是 rclone 的旋鈕，換 opendal 等於整組重做，沒有理由換。

### 3.6 `rustic-rs` 可以當 library 依賴，設定型別是公開的

crates.io 上的 `rustic-rs` 有 lib target，`rustic_rs::config::RusticConfig` 是公開型別，欄位為 `global` / `repository` / `snapshot_filter` / `backup` / `forget` / `copy` / `mount` / `webdav`（查證：docs.rs 上 0.11.4）。

所以產生器寫出的 toml 可以用**真正那個型別**反序列化驗證一遍：欄位名打錯、巢狀層級放錯、型別不符，全部在這一步爆掉，而不是在半夜的排程裡爆。這一項是選擇 Rust 的主要理由。

caveat：`rustic-rs` 是 abscissa 應用程式的 lib target，不是設計給外部使用的公開 API，跨版本可能無預警改動。因此它只放 `[dev-dependencies]`，見 §14。

### 3.7 尚待查證（實作排程功能前必須先確認）

工作排程以登入使用者身分執行時，logon type 的三個選項各有代價：

| logon type | 免密碼 | 使用者未登入時會跑 | 備註 |
|---|---|---|---|
| `TASK_LOGON_INTERACTIVE_TOKEN` | 是 | **否** | 最簡單，但關機／登出期間不備份 |
| `TASK_LOGON_S4U` | 是 | 是 | 需要「以批次工作登入」權限；**無法用使用者憑證存取網路資源** |
| `TASK_LOGON_PASSWORD` | 否 | 是 | 要把密碼存進排程，明確不採用 |

S4U 那條限制對本案**可能**無妨 —— rclone 走的是 rclone.conf 裡的 OAuth token，不是使用者的網路憑證。但這一點未經實測。實作時先用 S4U 建一個 job 跑完整一輪 backup 確認，不成立就退回 `INTERACTIVE_TOKEN` 並在 `new` 的 wizard 裡說明「只在登入時備份」。

---

## 4. 檔案佈局

原則：**每個檔案只有一份**，位置各有理由。`%PROGRAMDATA%\rustic\config\` 與 `C:\Windows\System32\config\systemprofile\AppData\Roaming\rclone\` 兩個位置**完全不再使用**。

```
C:\rustic\
  bin\
    rustic-helper.exe               ← 工具本身，單一檔案
    rustic.exe                      ← 或放 PATH 上任何位置，由描述檔或 PATH 決定
  templates\                        ← 選用。存在時覆寫內建模板，見 §7
  jobs\
    d-drive\
      job.toml                      ← 描述檔。唯一手寫的檔案
      custom.iglobs                 ← 本 job 自訂排除（選用，手寫）
      excludes\
        merged.iglobs               ← 產生物：繼承的清單 + custom 合併
      secrets\
        repo-password.txt           ← ACL 鎖
        repo-config.json            ← init 時匯出，可讀性參考
      cache\                        ← rustic 索引 + tree pack 快取
      logs\                         ← rustic 自己的 log
      state\                        ← 本工具的執行紀錄
    photos\
      ...

%APPDATA%\rustic\config\
  d-drive.toml                      ← 產生物。排程用絕對路徑指它，
  photos.toml                         你也可以 rustic -P d-drive 手動操作

%APPDATA%\rclone\rclone.conf        ← 原地不動
```

工具本身是單一 exe，內建模板與排除清單庫（`include_str!`），所以 `C:\rustic\bin\` 不再是一棵需要同步的目錄樹。這一次解掉三個舊問題：不再需要「部署」步驟、不再有兩份腳本會漂移、不再需要 `Split-Path -Parent $PSScriptRoot` 去定位相鄰的 `config\` 與 `excludes\`（複製到別處就找不到）。

### 要離線保存的只有三個檔案

產生物一律可重建，執行期產物不必保存。

| 檔案 | 遺失的後果 |
|---|---|
| `jobs\<job>\job.toml` | 重跑 wizard 重填 |
| `jobs\<job>\secrets\repo-password.txt` | **資料永久無法還原**，rustic 無救援機制 |
| `%APPDATA%\rclone\rclone.conf` | 重新 OAuth 授權即可，不會失去資料 |
| `custom.iglobs`（若有） | 只影響排除規則，不影響還原 |

`export` 動詞負責把它們打包並**驗證完整性**（密碼檔在不在、`rclone.conf` 裡真的有描述檔指名的那個 remote）。手動複製的風險不是「檔案在兩個目錄」，是「以為備份了但少一個，要到還原那天才發現」。

**export 產物的安全要求**：裡面同時有 repo 密碼與 Drive 的 OAuth refresh token，等於整個 Drive 的鑰匙。必須加密（`export` 強制要求密碼，不提供明文選項），而且**不能存進同一個 Drive**。

---

## 5. 識別字推導

`name = "d-drive"` 推導出：

| 用途 | 值 | 可覆寫 |
|---|---|---|
| rustic profile 名／設定檔名 | `%APPDATA%\rustic\config\d-drive.toml` | 否 |
| 快照 `label` | `d-drive` | 否 |
| repo 路徑尾段 | `rustic/d-drive` | 是（`repo-path`） |
| job 目錄 | `C:\rustic\jobs\d-drive\` | 否 |
| 排程工作名 | `rustic-d-drive-backup` / `rustic-d-drive-maintain` | 否 |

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

## 6. 描述檔 schema

```toml
# ── 身分 ──────────────────────────────────────
name        = "d-drive"
description = "D 碟全碟備份"

# ── 來源 ──────────────────────────────────────
# 反斜線結尾必須用單引號（TOML literal string，不做轉義）。
# 雙引號要寫成 "D:\\"。
sources = ['D:\']

# ── 目的地 ────────────────────────────────────
backend   = "rclone-drive"      # 決定套用哪份後端參數
remote    = "gdrive"            # rclone remote 名稱
repo-path = "rustic/d-drive"

# ── 排除（順序即優先序）────────────────────────
excludes      = ["common", "dev-artifacts"]
custom-iglobs = "custom.iglobs" # 相對於 job 目錄，選用

# ── init 參數（由模板決定，init 後不可改）──────
estimated-size = "10TB"
chunk-size     = "2MiB"
compression    = 1
pack-size      = "128MiB"

# ── 排程 ──────────────────────────────────────
backup-at = "02:00"

# ── 頻寬（per-job 自行管理）────────────────────
bw-limit = "8M"

# ── 保留策略 ──────────────────────────────────
keep-tags = ["keep", "archive"]

# ⚠ 以下都是 TOML table。table 標頭之後的裸 key 都屬於那個 table，
#   所以新增頂層設定要加在這一行之上。
[keep]
last    = 3
daily   = 14
weekly  = 8
monthly = 12
yearly  = 5

[maintain-at]
day  = "Sunday"
time = "04:00"

[extra-env]                     # 逃生口：任意 RCLONE_* 覆寫
```

`bw-limit` 放 per-job 而非帳號級共享：目的地不一定是 Google Drive，且通常只有首次種子備份容易撞 750 GB/日，後續增量超標機率低。由使用者自行管理。

描述檔的 Rust 結構標 `#[serde(deny_unknown_fields, rename_all = "kebab-case")]`。這是選 TOML 而非其他資料格式的實質收益之一：`chunck-size` 打錯一個字母會直接報錯並指出行號，而不是靜默沿用預設值。

wizard 產生的 `job.toml` 會把推導理由寫成註解，例如：

```toml
# chunk 2MiB：媒體為主 + 預估 10 TB → 約 500 萬個 chunk
# （預設 1MiB 會是 1000 萬個，索引記憶體與 prune 時間約兩倍）
chunk-size = "2MiB"
```

---

## 7. 模板

模板決定三包東西：後端專屬環境變數、init 參數、預設繼承的排除清單。其餘（名稱、來源、排程）一律逐項問。

| 模板 | 後端 env | init 參數 | 預設排除 | 適用 |
|---|---|---|---|---|
| `gdrive-media` | 完整 Drive 那組（750 GB 限速、pacer、`USE_TRASH=false`、`ACKNOWLEDGE_ABUSE`） | 大 pack（128 MiB + growfactor 32）、chunk 2 MiB、zstd 1 | common | 媒體／已壓縮檔為主 |
| `gdrive-general` | 同上 | 大 pack、chunk 1 MiB、zstd 6 | common + dev-artifacts | 文件／原始碼／資料庫傾印 |
| `local` | 無 | rustic 預設 pack、chunk 1 MiB、zstd 6 | common | 外接硬碟、NAS |
| `default` | 無 | 全部 rustic 原生預設 | common | 其他 rclone remote，細節自己調 |

模板是 TOML 資料檔而非程式裡的 `match`，新增模板不必動產生器的邏輯。預設以 `include_str!` 編進 exe；`C:\rustic\templates\<name>.toml` 存在時優先採用該檔，讓不改程式也能加自訂模板。`template list` 與 `template export` 兩個子命令負責列出與匯出內建模板當起點。

`local` 模板的產生器必須把 `repository` 寫成反斜線或加 `local:` 前綴（見 §3.5）。

排除清單庫（`common.iglobs`、`dev-artifacts.iglobs`、`games.iglobs`、`vm-images.iglobs`）同樣編進 exe，同樣可由 `C:\rustic\templates\excludes\` 覆寫。`games` 與 `vm-images` 預設不繼承。

---

## 8. CLI 動詞

```
rustic-helper <verb> [--job <name>] [...]
```

| verb | 作用 |
|---|---|
| `new` | 互動 wizard：選模板 → 逐項問 → 產生 `job.toml`（不動遠端） |
| `apply` | 由 `job.toml` 產生 `rustic.toml` 與 `merged.iglobs`，顯示 diff 並確認 |
| `init` | 建立 repository（chunk／pack／compression 只能在這一步決定） |
| `seed` | 首次全量上傳，帶重試迴圈 |
| `backup` | 增量備份（排程用） |
| `maintain` | forget + prune + check |
| `verify` | 還原演練：還原一小塊並逐檔比對 SHA256 |
| `schedule` / `unschedule` | 註冊／移除排程 |
| `list` | 列出所有 job 及其最近狀態 |
| `doctor` | 檢查所有 job：產生物是否與描述檔一致、密碼檔存在、rclone remote 存在、toml 路徑可解析 |
| `export` / `import` | 加密打包／還原備份設定 |
| `remove` | 移除 job（含 `%APPDATA%` 那份設定與排程） |
| `template list` / `template export` | 列出／匯出內建模板 |
| `rustic` | 轉發任意 rustic 指令，例：`rustic-helper rustic --job d-drive -- snapshots` |

`new` 採互動 wizard 而非產生樣板檔的理由：有幾個決定**只能在 init 時做且事後不可改**（chunk size、compression、pack size —— 改了只影響新資料，舊 pack 要全量 repack 等於重傳整個 repo）。wizard 有機會在那個當下問「這批資料主要是媒體還是原始碼」並解釋後果；樣板檔只會被略過。但 wizard 產生的 `job.toml` 一定留在磁碟上可讀可改，不是黑盒。

---

## 9. 產生流程與手改處理

`rustic.toml` 與 `merged.iglobs` 是產生物，但**允許手改**。沒有「不能改」的技術理由 —— 改了 rustic 照樣讀、照樣生效。唯一的問題是下次重新產生時會被靜默覆蓋，而「下次重新產生」的時機不明顯（改排程時間、加一份排除清單、跑 `doctor --fix` 都可能觸發）。

所以 `apply` 的流程是：

1. 讀 `job.toml`，反序列化（`deny_unknown_fields`）
2. 套模板產生 toml 文字
3. **把產生的文字餵給 `RusticConfig` 反序列化**（§3.6）—— 不通過就是產生器或模板的 bug，此時中止且不寫檔
4. 跟磁碟上現有內容比對，顯示 diff 並要求確認
5. 寫檔

```
rustic-helper apply --job d-drive

  %APPDATA%\rustic\config\d-drive.toml 將被改寫：

  - RCLONE_BWLIMIT = "4M"          ← 磁碟上的值，無法由 job.toml 推導（手改？）
  + RCLONE_BWLIMIT = "8M"
  - keep-daily = 30                ← 磁碟上的值，無法由 job.toml 推導（手改？）
  + keep-daily = 14

  繼續？(y) 覆寫  (n) 中止  (d) 完整 diff
```

比存雜湊簡單（不必維護狀態，產生新內容跟磁碟上的比即可），而且資訊更有用 —— 直接指出手改了什麼、該把哪幾行搬回 `job.toml`。`doctor` 就是對所有 job 跑到第 4 步但不寫入。

產生物開頭一律帶註解標頭：

```toml
# 此檔由 rustic-helper 產生，來源：C:\rustic\jobs\d-drive\job.toml
# 直接修改本檔可以生效，但下次 apply 會顯示差異並詢問是否覆寫。
# 要讓改動長久生效，請改 job.toml。
```

---

## 10. 安全模型

不支援 VSS 之後，排程不需要管理員權限（決策 11、18），**舊設計的整套 SYSTEM／ACL 模型隨之消失**：

- 排程以登入使用者身分執行，因此「能修改工具就等於取得 SYSTEM」這條推論不成立，`C:\rustic\bin\` 不必鎖 ACL
- `%APPDATA%` 由排程行程自己解析得到，不必複製任何檔案到 systemprofile
- 不必把密碼存進工作排程（logon type 選擇見 §3.7）

還需要做的只有一項：**`C:\rustic\jobs` 的 ACL**。裡面有 repo 密碼，不該讓機器上的其他使用者讀到。鎖在 `jobs` 這一層並靠 `(OI)(CI)` 繼承到所有 job 的 `secrets\`，不必逐個 job 鎖。用 well-known SID（`*S-1-5-32-544` / `*S-1-5-32-545`）指定，非英文版 Windows 也適用。

排程指令形如：

```
C:\rustic\bin\rustic-helper.exe backup --job d-drive
```

內部呼叫 `rustic -P C:\Users\<user>\AppData\Roaming\rustic\config\d-drive.toml ...`。代價是綁定到特定使用者的 profile 路徑；換使用者要重跑 `apply` 重新產生 —— 一個指令。

---

## 11. 不支援 VSS 的後果

唯一的行為改變：**被獨占鎖定的檔案會讀取失敗**。rustic 記一筆 warning 後繼續，那個檔案不會進快照。

實務上會中的是：開著的資料庫檔、Outlook `.ost`、正在寫入的日誌、某些同步用戶端的狀態檔。對一顆以媒體與文件為主的資料碟，這通常是零星幾個檔案。

**這是使用場景的判斷，不是技術限制。** 如果日後 D: 上出現「必須一致快照」的資料（例如常駐的資料庫），就得回頭加 VSS，而那會把決策 11、18 與 §10 整節推翻（需要管理員權限 → 需要 SYSTEM 或提權 → 需要鎖工具的 ACL）。屆時請把這段連帶關係一起重新評估，不要只加一個 `use-vss` 欄位。

`seed` 與 `backup` 完成後應報告被跳過的檔案數；數字異常增長是「有東西常駐鎖檔」的訊號。

---

## 12. 併發

**不上鎖。**

原先考慮全機一把 mutex，理由是三個 job 同時跑會互搶記憶體、日誌交錯、cache I/O 疊加。但在新佈局下這些理由大多不成立：

- 日誌：`log-file` 與 `state\` 都在 `jobs\<job>\` 底下，本來就分開了
- 記憶體：`RCLONE_DRIVE_CHUNK_SIZE × TRANSFERS ≈ 256 MB` 每 job，實務上不是問題
- 上行頻寬：確實會互相擠壓，但已歸到「使用者自行管理」

真正會發生的狀況是：連建三個 job、每次都接受預設的 `02:00`，三個排程同時啟動。對策是 **wizard 建立新 job 時讀一遍既有 job 的 `backup-at`，撞時間就自動往後推一小時並告知**：

```
  偵測到 d-drive 已排在 02:00，本 job 改排 03:00（可自行修改）
```

---

## 13. 實作時必須寫進去的防護

| # | 風險 | 對策 |
|---|---|---|
| 1 | `-P` 指到不存在的檔案時 rustic 靜默使用預設值（§3.1） | 每個 verb 呼叫 rustic 前先驗證解析出的 toml 存在，不存在就中止 |
| 2 | Windows 本機 repo 路徑用正斜線會被判成 scheme（§3.5） | `local` 模板的產生器對 `repository` 欄位特別處理：反斜線或加 `local:` |
| 3 | rustic 設定檔 `deny_unknown_fields`，舊版不認得新選項會直接報錯 | 沿用版本檢查（`rustic --version` 低於 0.11.4 就警告），並在模板裡記錄對應的 rustic 版本 |
| 4 | 產生器或模板寫錯欄位名，要到執行才發現 | `apply` 第 3 步用 `RusticConfig` 反序列化驗證（§9）；測試對「每份模板 × 每個後端」都跑這個驗證（§14） |
| 5 | 密碼檔被覆蓋 = 既有 repo 永久打不開 | `init` 偵測到既有密碼檔一律保留不動，提示改用 `rustic key add` |
| 6 | `.toml` 不可含 BOM、`.iglobs` 行尾不可變動 | Rust 寫檔預設無 BOM；產生器明確寫 `\n` 而非依賴平台預設，並在 `.gitattributes` 對清單庫標 `-text` |
| 7 | iglobs 每一行都必須以 `!` 開頭，否則變成白名單、其餘檔案全被排除 | 產生器合併清單後驗證每一行，違反就中止 |
| 8 | 描述檔的 `sources` 用雙引號寫 `"D:\"` 會是 TOML 語法錯誤，寫 `"D:\temp"` 則 `\t` 被轉義成 tab | wizard 產生時一律用 literal string（單引號）；讀取後驗證每個 source 路徑存在 |
| 9 | 手改 `job.toml` 時把新的頂層 key 加在 `[keep]` 之後，該 key 會被解成 `keep` 的欄位並報錯（§6） | 錯誤訊息要指出「這個 key 目前屬於 `[keep]` table」，而不是只說 unknown field |
| 10 | 子行程的 stderr 含進度輸出，不等於失敗 | 以 exit code 判定成敗；stderr 原文寫進 `state\` 供事後追查 |

---

## 14. 專案結構與依賴

```
src/
  main.rs             ← clap 的動詞分派
  job.rs              ← job.toml 的結構、驗證、識別字推導
  template.rs         ← 模板讀取（內建 + 外部覆寫）
  generate.rs         ← 產生 rustic.toml 與 merged.iglobs、驗證、diff
  rustic.rs           ← 呼叫 rustic.exe 的封裝
  schedule.rs         ← 工作排程
  acl.rs              ← jobs 目錄的 ACL
  verbs/              ← 各動詞
templates/
  *.toml              ← 以 include_str! 編進 exe
  rustic.toml.tmpl
  excludes/*.iglobs
tests/
  templates.rs        ← 每份模板 × 每個後端 → RusticConfig 反序列化
```

依賴，以及為什麼是它：

| crate | 用途 |
|---|---|
| `clap`（derive） | 動詞與參數 |
| `serde` + `toml` | 描述檔與模板 |
| `minijinja` | 產生 rustic.toml 的文字模板。選文字模板而非序列化 `RusticConfig` 的理由見決策 9 |
| `similar` | `apply` / `doctor` 的 diff |
| `inquire` | wizard |
| `windows`（feature `Win32_System_TaskScheduler`） | `ITaskService` |
| `anyhow` | 錯誤 |
| `rustic-rs`（**dev-dependency**） | 只為 `config::RusticConfig` 型別，用於測試驗證 |

`rustic-rs` 放 dev-dependency 而非正式依賴的理由：「模板欄位寫錯」是開發期的錯誤類別，抓在測試裡就夠，不需要讓出貨的 exe 背上整套 CLI 的依賴樹（clap、abscissa_core…）；而它不是公開 API，跨版本可能改（§3.6），放在測試裡壞掉是 CI 紅燈，放在正式依賴裡壞掉是使用者的事。

`apply` 第 3 步的執行期驗證因此不靠 `RusticConfig`，改為：產生後立刻以 `rustic -P <產生的檔> repoinfo --dry-run` 之類的唯讀指令探測，讓 rustic 自己報 unknown field。這對「使用者手改 toml 改錯」也一樣有效，而那是型別驗證管不到的情況。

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

**`paths` 這一項要特別確認。** 舊的 VSS 流程是掛載卷影再用 `--as-path 'D:\'` 把路徑改寫回去，所以快照裡的 `paths` 是 `D:\`。新流程直接以 `D:\` 為來源，`paths` 自然也是 `D:\` —— 兩者應該一致，但這是整個遷移最值得先驗的一個值。若階段 0 查出來的不是 `D:\`，改描述檔的 `sources` 去對齊它，不要反過來。

### 階段 2 — 建立新 job（尚未影響任何東西）

```
rustic-helper new --job d-drive --template gdrive-media
```

目的地填**既有值**：`remote = "gdrive"`、`repo-path = "rustic/d-drive"`。問到 init 參數時選「沿用既有 repo」—— repo 已 init 過，那些值不能也不會重設。

### 階段 3 — 搬移狀態（搬移，不是重建）

```powershell
# cache 重建的話第一次跑要從 Drive 重抓整份索引（10 TB 規模可能數小時）
Move-Item C:\rustic\cache C:\rustic\jobs\d-drive\cache

Move-Item C:\rustic\secrets\repo-password.txt C:\rustic\jobs\d-drive\secrets\
Move-Item C:\rustic\secrets\repo-config.json  C:\rustic\jobs\d-drive\secrets\
```

### 階段 4 — 產生設定並逐項比對新舊 toml

```powershell
rustic-helper apply --job d-drive

Compare-Object (Get-Content "$env:APPDATA\rustic\config\gdrive.toml") `
               (Get-Content "$env:APPDATA\rustic\config\d-drive.toml")
```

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

```
rustic-helper backup --job d-drive
```

盯 `Files: x new, y changed, z unmodified` 的 `unmodified` 是否為絕大多數，耗時應該是分鐘到小時級。如果開始重讀整碟（進度條從 0 爬 10 TB、預估十幾小時），立刻 Ctrl+C，回階段 4 比對那四個欄位與階段 1 的三個值。

**此時舊的 `gdrive.toml` 還在，`rustic -P gdrive` 隨時可用 —— 階段 6 成功之前都可以完整回滾。**

### 階段 7 — 拆舊的（不歸點）

```powershell
# 先移除舊排程，否則新舊兩組會同時對同一個 repo 跑備份
powershell -File <舊工作區>\scripts\06-register-task.ps1 -Remove

Remove-Item "$env:APPDATA\rustic\config\gdrive.toml"
Remove-Item C:\rustic\scripts  -Recurse       # 舊的腳本副本
Remove-Item C:\rustic\excludes -Recurse       # 舊的 d-drive.iglobs
Remove-Item C:\rustic\logs, C:\rustic\state -Recurse   # 確認 jobs\d-drive\ 下已有新的再刪
```

```
rustic-helper schedule --job d-drive
rustic-helper export   --job d-drive --to <離線位置>
```

舊排程名 `rustic-d-backup` 與新的 `rustic-d-drive-backup` 不同名，**不移除舊的就會有兩組排程同時跑**。

---

## 16. 舊工作區的處置

整個 PowerShell 工作區不再維護，但**不要在階段 6 通過之前刪掉**（那是回滾路徑）。其中這幾項即使日後要撈也沒有價值：

| 檔案 | 理由 |
|---|---|
| `config/gdrive-perfolder.toml.example` | perfolder 模式不在使用場景 |
| `scripts/gen-perfolder-config.ps1` | 同上；且它是「另一個會寫出 rustic toml 的地方」，與新產生器職責重疊 |
| `00-install.ps1` 的 `-Layout` 參數 | 同上 |
| `scripts/vss-helper.ps1` | 決策 11 |

取代 perfolder 的做法：描述檔的 `sources` 就是一個陣列 —— 想備份三個資料夾就寫三個路徑進同一個快照，或建三個 job。這比 `-Layout` 更直白，也涵蓋「只備份單一資料夾」的場景。

有價值、要搬進 Rust 版的是**知識而非程式碼**：

- `config/gdrive.toml` 裡那 8 個 `RCLONE_DRIVE_*` 的選值與理由 → `templates/gdrive-media.toml` 的註解
- `excludes/d-drive.iglobs` → 拆成 `common` / `dev-artifacts` / `games` / `vm-images`
- `02-seed-backup.ps1` 的重試迴圈條件（哪些錯誤該重試、間隔多久）→ `verbs/seed.rs`
- 各腳本裡「為什麼是這個參數」的註解 → 對應位置

---

## 17. 被否決的替代方案

| 方案 | 否決理由 |
|---|---|
| 全部 job 共用一個 repository，用 label 區分 | chunk／pack／compression 只能 init 時決定且全 repo 共用，不同性質的資料無法各自調校；prune 一次要掃全部；任一碟的 forget 誤設會動到別碟；repo 損壞是全損。跨碟去重收益接近零 |
| **繼續用 PowerShell 交付** | 原方案。它的優勢建立在「VSS、工作排程、icacls 在 PowerShell 裡是原生的」—— 不支援 VSS 且不需要 ACL 鎖工具之後，只剩工作排程一項，換不回 serde、`deny_unknown_fields` 的描述檔驗證、以及重用 `RusticConfig` 驗證產生物（§3.6）這三項收益 |
| **直接用 `rustic_core`，不呼叫 `rustic.exe`** | 最有吸引力：沒有 toml 要產生、沒有 profile、`-P` 靜默 fallback（§3.1）與正斜線 scheme（§3.5）兩個陷阱一併消失。但要自己重做 `snapshots` / `repoinfo` / `ls` 等查詢指令，否則 §15 階段 5 沒有工具可用；且失去 `rustic -P d-drive snapshots` 這條手動逃生口。`rustic_core` 自述 API early stage 會變（目前 0.13.0，MSRV 1.91）。留給第二版 |
| 描述檔用 `.psd1` | 原方案。`Import-PowerShellDataFile` 零依賴且能寫註解，但打錯的 key 被靜默忽略，而且它綁定 PowerShell 交付 |
| 描述檔用 `.json` | 不能寫註解，而這個工具的價值有一半在註解裡 |
| 產生 rustic.toml 用序列化 `RusticConfig` 而非文字模板 | serde 無法輸出註解，產生物的「為什麼是這個參數」會全部消失。改用 `toml_edit` 保留註解則等於自己寫一套模板引擎 |
| `rustic-rs` 當正式依賴，在執行期驗證產生物 | 「模板欄位寫錯」是開發期錯誤，測試就抓得到；正式依賴要背整套 CLI 依賴樹，而 `rustic-rs` 的 lib 不是公開 API（§3.6）。執行期改用唯讀 rustic 指令探測，對手改的情況也有效（§14） |
| 純 CLI 參數（每個動詞收一長串 `--name --source --remote …`） | 約 12 個參數，每次重跑都要記得傳一模一樣的值，漏一個就靜默產生不一致的設定。值不落地、無法版控、無法 diff |
| 模板編在程式裡（`match` 分支） | 新增模板的成本要低。編進 exe 但允許外部目錄覆寫，兩邊都拿到 |
| 排程以 SYSTEM 執行 | 原方案的必要之惡（VSS 需要管理員權限）。不用 VSS 就不需要，而它的代價是「能改工具就等於取得 SYSTEM」，得連帶鎖整個 `bin\` 的 ACL |
| 排程存明文密碼（`TASK_LOGON_PASSWORD`） | 見 §3.7，有免密碼選項就不該存密碼 |
| 全部收攏到 `C:\rustic`（含 rclone.conf） | `rustic -P d-drive` 短指令失效；rclone.conf 要在 `C:\rustic` 放第二份，而它是**手改**的檔案，真的會漂移 |
| `%APPDATA%` 那份 + 複製一份到 `%PROGRAMDATA%` | 絕對路徑已經解決讀取問題，不需要第二份；且 `%PROGRAMDATA%` 預設 ACL 允許一般使用者建檔，那份 toml 的 `password-file` / `repository` 可被竄改指向他處 |
| `%APPDATA%` 那份改成指向 job 目錄的 hardlink | 兼得自足與短指令，但引入 hardlink 概念且跨 volume 要退化成複製，複雜度不值得 |
| 產生物存雜湊以偵測手改 | diff 更簡單（不必維護狀態）且資訊更有用；而且「跟 rclone 一樣」的體驗就是允許手改 |
| 帳號級共享設定（`accounts/<account>.toml` 放 bwlimit） | 目的地不一定是 Drive；通常只有首次種子容易撞配額，增量超標機率低 |
| 全機一把併發 mutex | 新佈局下日誌已分開、記憶體非瓶頸；真正會發生的是排程撞時間，wizard 自動錯開即可 |
| perfolder 下一資料夾一 label | `filter-labels` 是一長串，新增頂層資料夾忘了更新就會讓那個資料夾的快照永不被 forget。（連同整個 perfolder 模式一併刪除） |

---

## 18. 下一步

1. 這份文件定稿
2. **先做 §3.7 的排程 spike**：以 `TASK_LOGON_S4U` 建一個排程跑 `rclone lsd gdrive:`，確認不需要網路憑證。這一項的結果會影響 wizard 要問什麼，早點知道
3. 實作 `job.rs`（讀取、驗證、推導）與 `generate.rs`（產生 + 驗證 + diff）—— 這兩個是核心，其餘動詞都建在上面
4. 寫 4 份模板，連同 `tests/templates.rs` 的 `RusticConfig` 驗證
5. 拆分舊的 `excludes/d-drive.iglobs`
6. 把舊腳本裡的知識搬進對應位置（§16 末）
7. D: 種子備份完成後，照 §15 遷移
