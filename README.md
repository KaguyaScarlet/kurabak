# rustic-helper

Windows 上的 [rustic](https://rustic.cli.rs/) 備份工作管理工具。rustic 負責備份本身，這個工具補上它沒有的部分：

- 建立 job 的互動 wizard，附帶調校過的模板（Google Drive、本機磁碟、其他 rclone remote）
- 首次全量上傳的重試迴圈（撞到 Drive 750 GB/日配額會自動等到隔天再繼續）
- 還原演練：取回幾個檔案逐檔比對 SHA256
- 把 repo 密碼與設定加密匯出，離線保存
- `doctor`：抓出「rustic 不會報錯、但備份悄悄失效」的設定錯誤
- 圖形介面（`rustic-helper-gui.exe`）：常駐工作列並依各 job 的排程自動執行增量備份與定期維護，也能看備份狀態、不用打指令就能還原檔案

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

### 2. 建立 job

開啟 `rustic-helper-gui.exe`，在總覽頁按「新增 job」，依精靈一步一步做完（選模板、基本資料、排程、確認並建立檔案、
repository、離線保存）。精靈到「確認並建立檔案」才會寫入檔案。已經有別台機器 export 出來的備份包時，
改按總覽頁的「匯入」（見[換新機器](#還原)）。

用命令列的做法（與精靈等價）：

```
rustic-helper new --job d-drive
```

精靈與 wizard 都會依序問：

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

   GUI 的排程步驟下方有預設收合的「進階」區，可以改 `[init]` 的 chunk-size、pack-size、
   pack-growfactor、compression 與 prune 的 max-unused。初值取自所選模板，init 欄位留空代表交給
   rustic 預設；回頭換模板時，沒改過的欄位會跟著換成新模板的值。init 參數只在建立新 repository
   時用到，之後不能改；沿用既有 repository 時不會用到。CLI 的 wizard 不問這些，直接用模板的值。

這一步只會產生兩個檔案，不會動到遠端：

| 檔案 | 內容 |
|---|---|
| `%APPDATA%\rustic\config\d-drive.toml` | **rustic profile**：來源、排除清單、保留策略、後端參數。rustic 原生的設定檔，`rustic -P d-drive snapshots` 直接可用 |
| `%LOCALAPPDATA%\rustic-helper\data\jobs\d-drive\helper.toml` | 排程時間、init 與 prune 參數，也就是 rustic 不管的部分。同一個目錄下還有 repo 密碼、cache 與 log |

**兩個檔案都帶註解，下一步之前請先看過一遍。** 特別是 `helper.toml` 的 `[init]`（chunk、pack 大小、壓縮等級），這些參數只能在 init 時決定，之後改不了。

### 3. 檢查

GUI：job 頁按「檢查設定」。要改設定時，按「用編輯器開啟 rustic profile」或「用編輯器開啟 helper.toml」，存檔後再按「檢查設定」。
CLI：

```
rustic-helper doctor --job d-drive
```

會檢查 label、密碼檔、repository 路徑、排除清單、來源路徑、rclone remote，並讓 rustic 驗證一次 profile。每次手改設定後都建議跑一次。

### 4. 建立 repository

GUI：精靈的 repository 步驟選「建立新的 repository」後按「建立 repository」。精靈中途離開的話，到 job 頁按「建立 repository」。
repo 已經存在（例如重灌後）則在精靈選「沿用既有的 repository」再按「選擇原本的密碼檔…」，或在 job 頁按「沿用既有 repository…」，
選原本的密碼檔。
CLI：

```
rustic-helper init --job d-drive
```

產生隨機的 repo 密碼（存在 job 目錄的 `secrets\`），並在目的地建立 repository。

### 5. 首次全量上傳

```
rustic-helper seed --job d-drive
```

資料量大時會跑很久（Google Drive 每天約 750 GB 上傳上限）。遇到暫時性錯誤會自動重試；撞到每日配額時會等 6 小時再試。中斷後重跑，已上傳的資料不會重傳。

### 6. 離線保存密碼

GUI：精靈在 repository 步驟之後接著做（按「離線保存…」，或「稍後再做」）；也可以隨時到 job 頁按「離線保存…」。
已經用別的方式保存過的話，在 job 頁按「我已經離線保存過」。
沒做過的 job，總覽頁和 job 頁會一直顯示提醒。CLI：

```
rustic-helper export --job d-drive --to <離線位置，例如 USB 隨身碟>
```

**這一步不能省。** repo 密碼遺失，資料就永遠無法還原。`export` 會把密碼、profile、`helper.toml`、排除清單與 rclone.conf 打包，用你設定的密碼加密成一個 `.tar.age` 檔案。換機器時用 `rustic-helper import --from <檔案>` 還原。

### 7. 確認還原得回來

```
rustic-helper verify --job d-drive
```

從來源路徑挑幾個 8 MB 以下的檔案，從最新快照取回，與磁碟上的原檔逐一比對 SHA256。備份後才改過的檔案會比對不符，屬正常現象。

### 8. 啟動排程

排程由 GUI 執行：開啟 `rustic-helper-gui.exe`，程式會依各 job 的 `helper.toml` 在排程時間自動備份與維護（見 [GUI](#gui)）。
CLI 不負責排程；`backup`、`maintain` 仍可手動執行，常駐的 GUI 會等它們結束後再執行同一 job 的排程作業。

---

## 日常使用

| 指令 | 用途 |
|---|---|
| `list` | 列出所有 job、最近一次執行狀態，以及兩個設定檔的路徑 |
| `backup --job X [--dry-run]` | 增量備份 |
| `maintain --job X` | forget + prune + check；prune 帶 `helper.toml` 的 `[prune].max-unused`（預設 20%） |
| `verify --job X [--files 5]` | 還原演練 |
| `doctor [--job X]` | 檢查設定，省略 `--job` 則檢查全部 |
| `remove --job X` | 移除 job 的設定檔，不動遠端資料（GUI：job 頁的「移除 job…」） |
| `rustic -P X ...` | 其餘操作（`snapshots`、`restore`、`ls`…）直接用 rustic |

只有一個 job 時可以省略 `--job`。`rustic-helper --help` 有完整的指令說明。

要做第二個相似的 job，可以再按一次「新增 job」（或跑 `new`），也可以複製一份既有的 profile 來改。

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

GUI：總覽頁按「匯入」，按「選擇檔案…」選 `.tar.age` 檔，輸入備份包密碼後按「匯入」。密碼錯誤時留在同一畫面重輸；
成功後列出還原的檔案並自動檢查設定，按「前往 job 頁」。同名 job 的檔案已存在時不會覆寫，匯入失敗。CLI：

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

GUI 是常駐工作列的程式：負責依排程自動備份與維護，也可以看狀態與還原檔案。到 GitHub Releases 下載
`rustic-helper-gui.exe`（與 `rustic-helper.exe` 並列），放在任意位置雙擊即可。job 在 GUI 建立與管理
（總覽頁「新增 job」、「匯入」，job 頁的檢查、改設定、離線保存、移除）；用 `rustic-helper new` 建立的 job 也讀得到。

### 常駐與排程

- **登入時啟動**：預設開啟，可在總覽上方的「設定」畫面關閉。開啟時會在登錄 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`
  寫入 `rustic-helper` 一值，指向目前這個 exe 並帶 `--background`；自動啟動只放工作列圖示、不顯示視窗。
  不需要管理員權限。每次啟動都會重寫這個值，所以搬動 exe 之後開啟一次即可更新路徑。
  使用者設定存放於 `<root>\settings.toml`。
- **深色模式**：在「設定」畫面切換，立即生效，預設關閉。
- **按 X 只是收到工作列**：視窗關閉後程式與排程繼續執行；第一次關閉時會跳出一次「仍在背景執行」的通知。
  工作列圖示左鍵或選單的「開啟」叫回視窗；要結束程式，從選單選「結束」。結束時若有作業正在執行，會先詢問，確認後中止。
- **只開一個**：再開第二次 exe 不會有第二個圖示，只會叫出原本的視窗。這避免兩個排程器同時對同一個 job 備份。
  單一實體以 `<root>\gui.lock` 與 `<root>\gui.port` 判斷；檢查失敗時程式照常啟動但不排程，並在總覽摘要顯示排程器異常。
- **排程**：沿用各 job 的 `helper.toml` 的 `backup`、`maintain`。程式約每 30 秒檢查一次，時間到就啟動作業，
  與按「立即備份」「立即維護」走同一條路，因此有進度、也寫進任務頁。
  - **只在登入且程式開著時執行**。關機、睡眠或程式沒開而錯過的排程**不補跑**：醒來或開啟時，超過排程時間 2 小時就略過，
    2 小時內仍會執行。
  - 「每 N 天」以該 job 最近一次執行的開始時間（手動或排程皆算）為基準，不會因為每天重開機而一直往後推。
  - **還沒 `init` 的 job 不排程**（沒有 repo 密碼檔），job 頁寫「尚未 init，不排程」，總覽不算它異常。
  - 同一個 job 同時只有一個作業。排程時間到了但被擋下（同一 job 在備份、維護、verify、空間用量，或 CLI 正在跑它的任務）時會等待並顯示
    `排程等待中`，擋住它的作業結束後，在下一次檢查時執行一次（約 30 秒內）；等待中若手動按了「立即備份」，那次手動執行取代等待中的排程。
  - verify 不排程。
  - 修改 `helper.toml` 的排程、新增或刪除 job，下一次檢查就會依新設定重算；不補跑存檔前剛過的時刻，「每 N 天」的週期也不會因為存檔而重新起算。
- **失敗通知**：GUI 執行的備份或維護失敗時（排程或手動皆然）跳出 Windows 通知，標題 `<job> 備份失敗`／`<job> 維護失敗`，內文為原因。
  程式執行中點通知會打開任務頁並選取該次任務；成功不通知。CLI 手動執行的任務不通知。

### 總覽

啟動後顯示總覽表，每個 job 一列：job 名稱、最近 30 天的備份格子（最右側是今天）、上次成功備份、下次備份（和 job 頁同一個排程時間）、維護狀態，
以及「還原」「立即備份」按鈕。每 30 秒與視窗重新取得焦點時自動更新，也可按「重新整理」。
點 job 名稱進入該 job 的 job 頁；點格子進入任務頁，並選取當天的任務（當天有失敗時選最晚的失敗）；
游標移到格子上會列出當天每個任務的結果與失敗原因。
上方的「任務」按鈕進入任務頁，有任務執行中時顯示 `任務 ⟳N`；「新增 job」開啟新增 job 精靈，「匯入」從備份包還原 job。
已建立 repository 但從沒離線保存過的 job，名稱旁顯示 ⚠ 提醒。

| 格子顏色 | 意思 |
|---|---|
| 綠（成功） | 當天有備份成功 |
| 紅（失敗） | 當天的備份都失敗（當天中間失敗、之後成功者算成功；使用者中止的不算失敗） |
| 黃（未執行） | 依排程當天應執行，超過排程時間 2 小時仍沒有備份紀錄 |
| 灰色虛線框（無排程） | 依排程當天不需執行；歷程起點之前的日子（例如剛升級時）也畫成這樣，游標移上去會寫「無紀錄」 |

最上方的摘要顯示「所有 job 運作正常」或「N 個 job 異常」。符合下列任一項的 job 算異常：

- 最近一次備份失敗；
- 上次成功備份之後出現失敗，或有「未執行」的格子；
- 最近一次維護失敗，或維護逾期；
- 設定檔、歷程等資料讀取失敗。這種 job 名稱旁會有紅色 ⚠，游標移上去顯示原因，點下去進 job 頁看完整內容。

排程器本身無法運作時（例如單一實體檢查失敗、排程器沒有回應），摘要改顯示 `✘ 排程器異常：<原因>`。
還沒 `init` 的 job 不排程，也不算異常。

操作進行中（備份、維護、verify、還原）時，同一個 job 不能同時再執行另一項作業。
關閉視窗不會中止作業，作業在背景照常執行（還原進行中則會擋下關閉）。從工作列「結束」時若有作業正在執行會先詢問，
確認後中止正在執行的 rustic，該任務記為「已中止」。

要停掉單一作業，在 job 頁或任務頁（選取執行中的任務）按「中止」，確認後立刻結束該作業的 rustic 與 rclone；
維護剩下的步驟不再執行。任務記為「已中止」，不算失敗、不發通知；排程啟動的作業被中止後，等下一個排程時間才會再執行。
只有 GUI 啟動的備份、維護、verify 能中止，CLI 啟動的任務請在它的終端機按 Ctrl+C。

### job 頁

總覽點 job 名稱進入。內容：

- **概況**：上次成功備份、維護狀態、備份與維護的排程與下次執行時間（`下次備份`、`下次維護`；等待中時寫 `排程等待中`，
  `helper.toml` 讀不到時寫出原因）、備份來源、保留策略、頻寬上限、空間用量。
- **編輯排程**：概況右上角的按鈕，就地修改備份排程、維護排程與 max-unused，按「儲存」寫回 `helper.toml`
  （只改動到的那幾行，註解與其他寫法照舊），「下次備份」「下次維護」立即更新。編輯時也會列出 init 參數，
  但只能看不能改（建立 job 時才能填）。編輯期間檔案被別處改過時不會覆寫，按「重新載入」改用檔案裡的新內容。
  `helper.toml` 有問題時按鈕停用，請用編輯器修正。
- **建立 repository**：還沒 init 的 job 顯示「建立 repository」與「沿用既有 repository…」。init 失敗過（密碼檔已產生）的 job
  也會顯示「建立 repository」，重試時沿用同一份密碼檔；失敗的 init 也能在任務頁按「重試」。
- **設定**：「用編輯器開啟 rustic profile」、「用編輯器開啟 helper.toml」用系統預設程式開啟設定檔；存檔後按「檢查設定」。
- **離線保存**：上次離線保存的時間；「離線保存…」建立備份包；從沒保存過時顯示提醒與「我已經離線保存過」。
- **移除 job…**：刪掉 job 目錄（含密碼檔）與 rustic profile，不動遠端資料；要輸入 job 名稱確認。
- **操作**：立即備份、立即維護、verify（還原演練，取回 5 個檔案比對）、查詢空間用量，以及還原（進入還原畫面）。
  執行中的作業會顯示進度，並停用與其互斥的按鈕；排程等待中時，對應按鈕寫 `排程等待中`。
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

工具的目標平台是 Windows，但核心邏輯（profile 檢查、模板、排程時間計算）
不依賴平台，在 macOS 與 Linux 上都測得了。下面三個環境變數讓測試不必寫進
真正的使用者目錄：

| 環境變數 | 覆寫 |
|---|---|
| `RUSTIC_HELPER_ROOT` | 工作根目錄（預設 `%LOCALAPPDATA%\rustic-helper\data`，macOS 為 `~/Library/Application Support/rustic-helper`）。指到使用者目錄之外時，密碼檔的存取權限要自己管 |
| `RUSTIC_HELPER_RUSTIC_CONFIG_DIR` | rustic 設定檔目錄（預設與 rustic 自己的第一順位搜尋目錄相同） |
| `RUSTIC_HELPER_RUSTIC_EXE` | rustic 執行檔位置（預設走 PATH） |

Windows 專屬的部分（GUI 的登入時啟動寫登錄、Windows 通知）要靠交叉編譯檢查：

```
rustup target add x86_64-pc-windows-msvc
cargo check --target x86_64-pc-windows-msvc --lib --bins
```

`--all-targets` 在非 Windows 主機上會失敗，因為 dev-dependency 傳遞依賴的 `ring`
需要 C 工具鏈才能為 Windows 目標建置。出貨的 exe 不含它，`--lib --bins` 通過就夠。

GUI crate（`rustic-helper-gui`）的建置腳本會編譯 GPUI，在 macOS 上無法交叉編譯到 Windows，只有 CI 會建置 Windows 版。
GUI 在 macOS 上開發時用 `cargo run -p rustic-helper-gui`：工作列圖示（選單列）與內建排程照常運作；
「登入時啟動」顯示「此平台不支援」並停用，失敗通知只寫進 `gui.log`。

## 尚未實測的部分

GUI 的下列部分只在 Windows 上才有作用，尚未在實機驗證：

- 工作列圖示：左鍵與選單「開啟」「結束」，有作業執行時結束會先詢問。
- 通知：備份或維護失敗的通知與點擊後進入任務頁；第一次關閉視窗的「仍在背景執行」提示。
- 登入時啟動：登錄 `Run\rustic-helper` 的寫入與刪除、登入後只出現工作列圖示、不開視窗。
- 隱藏視窗後內建排程仍照常計時，以及睡眠醒來後的行為。
