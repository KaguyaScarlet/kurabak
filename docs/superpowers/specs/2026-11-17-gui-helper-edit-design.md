# rustic-helper GUI：在 GUI 裡修改 helper.toml

日期：2026-11-17
前一份：`2026-11-13-gui-phase2-design.md`（建立與管理 job）

標記：〔使用者〕是使用者說的；〔我〕是我的判斷，可以推翻。

---

## 1. 為什麼要做

使用者想在 GUI 裡修改 job 的參數，不必打開編輯器改 `helper.toml`〔使用者〕。

第二階段設計 §2 把「用表單逐欄位編輯 helper.toml」列為非目標，理由是檔案帶大量註解、設計成手改，
表單寫回會丟掉註解。這個理由已經不成立：`1a3ae21` 在函式庫加了保留格式的寫回 API
（`src/job.rs` 的 `Job::apply_edit`、`JobFile`、`JobEdit`），只改值不同的 key，其餘原文一字不動。
本文推翻第二階段的這一條非目標，只限 `helper.toml`；rustic profile 維持「用編輯器開啟」。

檔案格式維持 TOML〔使用者同意〕：與 rustic profile 同格式、可寫註解、`deny_unknown_fields` 擋打錯的 key
（DESIGN.md 決策 8）。

## 2. 目標、非目標、反目標

**目標**
- job 頁可以修改備份排程、維護排程、`[prune].max-unused`〔使用者〕。
- 建立 job 的精靈可以填 `[init]` 的四個參數與 max-unused〔使用者〕。
- 存檔後排程器立即套用新排程，job 頁的「下次備份／下次維護」跟著更新。

**非目標**
- 在 job 頁修改 `[init]`。job 建立之後一律唯讀，不論 repository 是否已 init 成功〔使用者〕。
  理由：init 參數只在建立 repository 時生效，已 init 的 repo 改了沒有作用（模板註解）。
- 在 GUI 裡編輯 rustic profile（來源、repository、保留策略、頻寬上限）。
- CLI 的 `new` wizard 加問 `[init]`／max-unused。CLI 照舊用模板預設〔我〕。
- job 頁改備份時刻時檢查是否與其他 job 撞時間。精靈的 `suggest_backup_time` 維持只在建立時使用〔我〕。

**反目標**（技術上能動，但發生了就算失敗）
- 存檔後 helper.toml 的註解、空行、引號或手寫的排程寫法被改掉（值沒變的部分）。
- GUI 存檔蓋掉使用者同時在編輯器裡做的修改。
- 不合法的值被寫進檔案，等到排程時才發現 helper.toml 讀不進來。

## 3. 現況（實作者需要知道的）

- job 頁「概況」區塊：`gui/src/ui/job.rs` 的 `overview_section`，以 `Self::kv(標籤, 元素)` 一列一列排。
  「備份排程」「維護排程」目前顯示 `schedule_text(raw)`，helper.toml 讀不到時顯示紅字「無法讀取 helper.toml」。
  區塊底部 `config_footer` 有「用編輯器開啟 rustic profile／helper.toml」連結與「檢查設定」。
- 精靈：`gui/src/ui/wizard.rs`。排程步驟（`Step::Schedule`）用 `ScheduleInputs`（頻率下拉、每 n 天、
  星期勾選、每月幾號、時刻），表單模型是 `gui/src/model/wizard.rs` 的 `ScheduleForm`
  （`from_schedule`／`to_schedule`，錯誤是 `String`）。
- 精靈建立檔案：`gui/src/model/wizard.rs` 的 `new_job` 組出 `rustic_helper::verbs::new::NewJob`，
  交給 `create_job` 渲染模板、驗證、寫檔。
- 各模板的 `[init]` 預設不同（例如 gdrive-media 是 `chunk-size = '2MiB'`，local 是 `chunk-size = '1MiB'`、
  `compression = 6`），寫在 `templates/<名稱>/helper.toml`，帶說明註解。
- 排程器每 30 秒（`scheduler::TICK`）重讀所有 helper.toml；`scheduler::refresh(cx)` 可要求立即重讀。
  到期判斷在 `gui/src/model/autorun.rs`：`base_time` 取該類任務最近一次開始的時間，`decide`／`first_slot`
  從 base 之後找第一個「不早於 now 減 2 小時寬限」的排程時刻，該時刻 ≤ now 就到期。
  因此把排程改成「剛過去不到 2 小時的時刻」時，下一個 tick 會立刻起跑（§4.4 改掉這點）。
