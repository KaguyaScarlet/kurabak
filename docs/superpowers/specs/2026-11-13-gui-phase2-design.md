# rustic-helper GUI 第二階段設計：建立與管理 job

日期：2026-11-13
前一份：`2026-11-06-gui-phase1-design.md`（日常使用）、`2026-11-10-gui-resident-scheduler-design.md`（常駐排程）

標記：〔使用者〕是使用者說的；〔我〕是我的決定，使用者跳過了提問，這些都可以推翻。

---

## 1. 為什麼要做

使用者計畫完全不用 CLI〔使用者〕。第一階段加上常駐排程之後，日常的事（備份、維護、verify、還原、用量）
都在 GUI 裡，但以下動作仍然只有 CLI 有：

| CLI 動詞 | 做什麼 | 實作位置 |
|---|---|---|
| `new` | 從模板建立 rustic profile 與 helper.toml | `src/verbs/new.rs`，整個流程用 `inquire` 問答 |
| `init` | 建立 repository、產生密碼檔 | `src/verbs/run.rs` 的 `init` |
| `seed` | 首次全量上傳，帶重試 | `src/verbs/run.rs` 的 `seed` |
| `doctor` | 檢查設定，不寫入 | `src/verbs/doctor.rs`，結果直接 `println!` |
| `export`／`import` | 加密打包／還原離線保存的檔案 | `src/verbs/portable.rs`，密碼用 `inquire::Password` |
| `remove` | 刪除 job 的設定與密碼檔 | `src/verbs/run.rs` 的 `remove`，用 `confirm()` 問 |
| `list` | 列出 job | 總覽頁已經涵蓋 |

GUI 本來就直接連結 `rustic_helper` 函式庫，不呼叫 CLI 執行檔（第一階段設計 §4）。所以這一階段的工作是
**把上面這些動詞的「問答」和「做事」拆開，讓函式庫只收參數、把結果交給 `Reporter` 或回傳結構化資料**，
GUI 再用表單和畫面取代問答。這和第一階段把 `backup`、`verify` 改成 `Reporter` 的做法相同。

另外 job 頁的概況區塊底下現在寫著「設定的修改將於第二階段提供。」（`gui/src/ui/job.rs` 的 `settings_section`），
這一階段要兌現。

## 2. 目標、非目標、反目標

**目標**
- 從 GUI 建立新 job，一路走到第一次備份完成，過程不需要開終端機。
- job 頁可以檢查設定、修改設定、離線保存（export）、移除 job。
- 總覽頁可以從加密備份包匯入一個 job（import）。
- 做完之後日常不需要 CLI；CLI 保留（§7）。

**非目標**
- 在 GUI 裡建立 rclone remote（`rclone config` 的 OAuth 流程）。沒有 remote 時，畫面說明要先執行 `rclone config`，
  並提供「重新整理」重新查詢〔我〕。
- 用表單逐欄位編輯 rustic profile 或 helper.toml。兩個檔案都帶大量註解、設計成手改，表單寫回去會丟掉註解
  或需要逐欄位保留格式。改成「用編輯器開啟」加上「重新檢查」〔我〕（§4.2）。
- 自動合併匯入的 rclone.conf。CLI 的 import 刻意不碰使用者現有的 rclone.conf（`portable.rs` 的註解：
  手改的檔案，蓋掉會毀掉其他 remote），GUI 維持同樣的處理〔我〕。
- 刪除遠端 repository 的資料。`remove` 只刪本機設定，跟 CLI 相同。
- 備份試跑（`backup --dry-run`）〔使用者〕。需要時用 CLI。

**反目標：功能都會動，但以下任一發生就算失敗**
- **密碼檔遺失而使用者不知道。** 密碼檔遺失等於 repo 永久打不開（DESIGN.md §4、§13 防護 5）。
  建立 job 的流程、移除 job、export 都圍繞這一點設計。
