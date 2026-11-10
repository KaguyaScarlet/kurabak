# rustic-helper

Windows 上的 [rustic](https://rustic.cli.rs/) 備份工作管理工具。rustic 負責備份本身，這個工具補上它沒有的部分：

- 建立 job 的互動 wizard，附帶調校過的模板（Google Drive、本機磁碟、其他 rclone remote）
- 首次全量上傳的重試迴圈（撞到 Drive 750 GB/日配額會自動等到隔天再繼續）
- 註冊 Windows 工作排程（增量備份 + 定期維護）
- 還原演練：取回幾個檔案逐檔比對 SHA256
- 把 repo 密碼與設定加密匯出，離線保存
- `doctor`：抓出「rustic 不會報錯、但備份悄悄失效」的設定錯誤
- 圖形介面（`rustic-helper-gui.exe`）：看備份狀態、不用打指令就能還原檔案

設計決策與理由記在 [DESIGN.md](DESIGN.md)。

---

## 開始使用

### 1. 準備

| 需要 | 說明 |
|---|---|
| `rustic-helper.exe` | 到 [Releases](../../releases) 下載，放到固定位置（例如 `C:\Tools\`）。也可以[自己編譯](#建置) |
| [rustic](https://github.com/rustic-rs/rustic/releases) 0.11.4 以上 | 放進 `PATH`，或用環境變數 `RUSTIC_HELPER_RUSTIC_EXE` 指定位置 |
| [rclone](https://rclone.org/downloads/) | 備份到 Google Drive 或其他雲端時需要，放進 `PATH`。備份到本機磁碟／NAS 不需要 |

備份到雲端的話，先用 rclone 建好 remote（Google Drive 會開瀏覽器做 OAuth 授權）：

```
rclone config          # 建立 remote，例如取名 gdrive
rclone lsd gdrive:     # 列得出目錄就代表授權成功
```

> 排程註冊的是**執行 `schedule` 當下**那個 exe 的路徑，之後搬動 exe 要重跑 `schedule`。

### 2. 建立 job

```
rustic-helper new --job d-drive
```

wizard 會依序問：

1. **模板**

   | 模板 | 適用 |
   |---|---|
   | `gdrive-media` | Google Drive，照片／影片／壓縮檔這類已壓縮的資料 |
   | `gdrive-general` | Google Drive，文件／原始碼／資料庫傾印這類可壓縮的資料 |
   | `local` | 本機磁碟、外接硬碟、NAS 共用資料夾 |
   | `default` | 其他 rclone remote，參數全用 rustic 預設 |

2. **來源**：要備份的路徑，例如 `D:\`
3. **目的地**：rclone remote 名稱與 repo 路徑（`local` 則是 `E:\rustic\d-drive` 這種絕對路徑）
4. **排程**：增量備份與維護的頻率和時間

這一步只會產生兩個檔案，不會動到遠端：

| 檔案 | 內容 |
|---|---|
| `%APPDATA%\rustic\config\d-drive.toml` | **rustic profile**：來源、排除清單、保留策略、後端參數。rustic 原生的設定檔，`rustic -P d-drive snapshots` 直接可用 |
| `%LOCALAPPDATA%\rustic-helper\data\jobs\d-drive\helper.toml` | 排程時間與 init 參數，也就是 rustic 不管的部分。同一個目錄下還有 repo 密碼、cache 與 log |

**兩個檔案都帶註解，下一步之前請先看過一遍。** 特別是 `helper.toml` 的 `[init]`（chunk、pack 大小、壓縮等級），這些參數只能在 init 時決定，之後改不了。

### 3. 檢查

```
rustic-helper doctor --job d-drive
```

會檢查 label、密碼檔、repository 路徑、排除清單、來源路徑、rclone remote，並讓 rustic 驗證一次 profile。每次手改設定後都建議跑一次。

### 4. 建立 repository

```
rustic-helper init --job d-drive
```

產生隨機的 repo 密碼（存在 job 目錄的 `secrets\`），並在目的地建立 repository。

### 5. 首次全量上傳

```
rustic-helper seed --job d-drive
```

資料量大時會跑很久（Google Drive 每天約 750 GB 上傳上限）。遇到暫時性錯誤會自動重試；撞到每日配額時會等 6 小時再試。中斷後重跑，已上傳的資料不會重傳。

### 6. 註冊排程

```
rustic-helper schedule --job d-drive
```

註冊兩個 Windows 工作排程：增量備份（`backup`）與維護（`maintain`：forget + prune + check）。預設以登入使用者身分執行，**使用者未登入時不會備份**（見[尚未實測的部分](#尚未實測的部分)）。

### 7. 離線保存密碼

```
rustic-helper export --job d-drive --to <離線位置，例如 USB 隨身碟>
```

**這一步不能省。** repo 密碼遺失，資料就永遠無法還原。`export` 會把密碼、profile、`helper.toml`、排除清單與 rclone.conf 打包，用你設定的密碼加密成一個 `.tar.age` 檔案。換機器時用 `rustic-helper import --from <檔案>` 還原。

### 8. 確認還原得回來

```
rustic-helper verify --job d-drive
```

從來源路徑挑幾個 8 MB 以下的檔案，從最新快照取回，與磁碟上的原檔逐一比對 SHA256。備份後才改過的檔案會比對不符，屬正常現象。

---

## 日常使用

| 指令 | 用途 |
|---|---|
| `list` | 列出所有 job、最近一次執行狀態，以及兩個設定檔的路徑 |
| `backup --job X [--dry-run]` | 增量備份（排程呼叫的就是這個） |
| `maintain --job X` | forget + prune + check |
| `verify --job X [--files 5]` | 還原演練 |
| `doctor [--job X]` | 檢查設定，省略 `--job` 則檢查全部 |
| `unschedule --job X` | 移除排程 |
| `remove --job X` | 移除 job 的設定檔與排程，不動遠端資料 |
| `rustic -P X ...` | 其餘操作（`snapshots`、`restore`、`ls`…）直接用 rustic |

只有一個 job 時可以省略 `--job`。`rustic-helper --help` 有完整的指令說明。

要做第二個相似的 job，可以再跑一次 `new`，也可以複製一份既有的 profile 來改。

### 還原

還原直接用 rustic。`-P <job>` 會帶上 repo 位置、密碼與 rclone 設定。

**1. 找出要還原的快照與路徑**

```
rustic -P d-drive snapshots                      # 所有快照與 ID
rustic -P d-drive ls latest                      # 最新快照裡的檔案
rustic -P d-drive ls <快照ID>:D:\Photos          # 只看某個目錄
rustic -P d-drive find --glob "*報告*.docx"      # 只記得檔名時
```

快照裡的路徑是磁碟上的實際大小寫（例如 `D:\Abyss`，不是 profile 裡寫的 `D:\abyss`），
而且比對時區分大小寫。

**2. 還原到另一個位置**

```
rustic -P d-drive restore --dry-run latest:D:\Photos\2024 E:\restore\2024   # 先看會寫哪些檔案
rustic -P d-drive restore latest:D:\Photos\2024 E:\restore\2024
rustic -P d-drive restore <快照ID>:D:\docs\a.xlsx E:\restore\               # 單一檔案
```

建議先還原到別的位置，確認內容後再自己搬回去。直接還原到原路徑會覆蓋現在的檔案。

`latest` 是 repo 裡最新的快照。每個 job 預設有自己的 repo 路徑，所以不會撈到別的 job；
若讓多個 job 共用同一個 repo，改用 `snapshots` 查到的快照 ID。

**3. 換新機器或重灌後**

```
rustic-helper import --from <export 產生的 .tar.age>   # 放回密碼、profile、rclone.conf
rustic -P d-drive snapshots                             # 確認連得上
rustic -P d-drive restore latest:D:\ D:\
```

沒有 `export` 的離線檔，新機器上就沒有 repo 密碼，資料無法還原。其他選項見 `rustic restore --help`。

### 查看 log

| 位置 | 內容 |
|---|---|
| 終端機 | rustic 的 info 以上訊息，包括 rclone 的輸出（前綴 `rclone output:`） |
| `jobs\<job>\logs\<種類>-<YYYYMMDD-HHMMSS>.log` | 每個任務（備份、維護、verify）的 log，執行時即時寫入，只保留最新 50 個 |
| `jobs\<job>\state\history.jsonl` | 任務歷程，每個任務一行，保留一年；GUI 的格子與任務頁讀這個檔 |
| `jobs\<job>\state\<動詞>-<時間>.log` | 不屬於任務的 rustic 執行（GUI 的查詢、doctor）失敗時的完整輸出；任務的完整輸出在上面的任務 log |

調整等級改 rustic profile：

```toml
[global]
log-level = "info"            # 終端機與任務 log

[global.env]
RCLONE_LOG_LEVEL = 'INFO'     # rclone 的等級；查問題時改 'DEBUG'，log 量很大
```

rclone 的輸出會轉發到 rustic 的 log 裡，所以 rustic 的等級要是 `info` 以上才看得到。
**不要設定 `RCLONE_LOG_FILE`**：rustic 靠 rclone 的 stderr 取得連線網址，設了會讓 rustic 卡住（`doctor` 會擋）。

---

## GUI

不想打指令的時候，可以用圖形介面看狀態與還原檔案。到 GitHub Releases 下載 `rustic-helper-gui.exe`
（與 `rustic-helper.exe` 並列），放在任意位置雙擊即可。它讀的是 `rustic-helper new` 建立的 job，
所以要先用命令列建好 job，GUI 本身不建立 job。

### 總覽

啟動後顯示總覽表，每個 job 一列：job 名稱、最近 30 天的備份格子（最右側是今天）、上次成功備份、維護狀態，
以及「還原」「立即備份」按鈕。每 30 秒與視窗重新取得焦點時自動更新，也可按「重新整理」。
點 job 名稱進入該 job 的 job 頁；點格子進入任務頁，並選取當天的任務（當天有失敗時選最晚的失敗）；
游標移到格子上會列出當天每個任務的結果與失敗原因。
上方的「任務」按鈕進入任務頁，有任務執行中時顯示 `任務 ⟳N`。

| 格子顏色 | 意思 |
|---|---|
| 綠（成功） | 當天有備份成功 |
| 紅（失敗） | 當天的備份都失敗（當天中間失敗、之後成功者算成功；使用者中止的不算失敗） |
| 黃（未執行） | 依排程當天應執行，超過排程時間 2 小時仍沒有備份紀錄 |
| 灰色虛線框（無排程） | 依排程當天不需執行；歷程起點之前的日子（例如剛升級時）也畫成這樣，游標移上去會寫「無紀錄」 |

最上方的摘要顯示「所有 job 運作正常」或「N 個 job 異常」。符合下列任一項的 job 算異常：

- 最近一次備份失敗；
- 上次成功備份之後出現失敗，或有「未執行」的格子；
- 備份排程或維護排程未註冊，或已註冊但 helper.toml 讀不到而無法判定（非 Windows 不支援排程，不算異常）；
- 最近一次維護失敗，或維護逾期；
- 設定檔、歷程等資料讀取失敗。

操作進行中（備份、維護、verify、還原）時，同一個 job 不能同時再執行另一項作業。
關閉視窗時若有作業正在執行會先詢問，確認後中止正在執行的 rustic，該任務記為「已中止」。

### job 頁

總覽點 job 名稱進入。內容：

- **概況**：上次成功備份、維護狀態、備份與維護排程及註冊狀態、備份來源、保留策略、頻寬上限、空間用量。
  設定在此頁只能檢視，修改功能留待後續版本。
- **操作**：立即備份、立即維護、verify（還原演練，取回 5 個檔案比對）、查詢空間用量，以及還原（進入還原畫面）。
  執行中的作業會顯示進度，並停用與其互斥的按鈕。
- **備份紀錄（近 30 天）**：同總覽的格子。
- **最近任務**：該 job 最近的任務，「檢視全部」進入任務頁。

### 任務頁

列出任務歷程，依日期分組（今天、昨天、更早），執行中的任務置頂。

- 篩選：可依 job 篩選，也可只顯示失敗的任務。
- 左側為任務列表；選取一個任務後，右側顯示開始時間、耗時、備份來源、新增資料量（verify 為結果），以及該任務的完整 log。
- log 檢視器：可拖曳選取多行；錯誤行標紅；可在 log 中搜尋；「僅顯示錯誤」只列出錯誤行；
  「複製」複製完整 log（不只是畫面上顯示的部分）；「開啟檔案」用系統預設程式開啟 log 檔。
- 失敗的任務有「重試」，對同一個 job 再執行同種任務（備份、維護或 verify）。
- log 被清理或無法讀取時，log 區會寫出原因。

每個任務一個 log 檔，存放於 `jobs\<job>\logs\`，檔名為 `<種類>-<YYYYMMDD-HHMMSS>.log`，只保留最新 50 個；
任務歷程記錄在 `jobs\<job>\state\history.jsonl`，保留一年。排程執行的備份與 GUI 手動執行的任務寫入同樣的 log 與歷程，
因此排程跑的任務也會出現在任務頁。

### 還原

1. 左邊選快照。
2. 右邊目錄樹可用搜尋框找檔名或資料夾；搜尋結果超過 2000 筆時不自動展開，請縮小範圍或手動展開。
3. 選一個檔案或資料夾，按「還原至…」並選目的地資料夾。
   還原資料夾時，會在目的地底下建立同名子資料夾。
4. 目的地有檔案會被覆寫時，會先跳出確認。

GUI 一律還原到你選的資料夾，不會直接還原回原位置。

### GUI 的 log

GUI 自己的錯誤與操作記錄在 `<root>\gui.log`（root 預設 `%LOCALAPPDATA%\rustic-helper\data`）。
總覽的「開啟 log 資料夾」可以直接開啟。

---

## 手改 profile 時會被擋下的錯誤

以下幾種錯誤 rustic 都不會報錯。`doctor` 全部會檢查，其中幾項在執行對應的指令前也會檢查，不符就拒絕執行：

- `[backup].label` 或 `[forget].filter-labels` 不是 job 名稱：forget 會把保留策略套到別人的快照上，或永遠找不到自己的快照。`maintain` 會拒絕執行。
- 排除清單裡有一行不以 `!` 開頭：整份清單會翻轉成白名單，整顆碟只剩那一行匹配到的檔案會被備份。`backup`、`seed` 會拒絕執行。
- 來源路徑不存在：rustic 只記一行 warning，快照照樣建立，但少了整顆碟。`backup`、`seed` 會拒絕執行。
- 本機 repo 路徑用了正斜線，或是相對路徑。`init` 會拒絕執行。
- `password-file` 指到 job 目錄以外。`init`、`export` 會拒絕執行。
- `[global.env]` 設了 `RCLONE_LOG_FILE`：rustic 會無限期卡住。

欄位名打錯由 rustic 自己擋（它的設定是 `deny_unknown_fields`），`doctor` 會跑 `rustic show-config` 來抓。

---

## 建置

不想自己編譯的話，可以到 GitHub Releases 下載 `rustic-helper.exe`（推 `v*` tag 時由 CI 產生），
或到 Actions 頁面下載任一次 main 建置的 artifact。

```
cargo build --release --workspace
```

會同時產生 `rustic-helper.exe` 與 `rustic-helper-gui.exe`。

交付形式是單一執行檔：模板與排除清單庫都以 `include_str!` 編進 exe，把
`target/release/rustic-helper.exe` 複製到任意固定位置就是全部的安裝步驟。

## 測試

```
cargo test
```

`tests/templates.rs` 會把每份模板代換後的 profile 餵給 rustic 自己的
`RusticConfig` 反序列化一次。欄位名打錯、巢狀層級放錯、型別不符，都會在這一步失敗
（DESIGN.md §14）。`rustic-rs` 只是 dev-dependency，出貨的 exe 不帶它。

## 在非 Windows 平台開發

工具的目標平台是 Windows，但核心邏輯（profile 檢查、模板、排程 XML）
不依賴平台，在 macOS 與 Linux 上都測得了。下面三個環境變數讓測試不必寫進
真正的使用者目錄：

| 環境變數 | 覆寫 |
|---|---|
| `RUSTIC_HELPER_ROOT` | 工作根目錄（預設 `%LOCALAPPDATA%\rustic-helper\data`，macOS 為 `~/Library/Application Support/rustic-helper`）。指到使用者目錄之外時，密碼檔的存取權限要自己管 |
| `RUSTIC_HELPER_RUSTIC_CONFIG_DIR` | rustic 設定檔目錄（預設與 rustic 自己的第一順位搜尋目錄相同） |
| `RUSTIC_HELPER_RUSTIC_EXE` | rustic 執行檔位置（預設走 PATH） |

Windows 專屬的部分（工作排程的 COM 呼叫）要靠交叉編譯檢查：

```
rustup target add x86_64-pc-windows-msvc
cargo check --target x86_64-pc-windows-msvc --lib --bins
```

`--all-targets` 在非 Windows 主機上會失敗，因為 dev-dependency 傳遞依賴的 `ring`
需要 C 工具鏈才能為 Windows 目標建置。出貨的 exe 不含它，`--lib --bins` 通過就夠。

GUI 在 macOS 上開發時用 `cargo run -p rustic-helper-gui`（沒有 Windows 工作排程，job 頁的排程狀態會顯示「此平台不支援排程」）。

## 尚未實測的部分

DESIGN.md §3.7 列出的排程 logon type 需要在 Windows 上實測。`schedule` 預設用
`InteractiveToken`（不用存密碼，但使用者未登入時不會備份）；要試 S4U 就加 `--logon s4u`，
註冊後跑一輪完整備份，確認 rclone 不需要使用者的網路憑證。
