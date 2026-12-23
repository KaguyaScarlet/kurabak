# macOS 支援（第二階段之一）：.app 打包

日期：2026-12-23

標記：〔使用者〕是使用者說的；〔我〕是設計者的判斷，可以推翻；〔實測〕是 2026-12-23 在 macOS 26.5（Apple Silicon）上試過的結果。

## 為什麼

第一階段之後，Kurabak 在 Mac 上可用，但只能從原始碼建置：Release 只有 `kurabak.exe`。
裸執行檔在 Finder 沒有圖示、不能放進「應用程式」，而且每次重新建置，系統都把它當成另一個程式，
「完整磁碟取用權限」要重新授予。

本階段讓 Mac 使用者從 Release 下載 `Kurabak.dmg`、拖進「應用程式」就能用。第二階段的其餘項目
（自動更新、失敗通知）都需要 `.app`，所以先做打包〔使用者〕。

## 目標

- 每次發佈新版，Release 同時附上 `kurabak.exe` 與 `Kurabak.dmg`。
- 開啟 DMG 後可將 Kurabak 拖進「應用程式」；Finder 與 Dock 顯示 Kurabak 的圖示與名稱。
- 更新版本後，已授予的「完整磁碟取用權限」仍然有效。
- 在背景執行（沒有視窗）時只出現選單列圖示，不出現 Dock 圖示。
- 本機以一個指令即可產生與 CI 相同形式的 DMG。

## 非目標

- Developer ID 簽章與公證。沿用第一階段的決定〔使用者〕；日後改用的影響見「簽章」。
- 自動更新、失敗通知（第二階段的後續項目）。
- Intel Mac、universal binary〔使用者：只支援 Apple Silicon〕。
- Homebrew cask、App Store、沙盒化。
- 以 `SMAppService` 取代 LaunchAgent。

## 反目標（做了反而算失敗）

- 簽章身分在沒有察覺的情況下改變，使所有使用者的授權失效。
- Windows 的發佈內容、檔名或更新流程改變：已安裝的 Windows 版靠 `kurabak.exe` 與 `kurabak.exe.sha256`
  這兩個檔名更新。
- 登入時啟動登記到暫時路徑，下次登入時程式沒有啟動，而畫面上顯示已開啟。

## 打包工具

採用 **cargo-bundle 0.12.0**〔我〕。

| 選項 | 評估 |
|---|---|
| **cargo-bundle** | Zed 用的是它的分支。設定寫在 `Cargo.toml`，產生 `.app` 與含「應用程式」捷徑的 DMG，圖示可直接用 SVG，內建簽章。2026-09 仍有新版 |
| cargo-packager | 功能相近，另有更新器。上次發佈是 2025-11 |
| 自行撰寫腳本 | 不需要工具，但 Info.plist、`.icns`、DMG 版面都要自己維護 |

〔實測〕以現有執行檔打包：`.app`、完整尺寸的 `.icns`（由 `gui/assets/icon.svg` 產生）、DMG 皆正常，
從 LaunchServices 啟動後視窗正常。

`gui/Cargo.toml` 的設定：

| 欄位 | 值 |
|---|---|
| `package.description` | 與根目錄 `Cargo.toml` 相同（cargo-bundle 必填） |
| `name` | `Kurabak` |
| `identifier` | `io.github.kaguyascarlet.kurabak`，與 LaunchAgent 的標籤相同 |
| `icon` | `gui/assets/icon.svg` |
| `category` | `public.app-category.utilities` |
| `osx.minimum_system_version` | `11.0`，即執行檔目前的 `LC_BUILD_VERSION` minos〔實測〕 |
| `osx.info_plist_exts` | 一個片段檔，內容為 `CFBundleLocalizations` = `zh-Hant` |
| `apple_signing_p12`、`apple_signing_password_env` | 見下節 |

`CFBundleLocalizations` 是因為 cargo-bundle 將開發語言固定寫成 English；沒有它，檔案選擇視窗等系統介面
可能以英文顯示。

路徑相對於執行 `cargo bundle` 的目錄，所以固定從 repo 根目錄執行。圖示或 plist 片段找不到時，cargo-bundle
不報錯而直接略過〔實測〕，打包腳本須自行檢查兩者都在產出中。

版本號取自 `gui/Cargo.toml`，不另外維護。

## 簽章

**以一張固定的自簽憑證簽章**〔我〕。不需要 Apple 帳號，也不花錢。

| 做法 | 系統辨識程式的依據 | 更新後的授權 | 首次開啟 |
|---|---|---|---|
| 不簽 | — | — | `.app` 驗證失敗〔實測〕 |
| ad-hoc | 該次建置的雜湊〔實測〕 | 每版都要重新授予 | 須手動允許 |
| **自簽憑證** | identifier＋憑證〔實測：兩個不同的執行檔得到相同結果〕 | 應可保留（待驗收） | 須手動允許 |
| Developer ID＋公證 | identifier＋開發者團隊 | 保留 | 直接開啟；每年 99 美元 |

Kurabak 是備份工具，完整磁碟取用權限失效的後果是備份悄悄略過檔案，所以授權必須跨版本保留，ad-hoc 不可行。

- cargo-bundle 以 Rust 函式庫直接讀 `.p12` 簽章，不經過鑰匙圈，本機與 CI 做法相同。
- `.p12` 的路徑固定為 `target/signing.p12`，密碼取自環境變數 `KURABAK_SIGNING_PASSWORD`。
- **正式憑證**：有效期 20 年，產生一次，存於 GitHub Actions secrets `MACOS_SIGNING_P12`（base64）與
  `MACOS_SIGNING_PASSWORD`。secret 無法讀回，因此另須在密碼管理器保存一份；遺失就只能換新憑證，
  所有使用者須重新授權一次。
