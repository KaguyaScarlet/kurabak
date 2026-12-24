# Kurabak

Windows 與 macOS（Apple Silicon）上的 [rustic](https://rustic.cli.rs/) 備份工作管理工具，是單一的圖形介面程式。
rustic 負責備份本身，這個工具補上它沒有的部分：

- 建立備份任務的精靈，附帶調校過的模板（Google Drive、本機磁碟、其他 rclone remote）
- 常駐工作列，依各任務的排程自動執行增量備份與定期維護
- 還原演練：取回幾個檔案逐檔比對 SHA256
- 把 repo 密碼與設定打包匯出，離線保存
- 檢查設定：抓出「rustic 不會報錯、但備份悄悄失效」的設定錯誤
- 看備份狀態、瀏覽快照並還原檔案

設計決策與理由記在 [DESIGN.md](DESIGN.md)。

---

## 開始使用

### 1. 準備

| 需要 | 說明 |
|---|---|
| `kurabak.exe` | 到 [Releases](../../releases) 下載，放到固定位置（例如 `C:\Tools\`）。也可以[自己編譯](#建置) |
| `Kurabak.dmg`（macOS） | 到 [Releases](../../releases) 下載，見[在 Mac 上安裝](#在-mac-上安裝) |
| [rustic](https://github.com/rustic-rs/rustic/releases) 0.11.4 以上 | 放進 `PATH`，或在設定頁的「rustic 執行檔」指定位置（留空則自動偵測） |
| [rclone](https://rclone.org/downloads/) | 備份到 Google Drive 或其他雲端時需要，放進 `PATH`，或在設定頁的「rclone 執行檔」指定位置。備份到本機磁碟／NAS 不需要 |

備份到雲端的話，先用 rclone 建好 remote（Google Drive 會開瀏覽器做 OAuth 授權）：

```
rclone config          # 建立 remote，例如取名 gdrive
rclone lsd gdrive:     # 列得出目錄就代表授權成功
```

#### 在 Mac 上安裝

需要 Apple Silicon 的 Mac。

1. 開啟 `Kurabak.dmg`，將 Kurabak 拖進「應用程式」。不要直接從 DMG 開啟，否則登入時啟動可能無效。
2. 從「應用程式」開啟 Kurabak。首次開啟會被 macOS 擋下，因為程式沒有經過 Apple 公證；
   到「系統設定 › 隱私權與安全性」，在下方按「強制打開」。
3. 首次開啟時，右上角會詢問是否允許通知，請選「允許」，備份失敗時才會收到通知。
4. 在 Kurabak 設定頁的「完整磁碟取用權限」按「開啟系統設定」，加入並開啟 Kurabak，再重新啟動程式。
   沒有這項權限時，「文件」「桌面」等位置的檔案會被略過。

有新版時在 Kurabak 按「立即更新」即可（見[更新](#更新)），已授予的權限會保留。v0.1.14 以前的版本沒有自動更新，
須先結束 Kurabak，再以新版 DMG 中的程式取代「應用程式」中的舊版一次。

### 2. 建立任務

開啟 Kurabak，在總覽頁按「新增任務」，依精靈一步一步做完（選模板、基本資料、排程、確認並建立檔案、
repository、離線保存）。精靈到「確認並建立檔案」才會寫入檔案。已經有別台機器 export 出來的備份包時，
改按總覽頁的「匯入」（見[換新機器](#還原)）。

精靈會依序問：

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
   時用到，之後不能改；沿用既有 repository 時不會用到。

「確認並建立檔案」只會產生兩個檔案，不會動到遠端：

| 檔案 | 內容 |
|---|---|
| `%APPDATA%\rustic\config\d-drive.toml` | **rustic profile**：來源、排除清單、保留策略、後端參數。rustic 原生的設定檔，`rustic -P d-drive snapshots` 直接可用 |
| `%LOCALAPPDATA%\kurabak\data\jobs\d-drive\kurabak.toml` | 排程時間、init 與 prune 參數，也就是 rustic 不管的部分。同一個目錄下還有 repo 密碼、cache 與 log |

**兩個檔案都帶註解，下一步之前請先看過一遍。** 特別是 `kurabak.toml` 的 `[init]`（chunk、pack 大小、壓縮等級），這些參數只能在 init 時決定，之後改不了。

### 3. 檢查

任務頁按「檢查設定」。要改設定時，按「用編輯器開啟 rustic profile」或「用編輯器開啟 kurabak.toml」，存檔後再按「檢查設定」。

會檢查 label、密碼檔、repository 路徑、排除清單、來源路徑、rclone remote，並讓 rustic 驗證一次 profile。每次手改設定後都建議跑一次。

### 4. 建立 repository

精靈的 repository 步驟選「建立新的 repository」後按「建立 repository」。精靈中途離開的話，到任務頁按「建立 repository」。
會產生隨機的 repo 密碼（存在任務目錄的 `secrets\`），並在目的地建立 repository。

repo 已經存在（例如重灌後）則在精靈選「沿用既有的 repository」再按「選擇原本的密碼檔…」，或在任務頁按「沿用既有 repository…」，
選原本的密碼檔。

### 5. 離線保存密碼

精靈在 repository 步驟之後接著做（按「離線保存…」，或「稍後再做」）；也可以隨時到任務頁按「離線保存…」。
已經用別的方式保存過的話，在任務頁按「我已經離線保存過」。沒做過的任務，總覽頁和任務頁會一直顯示提醒。

**這一步不能省。** repo 密碼遺失，資料就永遠無法還原。離線保存會把密碼、profile、`kurabak.toml`、排除清單與 rclone.conf 打包，
成一個 `.zip` 檔案。**備份包未加密**，拿到它就能存取整個備份目的地，請存放在安全的地方（例如加密的隨身碟或密碼管理器）。
換機器時在總覽頁按「匯入」還原（見[換新機器](#還原)）。

### 6. 首次備份

建立 repository 後，排程時間到了就會開始備份；也可以在精靈最後一步或任務頁按「立即備份」。

資料量大時首次備份會跑很久（Google Drive 每天約 750 GB 上傳上限）。失敗或中止後再備份一次即可（下一次排程或手動按「立即備份」），
已上傳的資料不會重傳。

### 7. 確認還原得回來

首次備份完成後，在任務頁按「verify」：從來源路徑挑 5 個 8 MB 以下的檔案，從最新快照取回，與磁碟上的原檔逐一比對 SHA256。
備份後才改過的檔案會比對不符，屬正常現象。

---

## 日常使用

GUI 開著（或登入時自動啟動）就會依排程備份與維護，見 [GUI](#gui)。維護是 forget + prune + check；
prune 帶 `kurabak.toml` 的 `[prune].max-unused`（預設 20%）。

查詢快照等其餘操作直接用 rustic：`rustic -P <任務名稱> snapshots`、`ls`、`restore`…，`-P <任務名稱>` 會帶上 repo 位置、密碼與 rclone 設定。

要做第二個相似的任務，可以再按一次「新增任務」，也可以複製一份既有的 profile 來改。

### 還原

GUI 的還原畫面見 [GUI 的還原](#還原-1)。以下是直接用 rustic 的做法，`-P <任務名稱>` 會帶上 repo 位置、密碼與 rclone 設定。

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

`latest` 是 repo 裡最新的快照。每個任務預設有自己的 repo 路徑，所以不會撈到別的任務；
若讓多個任務共用同一個 repo，改用 `snapshots` 查到的快照 ID。

**3. 換新機器或重灌後**

總覽頁按「匯入」，按「選擇檔案…」選 `.zip` 檔後按「匯入」。
成功後列出還原的檔案（密碼、profile、rclone.conf 等）並自動檢查設定，按「前往任務頁」。同名任務的檔案已存在時不會覆寫，匯入失敗。
之後就能用 GUI 或 rustic 還原：

```
rustic -P d-drive snapshots                             # 確認連得上
rustic -P d-drive restore latest:D:\ D:\
```

沒有離線保存的備份包，新機器上就沒有 repo 密碼，資料無法還原。其他選項見 `rustic restore --help`。

### 查看 log

| 位置 | 內容 |
|---|---|
| `jobs\<任務名稱>\logs\<種類>-<YYYYMMDD-HHMMSS>.log` | 每次執行（init、備份、維護、verify）的 log，含 rustic 的 info 以上訊息與 rclone 的輸出（前綴 `rclone output:`），執行時即時寫入，只保留最新 50 個 |
| `jobs\<任務名稱>\state\history.jsonl` | 執行歷程，每次執行一行，保留一年；GUI 的格子與執行紀錄頁讀這個檔 |
| `jobs\<任務名稱>\state\<動詞>-<時間>.log` | 不留執行紀錄的 rustic 執行（查詢、檢查設定）失敗時的完整輸出；其餘的完整輸出在上面的執行 log |

調整等級改 rustic profile：

```toml
[global]
log-level = "info"            # 執行 log

[global.env]
RCLONE_LOG_LEVEL = 'INFO'     # rclone 的等級；查問題時改 'DEBUG'，log 量很大
```

rclone 的輸出會轉發到 rustic 的 log 裡，所以 rustic 的等級要是 `info` 以上才看得到。
**不要設定 `RCLONE_LOG_FILE`**：rustic 靠 rclone 的 stderr 取得連線網址，設了會讓 rustic 卡住（檢查設定會擋）。

---

## GUI

GUI 是常駐工作列的程式：負責依排程自動備份與維護，也可以看狀態與還原檔案。到 GitHub Releases 下載
`kurabak.exe`，放在任意位置雙擊即可（macOS 見[在 Mac 上安裝](#在-mac-上安裝)）。任務在 GUI 建立與管理
（總覽頁「新增任務」、「匯入」，任務頁的檢查、改設定、離線保存、移除）。

### 常駐與排程

- **登入時啟動**：預設開啟，可在「設定」畫面（總覽右上角「⋯」選單）關閉。開啟時會在登錄 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`
  寫入 `kurabak` 一值，指向目前這個 exe 並帶 `--background`；自動啟動只放工作列圖示、不顯示視窗。
  不需要管理員權限。每次啟動都會重寫這個值，所以搬動 exe 之後開啟一次即可更新路徑。
  macOS 上改為寫入 `~/Library/LaunchAgents/io.github.kaguyascarlet.kurabak.plist`，同樣指向目前的執行檔並帶 `--background`，
  首次寫入時系統會通知「已加入背景項目」，可在「系統設定 › 一般 › 登入項目」看到。
  下載後未移至「應用程式」就開啟時，macOS 可能從暫時路徑執行程式，此時不登記，設定頁顯示原因。
  使用者設定存放於 `<root>\settings.toml`。
- **深色模式**：在「設定」畫面切換，立即生效，預設關閉。
- **按 X 只是收到工作列**：視窗關閉後程式與排程繼續執行；第一次關閉時會跳出一次「仍在背景執行」的通知。
  工作列圖示左鍵或選單的「開啟」叫回視窗；要結束程式，從選單選「結束」。結束時若有任務正在執行，會先詢問，確認後中止。
  macOS 上的圖示在選單列；Dock 圖示只在視窗開啟時出現。
- **只開一個**：再開第二次 exe 不會有第二個圖示，只會叫出原本的視窗。這避免兩個排程器同時對同一個任務備份。
  單一實體以 `<root>\gui.lock` 與 `<root>\gui.port` 判斷；檢查失敗時顯示錯誤，確認後結束程式（登入時自動啟動則直接結束，原因記在 `gui.log`）。
- **排程**：沿用各任務的 `kurabak.toml` 的 `backup`、`maintain`。程式約每 30 秒檢查一次，時間到就開始執行，
  與按「立即備份」「立即維護」走同一條路，因此有進度、也寫進執行紀錄頁。
  - **只在登入且程式開著時執行**。關機、睡眠或程式沒開而錯過的排程**不補跑**：醒來或開啟時，超過排程時間 2 小時就略過，
    2 小時內仍會執行。
  - 「每 N 天」以該任務最近一次執行的開始時間（手動或排程皆算）為基準，不會因為每天重開機而一直往後推。
  - **還沒 `init` 的任務不排程**（沒有 repo 密碼檔），任務頁寫「尚未 init，不排程」，總覽不算它異常。
  - 同一個任務同時只執行一項操作。排程時間到了但被擋下（同一任務在備份、維護、verify、空間用量等）時會等待並顯示
    `排程等待中`，擋住它的操作結束後，在下一次檢查時執行一次（約 30 秒內）；等待中若手動按了「立即備份」，那次手動執行取代等待中的排程。
  - verify 不排程。
  - 修改 `kurabak.toml` 的排程、新增或刪除任務，下一次檢查就會依新設定重算；不補跑存檔前剛過的時刻，「每 N 天」的週期也不會因為存檔而重新起算。
- **失敗通知**：備份或維護失敗時（排程或手動皆然）跳出系統通知，標題 `<任務名稱> 備份失敗`／`<任務名稱> 維護失敗`，內文為原因。
  程式執行中點通知會打開執行紀錄頁並選取該次執行；成功不通知。備份會先自動重試，全部失敗後才通知。
  macOS 須先允許通知：首次開啟視窗時右上角會詢問，錯過時到設定頁的「通知」按「開啟系統設定」。
  橫幅數秒後消失，但會留在通知中心，結束程式後點擊仍可開啟該次執行；想讓它停留在畫面上，可在系統設定將樣式改為「提示」。
  沒有允許時，通知的內容寫在 `gui.log`。

### 總覽

啟動後顯示總覽表，每個任務一列：任務名稱、最近 30 天的備份格子（最右側是今天）、上次成功備份、下次備份（和任務頁同一個排程時間）、維護狀態，
以及「還原」「立即備份」按鈕。每 30 秒與視窗重新取得焦點時自動更新，也可從右上角「⋯」選單按「重新整理」。
點任務名稱進入該任務的任務頁；點格子進入執行紀錄頁，並選取當天的執行（當天有失敗時選最晚的失敗）；
游標移到格子上會列出當天每次執行的結果與失敗原因。
上方的「執行紀錄」按鈕進入執行紀錄頁，有執行中的項目時顯示 `執行紀錄 ⟳N`；「新增任務」開啟新增任務精靈，「匯入」從備份包還原任務。
已建立 repository 但從沒離線保存過的任務，名稱旁顯示 ⚠ 提醒。

| 格子顏色 | 意思 |
|---|---|
| 綠（成功） | 當天有備份成功 |
| 紅（失敗） | 當天的備份都失敗（當天中間失敗、之後成功者算成功；使用者中止的不算失敗） |
| 黃（未執行） | 依排程當天應執行，超過排程時間 2 小時仍沒有備份紀錄 |
| 灰色虛線框（無排程） | 依排程當天不需執行；歷程起點之前的日子（例如剛升級時）也畫成這樣，游標移上去會寫「無紀錄」 |

最上方的摘要在有異常時顯示「N 個任務異常」。符合下列任一項的任務算異常：

- 最近一次備份失敗；
- 上次成功備份之後出現失敗，或有「未執行」的格子；
- 最近一次維護失敗，或維護逾期；
- 設定檔、歷程等資料讀取失敗。這種任務名稱旁會有紅色 ⚠，游標移上去顯示原因，點下去進任務頁看完整內容。

排程器本身無法運作時（例如排程器沒有回應），摘要改顯示 `排程器異常：<原因>`。
還沒 `init` 的任務不排程，也不算異常。

操作進行中（備份、維護、verify、還原）時，同一個任務不能同時再執行另一項操作。
關閉視窗不會中止執行，操作在背景照常進行（還原進行中則會擋下關閉）。從工作列「結束」時若有任務正在執行會先詢問，
確認後中止正在執行的 rustic，該次執行記為「已中止」。

要停掉單一執行，在任務頁或執行紀錄頁（選取執行中的項目）按「中止」，確認後立刻結束該次執行的 rustic 與 rclone；
維護剩下的步驟不再執行。該次執行記為「已中止」，不算失敗、不發通知；排程啟動的執行被中止後，等下一個排程時間才會再執行。

### 任務頁

總覽點任務名稱進入。內容：

- **概況**：上次成功備份、維護狀態、備份與維護的排程與下次執行時間（`下次備份`、`下次維護`；等待中時寫 `排程等待中`，
  `kurabak.toml` 讀不到時寫出原因）、備份來源、保留策略、頻寬上限、空間用量。
- **編輯排程**：概況右上角的按鈕，就地修改備份排程、維護排程與 max-unused，按「儲存」寫回 `kurabak.toml`
  （只改動到的那幾行，註解與其他寫法照舊），「下次備份」「下次維護」立即更新。編輯時也會列出 init 參數，
  但只能看不能改（建立任務時才能填）。編輯期間檔案被別處改過時不會覆寫，按「重新載入」改用檔案裡的新內容。
  `kurabak.toml` 有問題時按鈕停用，請用編輯器修正。
- **建立 repository**：還沒 init 的任務顯示「建立 repository」與「沿用既有 repository…」。init 失敗過（密碼檔已產生）的任務
  也會顯示「建立 repository」，重試時沿用同一份密碼檔；失敗的 init 也能在執行紀錄頁按「重試」。
- **設定**：「用編輯器開啟 rustic profile」、「用編輯器開啟 kurabak.toml」用系統預設程式開啟設定檔；存檔後按「檢查設定」。
- **離線保存**：上次離線保存的時間；「離線保存…」建立備份包；從沒保存過時顯示提醒與「我已經離線保存過」。
- **移除任務…**：刪掉任務目錄（含密碼檔）與 rustic profile，不動遠端資料；要輸入任務名稱確認。
- **操作**：立即備份、立即維護、verify（還原演練，取回 5 個檔案比對）、查詢空間用量，以及還原（進入還原畫面）。
  執行中的操作會顯示進度，並停用與其互斥的按鈕；排程等待中時，對應按鈕寫 `排程等待中`。
- **備份紀錄（近 30 天）**：同總覽的格子。
- **最近執行**：該任務最近的執行紀錄，「檢視全部」進入執行紀錄頁。

### 執行紀錄頁

列出執行歷程，依日期分組（今天、昨天、更早），執行中的項目置頂。

- 篩選：可依任務篩選，也可只顯示失敗的執行。
- 左側為執行紀錄列表；選取一筆後，右側顯示開始時間、耗時、備份來源、新增資料量（verify 為結果），以及該次執行的完整 log。
- log 檢視器：可拖曳選取多行；錯誤行標紅；可在 log 中搜尋；「僅顯示錯誤」只列出錯誤行；
  「複製」複製完整 log（不只是畫面上顯示的部分）；「開啟檔案」用系統預設程式開啟 log 檔。
- 失敗的執行有「重試」，對同一個任務再執行同種操作（備份、維護或 verify）。
- log 被清理或無法讀取時，log 區會寫出原因。

每次執行一個 log 檔，存放於 `jobs\<任務名稱>\logs\`，檔名為 `<種類>-<YYYYMMDD-HHMMSS>.log`，只保留最新 50 個；
執行歷程記錄在 `jobs\<任務名稱>\state\history.jsonl`，保留一年。排程執行的備份與 GUI 手動執行寫入同樣的 log 與歷程，
因此排程跑的備份也會出現在執行紀錄頁。

### 還原

1. 左邊選快照。
2. 右邊目錄樹可用搜尋框找檔名或資料夾；搜尋結果超過 2000 筆時不自動展開，請縮小範圍或手動展開。
3. 選一個檔案或資料夾，按「還原至…」並選目的地資料夾。
   還原資料夾時，會在目的地底下建立同名子資料夾。
4. 目的地有檔案會被覆寫時，會先跳出確認。

GUI 一律還原到你選的資料夾，不會直接還原回原位置。

### 更新

啟動時與之後每 24 小時，GUI 會查詢 GitHub 上 `KaguyaScarlet/kurabak` 的最新正式版。

- 所有畫面底部的頁腳左側顯示目前版本；右側只在有新版、下載中、更新失敗或自動查詢失敗時出現，
  有新版時附「更新」，查詢失敗時附「重試」。
- 有新版時，設定頁「檢查更新」旁顯示「發現新版本 vX.Y.Z」與「版本說明」「立即更新」：「版本說明」開啟該版的
  Release 頁面，「立即更新」（與頁腳「更新」相同）下載新版、比對 SHA-256 後替換並重新啟動。
  macOS 另外驗證新版與目前版本以同一張憑證簽章、版本號與 Release 相符，並確認系統允許替換，才會詢問是否終止作業。
- 有備份、維護、建立備份包或還原正在執行時，下載完成後先詢問是否終止；取消則不更新。
- 設定頁的「檢查更新」隨時手動查詢，結果（已是最新版本、失敗原因）顯示在按鈕旁。
- 程式所在的資料夾必須可寫入（例如 `C:\Tools\`；macOS 為 `Kurabak.app` 所在的「應用程式」，需要管理員帳號），
  否則更新失敗，頁腳顯示原因，舊版照常執行。

### GUI 的 log

GUI 自己的錯誤與操作記錄在 `<root>\gui.log`（root 預設 `%LOCALAPPDATA%\kurabak\data`）。
總覽右上角「⋯」選單的「開啟 log 資料夾」可以直接開啟。

---

## 手改 profile 時會被擋下的錯誤

以下幾種錯誤 rustic 都不會報錯。「檢查設定」全部會檢查，其中幾項在執行對應的操作前也會檢查，不符就拒絕執行：

- `[backup].label` 或 `[forget].filter-labels` 不是任務名稱：forget 會把保留策略套到別人的快照上，或永遠找不到自己的快照。維護會拒絕執行。
- 排除清單裡有一行不以 `!` 開頭：整份清單會翻轉成白名單，整顆碟只剩那一行匹配到的檔案會被備份。備份會拒絕執行。
- 來源路徑不存在：rustic 只記一行 warning，快照照樣建立，但少了整顆碟。備份會拒絕執行。
- 本機 repo 路徑用了正斜線，或是相對路徑。建立 repository 會拒絕執行。
- `password-file` 指到任務目錄以外。建立 repository、離線保存會拒絕執行。
- `[global.env]` 設了 `RCLONE_LOG_FILE`：rustic 會無限期卡住。

欄位名打錯由 rustic 自己擋（它的設定是 `deny_unknown_fields`），「檢查設定」會跑 `rustic show-config` 來抓。

---

## 建置

不想自己編譯的話，可以到 GitHub Releases 下載 `kurabak.exe` 或 `Kurabak.dmg`（版本號更新後 push 到 `gui` 時由 CI 產生，見[發版](#發版)），
或到 Actions 頁面下載任一次建置的 artifact。

```
cargo build --release --workspace
```

產生 `target/release/kurabak.exe`。

交付形式是單一執行檔：模板與排除清單庫都以 `include_str!` 編進 exe，把它複製到任意固定位置就是全部的安裝步驟。

在 Mac 上產生 `Kurabak.dmg` 與自動更新用的 `Kurabak.app.zip`（輸出於 `target/release/bundle/dmg/`）：

```
cargo install cargo-bundle --version 0.12.0 --locked    # 只需一次
script/bundle-mac.sh
```

首次執行會產生本機開發用的簽章憑證 `target/signing.p12`。macOS 依簽章憑證辨識程式，所以本機建置的版本與
正式版的「完整磁碟取用權限」互不相通；`cargo clean` 刪除憑證後，本機版本也須重新授權。

`script/bundle-mac.sh --debug` 產生 debug 建置（輸出於 `target/debug/bundle/dmg/`），用來測試更新流程：debug 建置改向環境變數
`KURABAK_UPDATE_API` 指定的網址查詢新版，內容為 GitHub `releases/latest` 的格式。正式版不讀取該變數。

## 發版

把 `Cargo.toml` 與 `gui/Cargo.toml` 的 `version` 改成新版本號（兩者必須相同），commit 後 push 到 `gui`。

CI 在 push 到 `gui` 時檢查版本號：還沒有對應的 `vX.Y.Z` tag，且測試與建置都通過，就建立該 tag 與 Release，
附上 `kurabak.exe`、`Kurabak.app.zip`（macOS 自動更新用）、兩者的 `.sha256` 與 `Kurabak.dmg`。版本號沒變的 push 只跑測試與建置，不發佈。兩個 `Cargo.toml`
版本不一致時 CI 失敗。已安裝的 GUI 從 `KaguyaScarlet/kurabak` 的 Releases 取得新版，repo 必須是這個名稱且公開，
內建更新才查得到。

`Kurabak.dmg` 以固定的自簽憑證簽章，存於 GitHub Actions secrets：`MACOS_SIGNING_P12`（`.p12` 的 base64）與
`MACOS_SIGNING_PASSWORD`。secret 無法讀回，憑證與密碼須另外保存一份。`build.yml` 的
`KURABAK_SIGNING_FINGERPRINT` 記錄憑證的 SHA-1，缺少憑證或不相符時 CI 失敗、不發佈。
遺失憑證時只能換新並更新該值，舊版會拒絕自動更新，所有 Mac 使用者須手動安裝一次並重新授予完整磁碟取用權限。

## 測試

```
cargo test
```

`tests/templates.rs` 會把每份模板代換後的 profile 餵給 rustic 自己的
`RusticConfig` 反序列化一次。欄位名打錯、巢狀層級放錯、型別不符，都會在這一步失敗
（DESIGN.md §14）。`rustic-rs` 只是 dev-dependency，出貨的 exe 不帶它。

程式碼以 `cargo fmt` 排版，CI 以 `cargo fmt --all --check` 檢查，格式不符時建置失敗。
全專案格式化的 commit 列在 `.git-blame-ignore-revs`；本機執行一次
`git config blame.ignoreRevsFile .git-blame-ignore-revs`，`git blame` 就會跳過它們。

## 在 macOS 上開發與使用

macOS（Apple Silicon）為支援平台，備份、維護、排程與執行紀錄皆可使用。尚未支援：Apple 公證。
開發時以 `cargo run -p kurabak` 執行。

- 執行檔：設定頁的「rustic 執行檔」「rclone 執行檔」留空時自動偵測；子行程的 `PATH` 依序為設定的工具目錄、繼承的 `PATH`、
  常見安裝目錄（`/opt/homebrew/bin`、`/usr/local/bin`、`/opt/local/bin`、`~/.cargo/bin`），因此從 Finder 啟動也找得到 Homebrew 安裝的工具。
  若指定的路徑不存在，設定頁顯示「找不到」，不會改為搜尋。
- 子行程各自在獨立的行程群組，在執行 `cargo run` 的終端機按 Ctrl-C 不會停止執行中的 rustic／rclone；請由選單列的「結束」或 Cmd+Q 結束（會一併結束它們）。
- 本機 repo 路徑須以 `/` 開頭且不得含 `:`。
- rclone 設定檔：`$XDG_CONFIG_HOME/rclone/rclone.conf` 或 `~/.config/rclone/rclone.conf`；僅當前者不存在而 `~/.rclone.conf` 存在時使用後者。
- 備份 `~/Desktop`、`~/Documents` 等受保護目錄時，須在系統設定授予 Kurabak（或啟動它的終端機）「完整磁碟取用權限」；
  設定頁有該權限的狀態區塊，讀取失敗或略過且原因為「Operation not permitted」時會說明。
- iCloud Drive 啟用「最佳化 Mac 儲存空間」時，檔案可能僅存於雲端，首次備份會觸發大量下載。
- 驗收時以下列指令模擬從 Finder 啟動（最小環境）：

```
env -i HOME="$HOME" USER="$USER" PATH=/usr/bin:/bin:/usr/sbin:/sbin target/release/kurabak
```

核心邏輯（profile 檢查、模板、排程時間計算）不依賴平台，測試在 macOS 與 Linux 上都能執行。
測試以 `tools::configure`（`src/test_support.rs`）指向假的 rustic，不依賴環境變數。下面兩個環境變數讓測試不必寫進真正的使用者目錄：

| 環境變數 | 覆寫 |
|---|---|
| `KURABAK_ROOT` | 工作根目錄（預設 `%LOCALAPPDATA%\kurabak\data`，macOS 為 `~/Library/Application Support/kurabak`）。指到使用者目錄之外時，密碼檔的存取權限要自己管 |
| `KURABAK_RUSTIC_CONFIG_DIR` | rustic 設定檔目錄（預設與 rustic 自己的第一順位搜尋目錄相同） |

library 的 Windows 專屬部分（子行程的 Job Object、隱藏主控台）要靠交叉編譯檢查：

```
rustup target add x86_64-pc-windows-msvc
cargo check --target x86_64-pc-windows-msvc --lib
```

`--all-targets` 在非 Windows 主機上會失敗，因為 dev-dependency 傳遞依賴的 `ring`
需要 C 工具鏈才能為 Windows 目標建置。出貨的 exe 不含它，`--lib` 通過就夠。

GUI crate（`kurabak`）的建置腳本會編譯 GPUI，在 macOS 上無法交叉編譯到 Windows，只有 CI 會建置 Windows 版。
從原始碼執行時不在 `.app` 內，macOS 不允許傳送通知，內容只寫進 `gui.log`。
從原始碼執行時，登入時啟動登記的是 `target/` 下的執行檔；不想登入時啟動開發版，請在設定頁關閉；
重新開啟「應用程式」中的 Kurabak 會改回登記它。

## 尚未實測的部分

GUI 的下列部分只在 Windows 上才有作用，尚未在實機驗證：

- 工作列圖示：左鍵與選單「開啟」「結束」，有任務執行時結束會先詢問。
- 通知：備份或維護失敗的通知與點擊後進入執行紀錄頁；第一次關閉視窗的「仍在背景執行」提示。
- 登入時啟動：登錄 `Run\kurabak` 的寫入與刪除、登入後只出現工作列圖示、不開視窗。
  登入時自動啟動後，從工作列圖示可以開啟主視窗。
  macOS 的 LaunchAgent 同樣尚未實測：登出再登入後只出現選單列圖示，關閉開關後 plist 被刪除。
- 內建更新：下載、替換 exe 與重新啟動。
- 隱藏視窗後內建排程仍照常計時，以及睡眠醒來後的行為。
