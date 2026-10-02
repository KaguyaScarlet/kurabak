# rustic-helper

這是一個圍繞 rustic 自己的 profile 運作的備份工作管理工具。每個 job 由兩個手改的檔案組成：

- **rustic profile**（`%APPDATA%\rustic\config\<job>.toml`）：來源、排除清單、保留策略、後端參數。它就是 rustic 原生的設定檔，改完直接生效，`rustic -P <job> snapshots` 也可以直接用。
- **`helper.toml`**（`%LOCALAPPDATA%\rustic-helper\data\jobs\<job>\helper.toml`）：放 rustic 不管的東西，也就是排程與 init 參數。同目錄下還有 repo 密碼、cache 與 log。

`rustic-helper list` 會印出每個 job 的這兩個路徑。

這個工具補上 rustic 沒有的部分：wizard、首次上傳的重試迴圈、Windows 工作排程、還原演練、加密匯出密碼與設定，以及抓出「rustic 不會報錯、但備份悄悄失效」的手改錯誤。設計決策與理由記在 [DESIGN.md](DESIGN.md)。

## 新增一個 job

```
rustic-helper new --job d-drive      # 互動 wizard：選模板，問來源、目的地、備份時間（不動遠端）
                                     # → 看過兩個檔案的註解，要改就直接改
rustic-helper doctor --job d-drive   # 檢查
rustic-helper init   --job d-drive   # 建立 repository（helper.toml 的 [init] 只在這一步生效）
rustic-helper seed   --job d-drive   # 首次全量上傳，帶重試迴圈
rustic-helper schedule --job d-drive # 註冊備份與維護排程
rustic-helper export --job d-drive --to <離線位置>
```

內建模板有 `gdrive-media`、`gdrive-general`、`local`、`default` 四份。要做出第二個相似的 job，也可以直接複製一份既有的 profile 來改。

## 日常使用

| 指令 | 用途 |
|---|---|
| `backup --job X [--dry-run]` | 增量備份（排程呼叫的就是這個） |
| `maintain --job X` | forget + prune + check |
| `verify --job X [--files 5]` | 還原演練：取回幾個檔案，逐檔比對 SHA256 |
| `list` | 列出所有 job 和最近狀態 |
| `doctor` | 檢查所有 job，見下方 |
| `rustic -P X ...` | 其餘操作直接用 rustic |

`rustic-helper --help` 有完整的動詞清單。

## 手改 profile 時會被擋下的錯誤

以下幾種錯誤 rustic 都不會報錯。`doctor` 全部會檢查，其中幾項在執行對應的指令前也會檢查，不符就拒絕執行：

- `[backup].label` 或 `[forget].filter-labels` 不是 job 名稱：forget 會把保留策略套到別人的快照上，或永遠找不到自己的快照。`maintain` 會拒絕執行。
- 排除清單裡有一行不以 `!` 開頭：整份清單會翻轉成白名單，整顆碟只剩那一行匹配到的檔案會被備份。`backup`、`seed` 會拒絕執行。
- 來源路徑不存在：rustic 只記一行 warning，快照照樣建立，但少了整顆碟。`backup`、`seed` 會拒絕執行。
- 本機 repo 路徑用了正斜線，或是相對路徑。`init` 會拒絕執行。
- `password-file` 指到 job 目錄以外。`init`、`export` 會拒絕執行。

欄位名打錯由 rustic 自己擋（它的設定是 `deny_unknown_fields`），`doctor` 會跑 `rustic show-config` 來抓。

## 建置

不想自己編譯的話，可以到 GitHub Releases 下載 `rustic-helper.exe`（推 `v*` tag 時由 CI 產生），
或到 Actions 頁面下載任一次 main 建置的 artifact。

```
cargo build --release
```

交付形式是單一執行檔：模板與排除清單庫都以 `include_str!` 編進 exe，把
`target/release/rustic-helper.exe` 複製到任意固定位置（例如 `C:\Tools\`）就是全部的安裝步驟。
`schedule` 註冊的是執行當下那個 exe 的路徑，之後搬動 exe 要重跑 `schedule`。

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

## 尚未實測的部分

DESIGN.md §3.7 列出的排程 logon type 需要在 Windows 上實測。`schedule` 預設用
`InteractiveToken`（不用存密碼，但使用者未登入時不會備份）；要試 S4U 就加 `--logon s4u`，
註冊後跑一輪完整備份，確認 rclone 不需要使用者的網路憑證。