- **本機憑證**：`target/signing.p12` 不存在時，打包腳本自動產生一張只供開發的憑證。
  本機建置與正式版因此是不同的身分，授權互不相通。
- **CI 不得使用自動產生的憑證**：secret 缺少時該 job 失敗。打包後另比對簽章的憑證指紋與寫在 repo 內的
  正式指紋，不符即失敗。
- 日後改用 Developer ID 時身分會改變，使用者須重新授權一次。

## 打包腳本

`script/bundle-mac.sh`：備妥憑證 → `cargo bundle --release --format dmg` → 檢查圖示、`CFBundleLocalizations` 與 `codesign --verify --strict`。
輸出 `target/release/bundle/dmg/Kurabak.dmg`。cargo-bundle 未安裝時停止並顯示安裝指令，不自動安裝。

## CI

`.github/workflows/build.yml` 新增 `build-macos` job（`macos-latest`），與 Windows 的 `build` 一樣每次 push 都執行：

1. 還原快取、安裝指定版本的 cargo-bundle。首次編譯約 3 分鐘〔實測，本機〕，之後取自快取。
2. 將 secret 寫入 `target/signing.p12`，執行打包腳本，比對憑證指紋。
3. 上傳 artifact `kurabak-macos`。

`release` 的 `needs` 加入 `build-macos`，失敗時擋發佈，與 `test-macos` 一致；附件加上 `Kurabak.dmg`。
Windows 的 artifact 名稱與兩個附件不變。

## 程式的改動

### 1. Dock 圖示

〔實測〕目前以 `--background` 啟動時沒有視窗，Dock 仍出現圖示，與 README「只出現選單列圖示」不符。

改為 Dock 圖示跟著主視窗：開啟主視窗時為 `ActivationPolicy::Regular`，關閉後與背景啟動時為 `Accessory`
（gpui 的 `set_activation_policy`）。切換為 `Regular` 之後才呼叫 `activate`，這是 gpui 文件的要求。
還原進行中而擋下關閉時，視窗仍在，不切換。

### 2. 登入時啟動與 App Translocation

從瀏覽器下載的程式若未移至「應用程式」就開啟，macOS 可能從唯讀的隨機路徑執行它
（路徑含 `/AppTranslocation/`）。此時 `current_exe()` 是暫時路徑，寫進 LaunchAgent 後，下次登入就找不到程式。

`autostart` 啟用時若執行檔路徑含 `/AppTranslocation/`，不寫 plist，回傳錯誤：
「請將 Kurabak 移至「應用程式」資料夾後重新開啟」。沿用既有的錯誤顯示：啟動時的失敗顯示於設定頁，
切換開關時立即顯示。停用不受影響。判斷寫成純函式並測試。

### 3. 更新提示

目前在 macOS 按「更新」只得到「此平台不支援自動更新」。Release 有 DMG 之後，在自動更新完成前改為：

- 頁腳「更新」與設定頁「立即更新」在 macOS 上顯示「前往下載」，按下後開啟該版的 Release 頁面。
- 設定頁的「更新後將自動重新啟動。」在 macOS 上改為「請下載 Kurabak.dmg，結束 Kurabak 後取代「應用程式」中的舊版。」。

`start_update` 的下載與替換流程只留給 Windows，「此平台不支援自動更新」刪除。

## 文件

- README：安裝一節加入 Mac 的步驟：下載 DMG → 拖進「應用程式」→ 首次開啟被擋下時，到
  「系統設定 › 隱私權與安全性」按「強制打開」→ 授予完整磁碟取用權限。說明被擋下是因為未經 Apple 公證。
- README 的 macOS 一節：移除「.app 打包」的未支援字樣，加入 `script/bundle-mac.sh` 的用法。
- README 發版一節與 `DESIGN.md`：兩個平台的附件、簽章憑證的保管方式。

## 需要使用者做的事

實作時會產生正式憑證並附上步驟，由使用者執行：

1. 將兩個 secret 加到 GitHub repo。
2. 將 `.p12` 與密碼存入密碼管理器。

## 風險

- **授權能否跨版本保留尚未在實機確認。** 自簽憑證的識別依據已確認穩定，但系統是否據此沿用完整磁碟取用權限，
  只有其他專案的經驗可參考。實作計畫應先驗證這一點，不成立就回頭重新討論簽章方式。
- 從原始碼執行（`cargo run`）且登入時啟動為開啟時，LaunchAgent 會被改寫為 `target/` 下的執行檔；
  重新開啟已安裝的 Kurabak 即恢復。這是既有行為，README 已有提醒。

## 驗收

1. 以瀏覽器從 GitHub 下載 DMG，拖進「應用程式」，依 README 的步驟可以開啟；圖示與名稱正確。
2. 授予完整磁碟取用權限後，以同一張憑證簽章的下一版取代，設定頁仍顯示已授權，且可備份 `~/Documents`。
3. 直接從「下載項目」開啟（未移動）時，登入時啟動不會登記暫時路徑。
4. 登出再登入：選單列出現圖示，Dock 沒有圖示、不開視窗；從選單列開啟視窗後 Dock 出現圖示，關閉後消失。
5. 按 Dock 圖示、再次開啟 Kurabak，都會叫出既有視窗。
6. 「選擇」開啟的檔案選擇視窗為中文。
7. Windows 舊版可正常更新到同一個 Release。
8. CI：缺少 secret 或憑證指紋不符時，`build-macos` 失敗且不發佈。