- max-unused 由 rustic 解析（rustic_core 0.13 `commands/prune.rs` 的 `LimitOption::from_str`）：
  結尾 `%` 是整數百分比、字面 `unlimited`，其餘交給 `bytesize::ByteSize::from_str`（bytesize 2.x）。
  `Job::validate` 目前只檢查百分比。

## 4. 設計

### 4.1 job 頁：概況就地編輯〔使用者選 A〕

使用者在三個草圖（概況就地編輯／獨立設定區塊／對話框）中選了就地編輯。

- 概況區塊標題列右側放「編輯排程」按鈕。
- 按下後進入編輯模式：
  - 「備份排程」「維護排程」兩列換成與精靈相同的排程輸入元件，初值取自目前的 helper.toml。
  - 在維護排程之後多一列「max-unused」：文字框，初值為目前的值（沒寫時是預設 `20%`），
    旁邊提示「例如 20%、100GiB 或 unlimited」〔我〕。不可為空〔我〕。
  - 多一列「init 參數」，唯讀：列出檔案裡有寫的 key 與值（例如 `chunk-size 2MiB、compression 6`），
    一項都沒寫時顯示「全部使用 rustic 預設」〔我〕。
  - 區塊下方出現「儲存」「取消」。其他列（上次成功備份、下次備份、來源、repository……）照舊唯讀顯示。
- 非編輯模式下概況維持現狀；「init 參數」那列只在編輯模式出現〔我〕（概況已經很長）。
- 驗證：與精靈相同，欄位錯誤顯示在該欄旁、「儲存」停用。max-unused 用 §4.5 的函式庫檢查即時驗證〔我〕；
  按「儲存」後 `Job::apply_edit` 再跑一次 `Job::parse`，此時的錯誤顯示於按鈕旁。
- helper.toml 讀不到或解析失敗時，「編輯排程」停用，tooltip 說明「helper.toml 有問題，請用編輯器修正」〔我〕。
- 「用編輯器開啟 helper.toml」連結保留。

### 4.2 存檔

- 進入編輯模式時用 `JobFile::load` 讀檔，保留這個 `JobFile` 直到儲存或取消。
- 「儲存」：組 `JobEdit`（`backup`、`maintain`、`max_unused`；`init` 一律 `None`），呼叫 `JobFile::save`。
  檔案 I/O 放背景執行，與 job 頁其他讀檔相同。
- 成功：離開編輯模式，呼叫 `scheduler::refresh(cx)` 並重新載入 job 頁，「下次備份／下次維護」立即更新，
  而且新排程不會因為存檔而立刻起跑（§4.4）。
- 錯誤是 `ChangedOnDisk`：保持編輯模式，在按鈕旁顯示「helper.toml 在你編輯時被改過」與「重新載入」按鈕。
  按「重新載入」丟掉 GUI 裡未儲存的修改，用磁碟上的新內容重新填欄位〔我〕。
- 其他錯誤：保持編輯模式，錯誤全文顯示在按鈕旁。
- 備份或維護執行中時照樣可以編輯、儲存〔我〕；新排程依 §4.4 從存檔之後的時刻起算。
- 「取消」：丟掉修改、離開編輯模式，不讀寫檔案。
- 離開 job 頁（切到別的畫面）時，未儲存的修改直接丟棄，不跳確認〔我〕。

### 4.3 精靈：建立時可填 `[init]` 與 max-unused〔使用者〕

- 排程步驟下方加一個預設收合的「進階」區〔我〕，展開後有：
  chunk-size、pack-size、pack-growfactor、compression、max-unused 五個文字框。
- 初值取自所選模板的 helper.toml（解析渲染後的模板文字），沒寫的 key 留空、placeholder 顯示「rustic 預設」。
  使用者回到「選模板」換模板時，**尚未被使用者改過**的欄位跟著換成新模板的值〔我〕。
- 每個欄位旁一句簡短說明，內容取自模板註解的重點（例如 chunk-size：「切塊大小，影響去重效果與索引大小」），
  區塊頂端一句警告：「這些參數建立 repository 後就不能改。」〔我〕
- 四個 init 欄位：留空 = 從檔案移除該 key、交給 rustic 預設。pack-growfactor、compression 必須是整數；
  compression 範圍由 `Job::parse` 檢查（-7..=22）。