- **覆寫既有的檔案。** 建立與匯入都不得覆寫既有的 profile、helper.toml、密碼檔，跟 CLI 現在的行為一樣。
- 第一階段的反目標照舊：出錯時畫面沒反應、錯誤看不到或複製不了（第一階段 §3、§6.1）。

## 3. 函式庫的改動

原則：每個動詞拆成「收參數、做事、回報」的函式，`inquire` 與 `println!` 只留在 CLI 的外殼。
CLI 的輸出內容維持不變〔我〕，這樣每一步都能單獨合併，不必一次做完。

| 動詞 | 拆出來的函式庫介面（名稱留給實作者） | 說明 |
|---|---|---|
| `new` | `create_job(layout, NewJob) -> Result<Created>` | `NewJob` 有模板、名稱、來源、remote、repo 路徑、兩個排程。驗證、渲染、檢查不覆寫、寫檔都在裡面。`pick_backup_schedule` 的「撞到既有時間就往後推一小時」改成一個回傳建議時間的函式，GUI 用它當預設值 |
| `init` | `init_with(layout, name, reporter, cancel)` | 照 `backup_with` 的形狀。結尾那段「現在就執行 `rustic-helper export`」的提示改由呼叫端決定要不要說 |
| `seed` | `seed_with(layout, name, max_attempts, reporter, cancel)` | `sleep_with_notice` 目前是 `std::thread::sleep`，最長 6 小時，**必須改成可被 `Cancel` 中斷的等待**，否則 GUI 的「中止」要等 6 小時才生效 |
| `doctor` | `check_job(layout, name) -> Vec<Check>` | 每一項是 `Ok`、`Problem(String)`、`Note(String)`（目前印成 ✔、✘、· 的三種）。會呼叫 rclone 與 rustic，要在背景執行 |
| `export` | `export_to(layout, name, dir, passphrase) -> Result<PathBuf>` | 打包前的完整性檢查與成員清單分出一個 `export_plan(layout, name)`，GUI 用它顯示「將打包」清單和密碼警告 |
| `import` | `import_from(layout, file, passphrase) -> Result<Imported>` | `Imported` 列出已還原、沿用既有、備份包裡缺少的檔案，以及 rclone 暫存檔的位置。密碼錯誤要能和其他錯誤分開，GUI 才能讓使用者重輸 |
| `remove` | `remove_job(layout, name)` | 不問、不印；確認由呼叫端負責 |

另外兩件函式庫的事：
- **記錄 export。** 成功 export 後在 job 的狀態裡記下時間（例如 `Status` 多一個 `export` 項）〔我〕，
  GUI 用它判斷「密碼檔還沒離線保存」（§4.3）。以下兩種情況也算已離線保存，記下時間但標明來源〔我〕：
  - `import_from` 成功：那個備份包本身就是離線保存的副本。
  - 使用者在 job 頁按「我已經離線保存過」：給以前用 CLI export、沒有紀錄的 job 用，按之前要確認。
- **排程等首次上傳開始後才接手。** 常駐排程目前只看密碼檔在不在（`gui/src/ui/scheduler.rs` 的 `initialized`）。
  改成還要有過 seed 或 backup 的紀錄（歷程裡有 `Seed`／`Backup`，或 `status.toml` 有 `last.seed`／`last.backup`，
  後者是為了歷程開始之前就備份過的 job）〔我〕。理由：init 和 seed 之間隔著離線保存，而且可以「稍後再做」，
  這段期間排程不應該用沒有配額重試的一般 backup 偷跑首次全量上傳。代價：使用者不按「開始首次上傳」就永遠不會自動備份，
  所以 job 頁要醒目顯示這個按鈕（§4.2），總覽頁的 job 名稱旁也顯示提醒。
  「沿用既有 repo」在唯讀確認失敗時，撤回剛複製進來的密碼檔，讓 job 回到未 init 的狀態〔我〕。
