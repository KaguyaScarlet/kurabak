# 任務 log：一個任務一個檔（已決定，尚未實作）

2026-11-09 決定採用方案 A，每個 job 保留最近 50 個任務 log。

## 現況的問題

- `jobs/<job>/logs/rustic.log`（profile 的 `log-file`）：所有執行混在同一檔，無限增長。
- `jobs/<job>/state/<verb>-<時間>.log`：一次 rustic 呼叫一個檔。維護拆成 forget/prune/check 三檔，
  verify 每個 dump 一檔，GUI 的 snapshots/ls/repoinfo 查詢也各一檔；任務結束才寫入；
  沒有 rustic-helper 自己的訊息（rustic 啟動前的失敗、verify 逐檔結果）；沒有清理。

## 方案 A

- 位置：`jobs/<job>/logs/<任務>-<YYYYMMDD-HHMMSS>.log`，任務為 backup、maintain、verify、seed、init。
- 任務開始就建立，逐行即時寫入，每行加時間戳。內容：
  rustic-helper 的訊息（開始、事前檢查、步驟標題、verify 逐檔結果、最終成敗與原因）
  ＋任務內每次 rustic 呼叫的輸出（含 rclone）＋ summary。
- `--json-progress` 的 status 行不寫入（給 GUI 進度條用，每秒一行是雜訊）。
- `status.toml` 的 `log` 指向任務 log；GUI 的「詳細」「看 log」打開同一份。
- GUI 的查詢（快照列表、ls、用量）成功不寫 log，失敗才寫一檔。
- 清理：每個 job 只保留最近 50 個任務 log。
- 相容：既有紀錄指向的 `state/*.log` 照樣讀得到，不搬檔。
- `rustic.log`：新 job 的模板拿掉 `log-file`；既有 job 的 profile 不自動改，由 `doctor` 提醒。