- max-unused 不可留空，初值是模板的值（模板沒寫時 `20%`），驗證同 §4.5〔我〕。
  `NewJob.max_unused` 因此是 `String` 而不是 `Option`。
- 進階區說明裡加一句：「在後面的步驟選擇沿用既有 repository 時，不會用到這些 init 參數。」
  除此之外不另外處理沿用的情況（不清掉 `[init]`、job 頁的唯讀列也照檔案列出）〔我〕。
- 「確認並建立檔案」步驟的摘要列出有填的進階值。
- 實作方式〔我〕：`NewJob` 加 `init: InitParams` 與 `max_unused: String`，
  `create_job` 在渲染模板之後、寫檔之前用 `Job::apply_edit` 套上去。這樣寫出的檔案保留模板的說明註解，
  並經過同一道 `Job::parse`。CLI 的 `new` 傳模板原值（等於不改）。

### 4.4 排程器：改過排程後，從存檔之後的時刻起算〔使用者〕

使用者決定：存檔後不補跑「剛過去、還在寬限內」的時刻，新排程只從存檔之後的時刻開始算。

- 做法〔我〕：base 仍是 `base_time(...)`，另取 `not_before = min(helper.toml 的修改時間, now)`
  傳給 `decide`／`first_slot`，不晚於 `not_before` 的時刻略過。這樣「每 N 天」的週期仍從上次執行算起，
  不會因為任何存檔（例如只改 max-unused）而重新起算。先前被擋下而等待中的時刻（`pending`）
  不晚於 `not_before` 時也一併清掉（`p <= not_before || base >= p`）。
- 用檔案修改時間而不是「GUI 存檔」事件〔我〕：用編輯器改 helper.toml 也適用同一規則，行為一致，
  也不需要另存狀態。`JobFile::save` 在內容沒變時不寫檔，所以「按了儲存但沒改」不會推遲排程。
- 副作用（可接受〔我〕）：匯入或複製 job 會讓 helper.toml 的修改時間是當下，第一次排程同樣從那之後起算。
- 讀不到修改時間時退回原本的 base。修改時間轉成本機時間，與歷程的 `started` 同一個時區基準。
- job 頁與總覽的「下次備份／下次維護」取自排程器的 slot，會自動反映這個規則。

### 4.5 函式庫：max-unused 完整驗證〔我〕

- `Job::validate` 依 rustic 的規則檢查 max-unused：結尾 `%` → 整數百分比（現有檢查）；`unlimited`；
  其餘用 `bytesize::ByteSize::from_str` 解析，失敗就報錯並提示「例如 '20%'、'100GiB' 或 'unlimited'」。
  函式庫加 `bytesize` 依賴，版本對齊 rustic_core 用的 2.x。
- 公開一個只驗 max-unused 的函式給 GUI 即時驗證用，與 `Job::validate` 共用同一份邏輯。
- 測試：一組合法與不合法的寫法，同時餵給本函式與 rustic 的 `LimitOption::from_str`（dev-dependency 已有
  rustic-rs，若拿不到 `LimitOption` 就只比對 bytesize），兩邊結論必須一致。

## 5. 測試

- 函式庫：`create_job` 帶 `[init]`／max-unused 時，寫出的 helper.toml 讀回來是那些值，且模板註解仍在；
  帶不合法的值時不寫任何檔案。
- 排程規則（`autorun` 的純函式測試）：上次備份昨天 02:00、10:00 把排程改成每天 09:00、now 10:30 → 不到期，
  下一次是明天 09:00；沒改檔時同樣情況照舊到期（現有寬限行為不變）；早於修改時間的 pending 被清掉。
- GUI 模型層（不需要視窗）：
  - 編輯表單從 `Job` 建立初值、轉回 `JobEdit` 的往返；值沒動時 `JobEdit` 不造成檔案變更。
  - 精靈進階欄位：模板初值、換模板時只更新沒被改過的欄位、留空轉成 `None`、非整數報錯。
- 畫面行為（編輯模式切換、`ChangedOnDisk` 的重新載入）依現有慣例手動驗收；Windows 上確認存檔後
  排程器套用新排程、「下次備份」更新。

## 6. 留給實作者決定

- 編輯模式的狀態放在 `JobView` 本身或另開一個 entity。
- `ScheduleInputs` 要搬到共用模組（例如 `gui/src/ui/` 底下）給精靈與 job 頁共用，或用其他方式重用。
- 「進階」區的收合元件與排版細節。
- init 參數唯讀列的確切字樣。