- **模板裡指向 CLI 的文字要改寫。** 模板的註解有 `rustic-helper doctor --job …`、
  「改完要重跑 `rustic-helper schedule`」（這個指令已在常駐排程時移除，現在就是錯的）等句子，
  要改成 GUI 的說法。`every_template_renders_into_files_the_tool_accepts` 這類測試照舊要過。

## 4. GUI

### 4.1 新增 job（精靈）

入口：總覽頁的「新增 job」按鈕。新增一個 `Screen`，一頁一步，可以返回上一步〔我〕。

1. **選模板**：列出 `TEMPLATES`，顯示 `Template::description()`。
2. **基本資料**：
   - 名稱：即時檢查 `validate_name` 與是否已存在。
   - 來源：可新增多列，每列可輸入或用資料夾選擇器挑。來源不存在時顯示警告但允許保留，跟 CLI 的行為一樣。
   - rclone remote（只有 `needs_remote()` 的模板）：下拉選單列出 `rclone_remotes(None)` 的結果；
     查不到時顯示說明加「重新整理」。
   - repo 路徑：預設值跟 CLI 相同（本機 `E:\rustic\<名稱>`，雲端 `rustic/<名稱>`），本機時即時跑 `check_repository`。
   - 「建立新的 repository」或「沿用既有的 repository」二選一（影響第 5 步）。
3. **排程**：備份與維護各一組，頻率（每天／每 N 天／每週／每月）加時間，預設值和 CLI 相同
   （備份每天，時間錯開既有 job；維護每週日 04:00）。
4. **確認並建立檔案**：顯示會寫出的兩個檔案路徑，按「建立」才寫入。建立後立刻在背景跑 §3 的 `check_job`，
   顯示檢查清單。有問題時提供「用編輯器開啟」與「重新檢查」。這一步之前沒有寫入任何檔案。
5. **repository**：
   - 建立新的：按「建立 repository」執行 `init`，進度與輸出用第一階段既有的操作框架顯示。
   - 沿用既有：選擇原本的密碼檔，複製到 job 的密碼檔位置（目標已存在則拒絕），然後執行一個唯讀的 rustic 指令
     確認打得開 repo〔我〕（用哪個指令留給實作者，條件是不寫入 repo）。
6. **離線保存**：就是 §4.3 的 export，放在 seed 之前〔我〕。理由：seed 可能跑好幾天，密碼檔在這段期間只存在一份。
   可以「稍後再做」，但 job 頁會一直顯示提醒（§4.3）。
7. **首次上傳**：按「開始首次上傳」執行 `seed`（重試上限沿用 CLI 預設 20），之後回到 job 頁；
   seed 在背景跑，跟其他操作一樣可以中止。

精靈在第 4 步之後離開（返回總覽或關掉視窗），job 已經存在，之後的步驟從 job 頁接著做（§4.2）。
精靈本身不保存進度〔我〕。

### 4.2 job 頁

在現有的操作列與概況區塊上增加：

- **未完成的設定步驟**：job 還沒 init（沒有密碼檔）時顯示「建立 repository」／「沿用既有 repository」；
  init 過但從未成功備份或 seed 時顯示「開始首次上傳」。這兩個按鈕和精靈第 5、7 步是同一個動作。
- **檢查設定**：執行 `check_job`，顯示清單。
- **修改設定**：「用編輯器開啟 rustic profile」、「用編輯器開啟 helper.toml」，用系統預設程式開啟
  （已有 `gui/src/ui/mod.rs` 的開啟檔案函式）。下方說明「存檔後按『檢查設定』」。取代現在「設定的修改將於第二階段提供。」那一行。
  排程的變更照現有機制，常駐排程每次 tick 會重新讀 helper.toml。
- **離線保存**（§4.3）與**移除 job**（§4.4）。

### 4.3 離線保存（export）

