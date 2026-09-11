# rustic-helper

由單一 `job.toml` 描述檔驅動的 rustic 備份工作管理工具。設計決策與其理由記在
[DESIGN.md](DESIGN.md)，這份只講怎麼建置、測試與跑起來。

```
rustic-helper new --job d-drive      # 互動 wizard，產生 job.toml（不動遠端）
rustic-helper apply --job d-drive    # 產生 rustic 設定檔與排除清單，顯示 diff
rustic-helper init  --job d-drive    # 建立 repository
rustic-helper seed  --job d-drive    # 首次全量上傳，帶重試迴圈
rustic-helper backup --job d-drive   # 增量備份（排程用）
rustic-helper doctor                 # 檢查所有 job
```

`rustic-helper --help` 有完整的動詞清單。

## 建置

```
cargo build --release
```

交付形式是單一執行檔：模板與排除清單庫都以 `include_str!` 編進 exe，複製
`target/release/rustic-helper.exe` 到 `C:\rustic\bin\` 就是全部的安裝步驟。

## 測試

```
cargo test
```

`tests/templates.rs` 會把每份模板產生的設定檔餵給 rustic 自己的
`RusticConfig` 反序列化一次。欄位名打錯、巢狀層級放錯、型別不符都在這一步爆掉
（DESIGN.md §14）。`rustic-rs` 只是 dev-dependency，出貨的 exe 不帶它。

## 在非 Windows 平台開發

工具的目標平台是 Windows，但核心邏輯（描述檔驗證、產生器、排程 XML、ACL 參數）
不依賴平台，在 macOS 與 Linux 上都測得了。兩個環境變數讓測試不必真的寫進
`C:\rustic`：

| 環境變數 | 覆寫 |
|---|---|
| `RUSTIC_HELPER_ROOT` | 工作根目錄（預設 `C:\rustic`） |
| `RUSTIC_HELPER_RUSTIC_CONFIG_DIR` | rustic 設定檔目錄（預設與 rustic 自己的第一順位搜尋目錄相同） |
| `RUSTIC_HELPER_RUSTIC_EXE` | rustic 執行檔位置（預設走 PATH） |

Windows 專屬的部分（工作排程的 COM 呼叫、`icacls`）要靠交叉編譯檢查：

```
rustup target add x86_64-pc-windows-msvc
cargo check --target x86_64-pc-windows-msvc --lib --bins
```

`--all-targets` 在非 Windows 主機上會失敗，因為 dev-dependency 傳遞依賴的 `ring`
需要 C 工具鏈才能為 Windows 目標建置。出貨的 exe 不含它，`--lib --bins` 通過就夠。

## 尚未實測的部分

DESIGN.md §3.7 列的排程 logon type 需要在 Windows 上實測。`schedule` 預設用
`InteractiveToken`（免密碼，但使用者未登入時不備份）；要試 S4U 就加 `--logon s4u`，
註冊後跑一輪完整備份確認 rclone 不需要使用者的網路憑證。