- 先用 `export_plan` 顯示「將打包」清單與警告（含 repo 密碼，雲端 job 另含 rclone 的 OAuth token）。
- 選擇目的資料夾。目的地落在這個 job 的本機 repository 路徑底下時拒絕〔我〕（CLI 只有文字警告）。
- 輸入兩次備份包密碼，遮罩顯示；不可為空；說明「這個密碼不會存在任何地方，忘了就解不開」。
- 成功後顯示檔案路徑與「開啟所在資料夾」。
- job 頁顯示「上次離線保存：<時間>」；已 init 但從沒成功 export 過時，job 頁和總覽頁的 job 名稱旁顯示提醒
  （總覽頁沿用現有的 ⚠ 圖示樣式，提示文字說明原因）〔我〕。

### 4.4 移除 job

- 有操作正在執行時不能移除。
- 確認對話框列出會刪掉的路徑（job 目錄含密碼檔與快取、rustic profile），說明遠端資料不會動、
  密碼檔一起消失之後再也打不開那個 repo。
- 從沒成功 export 過時，警告要更醒目。
- 要輸入 job 名稱才能按「移除」〔我〕。
- 移除後回到總覽頁。

### 4.5 匯入（import）

入口：總覽頁的「匯入」按鈕。
- 選擇 `.tar.age` 檔 → 輸入密碼。密碼錯誤時留在同一步讓使用者重輸。
- 成功後列出結果（已還原、沿用既有、備份包缺少的檔案）。有 rclone 設定時，照 CLI 的訊息說明
  暫存檔的位置與要合併進哪一份 rclone.conf，並提供「開啟所在資料夾」。
- 最後自動跑一次 `check_job`。

## 5. 錯誤與邊界

- 所有失敗都用現有的錯誤框顯示（可選取、可複製，第一行是白話）。
- 長時間的動作（init、seed、doctor、export 的 scrypt 加密、import 的解密）都在背景執行，不卡 UI。
- 精靈第 4 步的寫檔失敗（例如權限）不得留下半套檔案：只寫出一個時要清掉它，或明確告訴使用者留下了哪個〔我〕。
- 同一個 job 名稱，精靈開著時又從另一處被建立（例如 CLI 或匯入）：以「建立時不覆寫」為最後防線，跟現在的 `new` 一樣。

## 6. 測試

函式庫：
- `create_job`：每份模板產出的檔案通過 `Profile::parse`、`Job::parse`；目標已存在時拒絕且不寫任何檔案。
- `check_job`：回傳的項目和現在 `doctor` 印出的項目一一對應（同樣的輸入，問題數相同）。
- `seed_with`：等待期間 `Cancel` 生效時立刻返回（不用等滿 6 小時）。
- `import_from`：密碼錯誤回傳可辨識的錯誤；目標已存在時拒絕；`export_to` 與 `import_from` round-trip。
- 建議備份時間：既有 job 佔用 02:00、03:00 時建議 04:00。

GUI：表單驗證（名稱、時間、每 N 天的範圍）放在不依賴 gpui 的 model 層測試，照第一階段 `gui/src/model/` 的做法。

## 7. CLI 的去留

CLI 保留〔使用者〕。CLI 的動詞改成呼叫 §3 拆出來的函式，問答與輸出照舊；GUI 做得到的事 CLI 也做得到，
兩邊共用同一份實作。

## 8. 實作順序〔我〕

1. 函式庫拆分（§3），CLI 行為不變。
2. job 頁：檢查設定、修改設定、離線保存、移除。
3. 新增 job 精靈（含 init、沿用既有 repo、seed）。
4. 匯入。

## 9. 留給實作者

- 函式與型別的名稱、`Check` 的確切形狀。
- 精靈的版面細節；沿用現有元件與主題 token，深色模式要能用。
- 沿用既有 repo 時用來確認打得開的唯讀 rustic 指令。
- 遮罩密碼輸入與檔案選擇器的做法：先查 gpui-component 0.9 的 Input 是否支援遮罩，以及 gpui 的
  `prompt_for_paths`／`prompt_for_new_path`（`restore.rs` 已用過前者）。
