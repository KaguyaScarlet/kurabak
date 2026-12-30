# 介面美化 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 所有畫面換上屋瓦標題列與新配色；總覽改為大標、「異常」朱印、清單／卡片切換；任務頁改為同一套語言。

**Architecture:** 判斷（異常原因、大標、按鈕）全部放在 `gui/src/model/`，為不依賴 GPUI 的純函式；畫面只負責繪製。
標題列由 `Shell` 繪製在淡入動畫之外，各畫面以 `title_bar()` 提供內容。總覽依「共用狀態」「清單」「卡片」拆檔。

**Tech Stack:** Rust 2024、gpui-kit 1.1.0（`TitleBar`、`TabBar::segmented`、`ButtonCustomVariant`、`canvas`）、jiff、serde／toml。不新增套件。

**Spec:** `docs/superpowers/specs/2026-12-29-gui-visual-refresh-design.md`（與示意圖不同時以設計文件為準）

## Global Constraints

- 不改備份、排程、讀檔邏輯；`JobRow::abnormal()` 對相同輸入的結果不得改變。
- 畫面文字用書面語、引號「」；文字以設計文件為準，逐字照用。
- 任務順序一律為 `job_names()` 的順序，不隨狀態改變。
- 文字與底色對比至少 4.5，兩套主題都要。
- 1 rem = 20px（`theme.rs` 的 `FONT_SIZE`）。清單在內容寬 1286px 時不得切掉按鈕或縮小格子。
- 註解只寫讀者能驗證的事，不提已不存在的實作；測試 doc 寫「失敗代表什麼」。取代的函式與其測試直接刪除，不留相容層。
- GUI 的一般測試屬性為 `#[::core::prelude::v1::test]`；需要視窗的測試用 `#[gpui_kit::test]`。
- cargo 不在預設 PATH：先 `export PATH="$HOME/.cargo/bin:$PATH"`。每個 task 結束前跑 `cargo fmt --all` 與 `cargo test --workspace`，後者須全部通過。
- 執行 GUI 一律隔離 `HOME`、`CFFIXED_USER_HOME`、`KURABAK_ROOT`、`KURABAK_RUSTIC_CONFIG_DIR` 到暫存目錄，`settings.toml` 含 `autostart = false`；只結束自己啟動的 PID。
- 不 push、不改版本號。commit 訊息用正體中文，結尾加 `Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>`。

## Review Focus

- 提示或任務名稱很長：文字截斷，右側按鈕與 Windows 視窗按鈕仍在視窗內 → Task 2 測試。
- 失敗原因有多行：任務名稱下方只顯示第一行，列高不變 → Task 4 測試。
- 沒有異常，但所有任務都在等待或尚未建立 repository：不顯示大標，不出現空白或錯誤時間 → Task 5 測試。
- 舊版的 `settings.toml` 沒有排法欄位：照常讀取，其他設定不變，排法為清單 → Task 6 測試。
- 維護異常的任務正在備份：按鈕顯示備份進度，不是「立即維護」 → Task 4 測試。

## File Structure

| 檔案 | 責任 |
|---|---|
| `gui/assets/everforest.json` | 兩套主題的色碼 |
| `gui/src/theme.rs` | 載入主題；`Palette`：主題檔沒有欄位的顏色；對比測試 |
| `gui/src/ui/roof.rs`（新） | 屋瓦標題列、屋瓦上的按鈕、菱格紋 |
| `gui/src/ui/seal.rs`（新） | 朱印 |
| `gui/src/model/attention.rs`（新） | 任務的說明（`Note`）、按鈕（`RowActions`）、大標（`Headline`） |
| `gui/src/ui/grid.rs` | 30 天格子：固定寬與撐滿兩種、圖例 |
| `gui/src/ui/overview.rs` → `gui/src/ui/overview/mod.rs` | 總覽的狀態、讀取、大標與切換鈕 |
| `gui/src/ui/overview/list.rs`、`cards.rs`、`parts.rs`（新） | 清單、卡片、兩者共用的說明與按鈕 |
| `gui/src/ui/job.rs` | 任務頁 |

---

## 第 1 批：配色與屋瓦標題列

### Task 1: 新配色與對比測試

**Files:**
- Modify: `gui/assets/everforest.json`、`gui/src/theme.rs`
- Modify: `gui/src/ui/updater.rs`（`solid_button`、`render_footer`）、`gui/src/ui/log_view.rs:227`、`gui/src/ui/overview.rs:151`、`gui/src/ui/job.rs:1308`、`gui/src/ui/ops.rs:572`

**Interfaces:**
- Produces: `theme::Palette { cell_ok, cell_failed, seal, seal_text, roof, roof_text, roof_border, roof_notice, lattice, lattice_line: Hsla }`、`theme::palette(cx: &App) -> Palette`（依 `cx.theme().is_dark()` 取用）、`fn palette_for(dark: bool) -> Palette`

- [ ] **Step 1: 寫失敗的測試**（`theme.rs` 的 `tests`）

`fn resolved(dark: bool) -> Theme`：`Theme::default()` 後 `apply_config(&Rc::new(config))`，取得含 fallback 的實際顏色。
`fn contrast(fg: Hsla, bg: Hsla, base: Hsla) -> f32`：先把 `bg` 疊在 `base` 上、`fg` 疊在其上，再算 WCAG 對比。

```rust
/// 失敗代表某個主題有文字與底色的組合對比不足 4.5，文字看不清楚。
#[::core::prelude::v1::test]
fn text_contrast_is_at_least_4_5() {
    for dark in [false, true] {
        let (t, p) = (resolved(dark), palette_for(dark));
        let base = t.background;
        let mut pairs = vec![
            ("seal", p.seal_text, p.seal),
            ("roof", p.roof_text, p.roof),
            ("roof notice", p.roof_notice, p.roof),
            ("roof primary", p.roof, p.roof_text),
            ("primary", t.button_primary_foreground, t.button_primary),
            ("primary hover", t.button_primary_foreground, t.button_primary_hover),
            ("danger", t.button_danger_foreground, t.button_danger),
            ("danger hover", t.button_danger_foreground, t.button_danger_hover),
            ("accent", t.accent_foreground, t.accent),
            ("popover", t.popover_foreground, t.popover),
            ("tab", t.tab_foreground, t.tab_bar_segmented),
            ("secondary", t.secondary_foreground, t.secondary),
            ("secondary hover", t.secondary_foreground, t.secondary_hover),
        ];
        for (name, bg) in [
            ("background", t.background), ("muted", t.muted), ("secondary", t.secondary),
            ("list hover", t.list_hover), ("list active", t.list_active),
        ] {
            for fg in [t.foreground, t.muted_foreground, t.success, t.danger, t.warning, t.link] {
                pairs.push((name, fg, bg));
            }
        }
        // 頁腳標籤、執行中按鈕、log 錯誤行：同色淡底上的文字；實心標籤的文字為底色
        for c in [t.blue, t.cyan, t.yellow, t.red] {
            pairs.push(("tint", c, c.opacity(TINT)));
            pairs.push(("solid badge", t.background, c));
        }
        for (name, fg, bg) in pairs {
            let c = contrast(fg, bg, base);
            assert!(c >= 4.5, "dark={dark} {name}: {c:.2}");
        }
    }
}
```

另有 `palette_matches_spec`：`palette_for(false).seal == rgb(0xb83e43).into()`、`palette_for(true).seal == rgb(0xe67e80).into()`，
兩套主題的 `background`、`foreground`、`muted_foreground`、`success`、`danger`、`warning`、`primary`、`link` 等於設計文件的色碼。失敗代表為了對比改掉了設計文件指定的顏色。

- [ ] **Step 2: 確認失敗** — Run: `cargo test -p kurabak theme` — Expected: 編譯失敗（沒有 `Palette`）

- [ ] **Step 3: 實作**

- 主題檔：設計文件「1. 配色」表的全部色碼。`success`／`danger`／`warning` 由 `base.*` 帶出，淺色既有的 `danger.background` 一併改。
  - 淺色：值為 `#5F6D75` 的 `*.foreground` 改 `#3a464c`；`input.border` 同 `border`；`muted.background`、`list.head.background`、`list.even.background`、`tab_bar.background`、`list.hover.background` 用 `#f5f4e6`；`secondary.background` 用 `#f5f4e6`；`tab.foreground` 用 `#66706f`；`base.cyan` 用 `#2f7068`。
  - 深色：`secondary.foreground` 用 `#d3c6aa`；`tab.foreground` 用 `#9aa79d`；`danger.foreground` 用 `#1f262b`；`list.hover.background` 用 `#2E383B`。
  - 兩者加上實心的 `button.danger.*`（底為 `danger`，字為淺色 `#ffffff`、深色 `#1f262b`）。
  - 測試仍不過時，只能調設計文件表中沒有的欄位。`highlight` 不改。
- `theme.rs`：`pub const TINT: f32 = 0.08;`。`Palette` 的值取自設計文件第二張表，菱格線為 `#fefcee` 不透明度 0.75。
- `updater.rs` 頁腳標籤底色、`log_view.rs` 錯誤行底色、`run_button` 填色改用 `TINT`；`solid_button` 的文字改為 `background`，移入不透明度 0.92（函式多收一個 `text: Hsla`，兩個呼叫端都傳主題的 `background`）。
- 「移除任務…」「中止」去掉 `.danger().outline()`。

- [ ] **Step 4: 確認通過** — Run: `cargo test -p kurabak theme` — Expected: PASS
- [ ] **Step 5: Commit** — `git commit -m "介面配色加深文字與狀態色，對比至少 4.5"`

### Task 2: 屋瓦標題列元件

**Files:**
- Create: `gui/src/ui/roof.rs`；Modify: `gui/src/ui/mod.rs`、`gui/Cargo.toml`（`[dev-dependencies]` 加 `gpui-kit = { version = "1.1", features = ["test-support"] }`）

**Interfaces:**
- Consumes: `theme::palette`
- Produces:
  - `roof::HEIGHT: f32 = 3.`、`roof::LATTICE_HEIGHT: f32 = 0.6`（rem）
  - `roof::Roof`（`IntoElement`）：`Roof::new()`、`.left(impl IntoElement)`、`.title(impl Into<SharedString>)`、`.notice(Option<SharedString>)`、`.right(impl IntoElement)`；`left`、`right` 可多次呼叫，依序排列
  - `roof::button(id: impl Into<ElementId>, cx: &App) -> Button`（透明底、細框）、`roof::primary_button(…)`（屋瓦文字色的底、深色字）

- [ ] **Step 1: 寫失敗的測試**（`roof.rs`）

`#[gpui_kit::test] fn long_text_keeps_buttons_inside`：以 `cx.open_window` 開 800×600 的視窗，畫
`Roof::new().left(back).title("很長的任務名稱".repeat(30)).notice(Some("很長的提示".repeat(60).into())).right(button)`，
`button` 加 `debug_selector`；做法照 gpui-component 1.1.0 `src/title_bar.rs` 的 `open()` 測試輔助函式。斷言：

```rust
let b = cx.debug_bounds("roof-right").unwrap();
assert!(b.right() <= px(800.) && b.left() >= px(400.));
```

失敗代表提示或名稱過長時，右側按鈕與 Windows 視窗按鈕被推出視窗。

- [ ] **Step 2: 確認失敗** — Run: `cargo test -p kurabak roof` — Expected: 編譯失敗

- [ ] **Step 3: 實作**

- `TitleBar::new()` 覆寫高度、`bg(roof)`、`text_color(roof_text)`、無下框線；其下接菱格紋。視窗按鈕圖示繼承 `text_color`，不另處理。
- 順序為 left、title（`text_lg`、粗體）、notice（`flex_1`、`roof_notice` 色、移入以 Tooltip 顯示全文）、right。title 與 notice 都可縮小並截斷；沒有 notice 時該處仍撐開。
- `TitleBar` 內層容器為 `flex_shrink_0`，nowrap 文字會撐大它；提示與名稱的固有寬度不得傳到該容器，以 Step 1 的測試為準。
- 菱格紋：`canvas` 以 `PathBuilder::stroke` 畫兩條互相交錯的鋸齒線，週期為高度的 2 倍、線寬為高度的 1/6，並以 content mask 裁在範圍內。每次依實際寬度計算，不拉伸。

- [ ] **Step 4: 確認通過** — Run: `cargo test -p kurabak roof` — Expected: PASS
- [ ] **Step 5: Commit** — `git commit -m "新增屋瓦標題列元件"`

### Task 3: 所有畫面改用屋瓦標題列

**Files:**
- Modify: `gui/src/main.rs`（`Shell::render`）、`gui/src/app.rs`（`open_main_window`、`window_size_to_save`）
- Modify: `gui/src/ui/{overview,job,tasks,settings,restore,export,import,wizard}.rs`

**Interfaces:**
- Consumes: Task 2 的 `Roof`、`button`、`primary_button`
- Produces: 八個 view 各有 `pub fn title_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Roof`；原本的 `top_bar`／`bar` 刪除，各自的 `render` 只畫標題列以下的內容

- [ ] **Step 1: 各畫面改成 `title_bar`**

| 畫面 | left／title | right |
|---|---|---|
| 總覽 | 圖示；「Kurabak」 | 「執行紀錄」（執行中附 ` ⟳N`）、「匯入」、「新增任務」（`primary_button`）、齒輪選單 |
| 任務頁 | 「← 總覽」；任務名稱（Task 10 移除） | 「開啟 log 資料夾」 |
| 其他 | 原本的返回鍵；原本的標題 | 原本的元件 |

返回鍵的停用條件、`notice` 與點擊行為不變。執行紀錄的 `sync_job_select` 移到 `title_bar` 開頭（下拉框在標題列上）；
下拉框外包一層 `background` 底、`foreground` 字的 div，避免繼承屋瓦的淺色字。

- [ ] **Step 2: `Shell::render`**

由上而下：目前畫面的 `title_bar`（以 `view.update(cx, …)` 取得）、`fade_in(id, view)`、頁腳。只有中間會淡入。

- [ ] **Step 3: 視窗選項**

`titlebar` 為 `title: Some("Kurabak")`、`appears_transparent: true`、`traffic_light_position: Some(point(px(16.), px(23.)))`（60px 高、按鈕約 14px，垂直置中），並設 `app_owns_titlebar_drag: true`。`show_error_and_quit` 的視窗不改。

- [ ] **Step 4: 編譯與測試** — Run: `cargo test --workspace` — Expected: 全部通過，`grep -rn "fn top_bar" gui/src` 無結果

- [ ] **Step 5: 實際執行確認（macOS）**

隔離環境啟動 `target/debug/kurabak`，逐一開啟八個畫面並截圖。確認：

- 紅黃綠按鈕垂直置中，不與內容重疊；切換畫面時標題列不動；空白處可拖曳、雙擊縮放；按鈕可按且不會拖動視窗。
- 視窗大小：調整後等 1 秒，記下 `settings.toml` 的 `[window]`，重開三次，數值不得改變。改變時修正 `window_size_to_save`。
- 依實測改寫 `window_size_to_save` 的 doc，只留仍成立且可查證的內容。
- 需要使用者把視窗移到最前面才能截圖時，請使用者操作。

- [ ] **Step 6: Commit** — `git commit -m "所有畫面改用屋瓦標題列"`

---

## 第 2 批：總覽

### Task 4: 任務說明與按鈕的判斷

**Files:**
- Create: `gui/src/model/attention.rs`；Modify: `gui/src/model/mod.rs`、`gui/src/model/overview.rs`；兩個 UI 測試建立 `JobRow` 處（`ui/overview.rs:767`、`ui/job.rs:1507`）

**Interfaces:**
- Produces（`model::overview`）：
  - `pub struct BackupFailure { pub reason: String, pub count: usize, pub task: Option<String> }`
  - `JobRow::latest_failed: bool` 改為 `JobRow::backup_failure: Option<BackupFailure>`
  - `MaintLink` 改名 `RowLink { Task(String), Job }`
  - `pub fn missed_count(days: &[DayInfo], last_success: Option<DateTime>) -> usize`
- Produces（`model::attention`）：
  - `pub enum NoteKind { ReadError, BackupFailed, Missed, MaintFailed, MaintOverdue, BadHistory, NoRepository, NotExported }`，`pub fn bad(self) -> bool`（前五項為真）
  - `pub struct Note { pub kind: NoteKind, pub text: String, pub link: RowLink }`
  - `pub fn notes(row: &JobRow) -> Vec<Note>`（依優先順序，全部列出；`errors` 每項一筆）
  - `pub struct RowActions { pub reason: Option<RowLink>, pub start: TaskKind, pub primary: bool }`
  - `pub fn row_actions(notes: &[Note], abnormal_jobs: usize) -> RowActions`
  - `pub enum RightButton { Start(TaskKind), Running(TaskKind) }`、`pub fn right_button(start: TaskKind, running: Option<TaskKind>) -> RightButton`

- [ ] **Step 1: 寫失敗的測試**（`attention.rs`）

| 測試 | 斷言 |
|---|---|
| `notes_in_priority_order` | 八種狀況同時成立的 `JobRow`，`notes` 的 `kind` 依列舉順序；文字分別為設計文件「任務名稱下方的說明」表的寫法：`遠端拒絕上傳，連續 2 次`、`錯過 3 次排程備份`、`維護失敗：找不到遠端`、`歷程有 2 筆無法解析`、`尚未建立 repository`；逾期另一筆 `已 9 天未執行維護`；已建立但未保存為 `密碼尚未離線保存` |
| `failure_count_is_hidden_when_one` | `count: 1` 時文字只有原因 |
| `note_uses_first_line` | 原因與讀檔錯誤為 `"第一行\n第二行"` 時，文字不含換行與「第二行」 |
| `abnormal_matches_bad_notes` | 逐一只成立一種狀況：`row.abnormal() == notes(&row).iter().any(\|n\| n.kind.bad())`，且前五種為真、後三種為假 |
| `links` | 備份失敗、維護失敗有 id 時為 `RowLink::Task(id)`，沒有時為 `Job`；維護逾期即使有 id 也是 `Job` |
| `maintain_button_only_when_all_bad_notes_are_maintenance` | 只有維護異常 → `start: Maintain`；另有備份失敗 → `Backup`；沒有異常 → `reason: None`、`Backup`、`primary: false` |
| `primary_only_for_single_abnormal_job` | 異常任務數 1 → `true`；2 → `false` |
| `running_backup_wins_over_maintain_button` | `right_button(Maintain, Some(Backup)) == Running(Backup)`；`(Maintain, Some(Maintain)) == Running(Maintain)`；`(Backup, Some(Maintain)) == Start(Backup)` |

`overview.rs`：
- `backup_failure_counts_since_last_success`：成功、失敗、中止、失敗 → `count: 2`，`reason` 與 `task` 為最後一筆；最後一筆成功 → `None`。
- `backup_failure_from_status_only`：歷程為空、`status.toml` 的 backup exit code 1 → `reason: "備份失敗"`、`count: 1`、`task: None`。
- `missed_count` 只數上次成功那天之後的 `Missed`；從未成功時全部計入。

- [ ] **Step 2: 確認失敗** — Run: `cargo test -p kurabak attention` — Expected: 編譯失敗
- [ ] **Step 3: 實作** — `JobRow::abnormal()` 改為由 `notes` 判斷，兩處判斷只留一份；`latest_failed` 函式改為回傳 `Option<BackupFailure>`；既有的 `abnormal` 測試只改建構方式，不改預期值。
- [ ] **Step 4: 確認通過** — Run: `cargo test -p kurabak model` — Expected: PASS
- [ ] **Step 5: Commit** — `git commit -m "異常原因與按鈕改由同一處判斷"`

### Task 5: 大標與「已停止」用字

**Files:**
- Modify: `gui/src/model/attention.rs`、`gui/src/ui/scheduler.rs`（`slot_text`）及其呼叫端（`ui/overview.rs`、`ui/job.rs`、`ui/wizard.rs:1385`）

**Interfaces:**
- Produces:
  - `pub struct Headline { pub caption: String, pub title: String, pub tone: Tone, pub aside: Option<String> }`
  - `pub fn headline(health: Result<(), String>, rows: &[JobRow], next: &[(String, DateTime)], now: DateTime) -> Option<Headline>`；`next` 依清單順序，只含有下次備份時間的任務
  - `slot_text(kind: TaskKind, view: Option<&SlotView>, health: Result<(), String>, now: DateTime)`

- [ ] **Step 1: 寫失敗的測試**

`headline` 的（caption, title, tone, aside）：

| 情況 | 預期 |
|---|---|
| 排程器異常、無異常任務 | `排程器沒有回應`、`自動備份已停止`、`Bad`、`None` |
| 排程器異常、2 個異常 | 同上，aside `另有 2 個任務需要處理` |
| 3 個異常 | `需要處理`、`3 個任務`、`Bad`、`None` |
| 無異常，a 05:00、b 02:00 | `下次備份`、`明天 02:00`、`Ok`、`b` |
| 無異常，b、c 同為 02:00 | aside `b等 2 個任務` |
| 無異常，`next` 為空 | 回傳 `None` |

`slot_text_wording` 改預期：備份 `自動備份已停止：排程器沒有回應`、維護 `自動維護已停止：排程器沒有回應`，語氣仍為 `Bad`。

- [ ] **Step 2: 確認失敗** — Run: `cargo test -p kurabak headline` — Expected: 編譯失敗
- [ ] **Step 3: 實作** — 時間用 `model::job::recent_when`。
- [ ] **Step 4: 確認通過** — Run: `cargo test --workspace` — Expected: PASS
- [ ] **Step 5: Commit** — `git commit -m "新增總覽大標，排程器異常改寫為自動備份已停止"`

### Task 6: 記住清單或卡片

**Files:** Modify: `gui/src/settings.rs`、`gui/src/app.rs`

**Interfaces:**
- Produces: `settings::OverviewLayout { List, Cards }`（`Default` 為 `List`，存為 `"list"`／`"cards"`）、`Settings::overview_layout`、`app::set_overview_layout(layout: OverviewLayout, cx: &mut App) -> Result<(), String>`

- [ ] **Step 1: 寫失敗的測試** — `settings_default_and_round_trip` 加入欄位：預設 `List`；`Cards` 存讀一致；只含 `close_hint_shown = true` 的舊檔讀出 `List`，其他欄位不變。
- [ ] **Step 2: 確認失敗** — Run: `cargo test -p kurabak settings` — Expected: 編譯失敗
- [ ] **Step 3: 實作** — `set_overview_layout` 的行為與錯誤文字同 `set_dark_mode`（先生效、設定檔無法讀取時不覆寫並回傳原因）。`Settings` 的欄位放在 `telegram` 之前：TOML 的純值須在表格之前。
- [ ] **Step 4: 確認通過** — Run: `cargo test -p kurabak settings` — Expected: PASS
- [ ] **Step 5: Commit** — `git commit -m "設定檔記住總覽的排法"`

### Task 7: 朱印與格子

**Files:** Create: `gui/src/ui/seal.rs`；Modify: `gui/src/ui/mod.rs`、`gui/src/ui/grid.rs`

**Interfaces:**
- Consumes: `theme::palette`
- Produces: `seal::SIZE: f32 = 2.2`、`seal::seal(cx: &App) -> Div`；`grid::CellSize { Fixed, Fill(f32) }`（`Fill` 為格高 rem，寬度平分）；`backup_grid(job, days, back, size: CellSize, cx)`

- [ ] **Step 1: 朱印** — 2.2rem 見方、圓角 0.3rem、`seal` 底；內縮 2px 的 1.5px 框與「異」「常」兩字上下排列，皆為 `seal_text`，粗體 0.85rem、行高 0.9rem。不可縮小。
- [ ] **Step 2: 格子** — 成功 `cell_ok`、失敗 `cell_failed`、未執行維持斜線；無排程與無紀錄為整格透明、中央 0.2rem 見方的 `border` 色圓點，滑過與點擊範圍仍為整格。圖例共用 `swatch`。既有呼叫端傳 `CellSize::Fixed`。
- [ ] **Step 3: 測試** — Run: `cargo test --workspace` — Expected: PASS（外觀於 Task 8、9 截圖確認）
- [ ] **Step 4: Commit** — `git commit -m "新增異常朱印，成功的格子改淡"`

### Task 8: 總覽清單、大標與切換鈕

**Files:**
- Move: `gui/src/ui/overview.rs` → `gui/src/ui/overview/mod.rs`；Create: `gui/src/ui/overview/list.rs`、`gui/src/ui/overview/parts.rs`
- Modify: `gui/src/ui/mod.rs`（`hover_fade`）、`gui/src/model/overview.rs`

**Interfaces:**
- Consumes: Task 4–7 的全部產出
- Produces:
  - `ui::hovered(key: &SharedString, window, cx) -> bool`：讀 `hover_fade` 以同一 `key` 記錄的狀態
  - `parts.rs`（`impl Overview`）：`note_line(&self, ix, notes: &[Note], fallback: Option<Line>, cx) -> Option<AnyElement>`、`left_button(&self, ix, row, actions: &RowActions, plain: bool, cx) -> AnyElement`、`right_button(&self, ix, row, actions, plain: bool, cx) -> AnyElement`；`plain` 為真時用 ghost 樣式、次要文字色
  - `model::overview::maint_short(m: &MaintState) -> (Line, Option<RowLink>)`

- [ ] **Step 1: 寫失敗的測試**

- `maint_short`：成功 `("12/20", Plain)` 不可點；失敗 `("失敗", Bad)` 可點（有 id 為 `Task`）；逾期 `("逾期", Bad)`、`RowLink::Job`；從未 `("尚未執行", Muted)` 不可點。`Tone::Plain` 為新增的值，`tone_color` 對應 `foreground`。
- `list_fits_minimum_width`：各欄最小寬、欄距與左右邊距相加不超過 `1286. / 20.` rem。失敗代表視窗 1286px 時按鈕被切掉。

- [ ] **Step 2: 確認失敗** — Run: `cargo test -p kurabak overview` — Expected: 編譯失敗

- [ ] **Step 3: 實作清單**

- 欄寬（rem）：名稱 `flex_1` 最小 11.5、格子 `grid_width(DAYS)`、上次成功 `flex_1` 最小 5.5、下次備份 `flex_1` 最小 5.5、上次維護 `flex_1` 最小 4.25、按鈕固定 12；欄距 0.6；左右邊距 1.2。
- 表頭文字：任務、近 30 天、上次成功、下次備份、上次維護。無外框與底色，只有表頭下與每列下的細線。
- 有任一異常時，每列名稱左側都保留朱印寬度；異常列畫 `seal`。全部正常時不保留。
- 說明取 `notes` 第一項：失敗色或警告色、`text_xs`、截斷；提示列出全部，每項一行；點擊前往 `link`。維護欄的提示為 `maint_text` 的完整文字。
- 按鈕：左為「查看原因」（`reason` 有值時）或「還原」；右依 `right_button`，備份執行中沿用進度按鈕，維護執行中為「⟳ 維護中」並前往執行紀錄，排程等待中沿用 `run_now_label`。`start_op` 依 `start` 啟動備份或維護。
- 正常列的按鈕平時 `plain`，`hovered` 時一般樣式；異常列一律一般樣式。

- [ ] **Step 4: 實作大標與切換鈕**

- 小字 `text_xs`、次要文字色；大字 1.65rem 粗體、`tone` 的顏色；aside 於大字右側、基線對齊、1rem、一般文字色。三者截斷，提示為全文。
- 右側 `TabBar::new("overview-layout").segmented()`，「清單」「卡片」；失敗原因以 `set_notice` 顯示。本 task 先讓兩個選項都畫清單，Task 9 換上卡片。
- `Overview` 把 `scheduler::slot` 為 `SlotView::Next(t)` 的任務依 `rows` 順序組成 `next`。
- 順序：錯誤面板與 rustic 警示、大標列、清單、圖例。大標以下捲動。讀取中、沒有任務、無法讀取清單時不畫大標列，文字不變。
- 刪除 `summary_text`、`row_reminder`、`row_error_text`、`Overview::summary` 及其測試；它們涵蓋的情況已在 Task 4、5 的測試。

- [ ] **Step 5: 確認通過** — Run: `cargo test --workspace` — Expected: PASS，無未使用警告

- [ ] **Step 6: 截圖確認** — 隔離環境中準備 5 個任務的假資料（`history` 與 `status.toml`），產生：全部正常、1 個、3 個、全部異常、尚未建立 repository、沒有任務；淺色與深色；視窗寬 1286px 時按鈕完整。將截圖與示意圖比對。

- [ ] **Step 7: Commit** — `git commit -m "總覽改為大標與異常朱印的清單"`

### Task 9: 卡片

**Files:** Create: `gui/src/ui/overview/cards.rs`；Modify: `gui/src/ui/overview/mod.rs`

**Interfaces:**
- Consumes: `parts.rs`、`CellSize::Fill`
- Produces: `cards::columns(content_width: Pixels, rem: Pixels) -> u16`

- [ ] **Step 1: 寫失敗的測試** — `columns` 以內容寬（視窗寬減左右邊距 48px）計：`columns(px(1312.), px(20.)) == 3`、`columns(px(1238.), px(20.)) == 2`、`columns(px(700.), px(20.)) == 1`、`columns(px(100.), px(20.)) == 1`。失敗代表預設視窗不是三欄，或格子被擠壓。
- [ ] **Step 2: 確認失敗** — Run: `cargo test -p kurabak cards` — Expected: 編譯失敗
- [ ] **Step 3: 實作**

- 最小卡寬 = `grid_width(DAYS)` + 左右內距各 0.9rem + 2px 框；間距 0.9rem。以 `grid().grid_cols(n)` 排列，同排等高。寬度取 `window.viewport_size()`。
- 內容依設計文件「卡片」：名稱、說明、`CellSize::Fill(1.25)` 的格子、上次成功／下次備份／上次維護、靠右的按鈕（`plain: false`，貼齊卡片底部）。
- `note_line` 的 `fallback`：從未成功為 `尚無成功紀錄`（`Muted`），否則 `備份正常`（`Ok`）。
- 朱印絕對定位於右上角；異常卡片的名稱與說明右側保留朱印寬度加 0.6rem。

- [ ] **Step 4: 確認通過並截圖** — Run: `cargo test --workspace` — Expected: PASS。截圖：1360px 三欄、1286px 兩欄、異常與正常、淺色與深色；切換後重新啟動仍為卡片。
- [ ] **Step 5: Commit** — `git commit -m "總覽可切換為卡片"`

---

## 第 3 批：任務頁

### Task 10: 任務頁與「驗證」用字

**Files:** Modify: `gui/src/ui/job.rs`、`gui/src/ui/grid.rs`、`gui/src/ui/ops.rs:42`、`src/history.rs:44`

**Interfaces:**
- Consumes: `notes`、`row_actions`、`right_button`、`seal`、`CellSize::Fill`

- [ ] **Step 1: 寫失敗的測試**

- `src/history.rs`：`TaskKind::Verify.label() == "驗證"` 且 `as_str() == "verify"`。失敗代表畫面仍寫「verify」，或歷程檔的格式被改掉。
- `job.rs`：`fn secondary_start(start: TaskKind) -> TaskKind`，`Maintain → Backup`、`Backup → Maintain`。失敗代表「立即備份」或「立即維護」從任務頁消失。
- `job.rs`：`fn failed_task(notes: &[Note]) -> Option<&str>` 回傳第一個失敗語氣且連到執行紀錄的 id；只有逾期或讀檔錯誤時為 `None`。

- [ ] **Step 2: 確認失敗** — Run: `cargo test --workspace` — Expected: 編譯失敗

- [ ] **Step 3: 實作版面**

- `title_bar` 移除任務名稱，只留「← 總覽」、提示與「開啟 log 資料夾」。
- 頁首：異常時左側朱印；任務名稱 1.65rem 粗體；其下為失敗色的全部異常項目，每項一行、可換行不截斷；沒有異常時一行成功色 `備份正常，上次成功：{when_text}`，從未成功為次要文字色 `尚無成功紀錄`。警告語氣的項目不在此列，由下方既有欄位顯示。
- 頁首右側：`failed_task` 有值時「查看原因」；「還原」；`right_button(start, …)` 一律主色，停用原因與執行中狀態沿用 `op_button`、`run_button`。
- 下一列，需要時才出現：建立／沿用 repository 的說明與按鈕、終止按鈕。
- 30 天格子 `CellSize::Fill(2.2)`；`grid.rs` 新增其下的日期列：最早一天、中間（第 16 格）、「今天」，再接圖例。
- 兩欄，去掉 `section` 的外框與標題底色，欄距 2.2rem：
  - 左「排程與設定」：概況全部欄位（標題右側「編輯排程」）、編輯模式、設定檔連結、檢查設定；其後「離線保存」的狀態、按鈕與說明，尚未建立 repository 時不顯示。
  - 右「最近執行」與「檢視全部 ›」；下方按鈕 `secondary_start(start)`、「驗證」、「查詢空間用量」。
- 錯誤面板與「移除任務…」的位置、行為不變。執行中的按鈕文字為「⟳ 驗證中」。

- [ ] **Step 4: 確認通過** — Run: `cargo test --workspace`；`grep -rnE '"[^"]*verify[^"]*"' gui/src src/history.rs` — Expected: PASS；只剩元件 id、子命令、歷程格式與 `codesign --verify`
- [ ] **Step 5: 截圖確認** — 正常、異常（備份失敗、維護失敗、逾期、多項）、編輯排程、尚未建立 repository、執行中；淺色與深色；最窄可用寬度下按鈕不重疊。
- [ ] **Step 6: Commit** — `git commit -m "任務頁改版，verify 改稱驗證"`

### Task 11: 驗收

- [ ] **Step 1: 全套檢查** — Run: `cargo fmt --all --check && cargo test --workspace && cargo build --release --workspace` — Expected: 全部成功
- [ ] **Step 2: macOS 驗收** — 逐項走過設計文件「人工驗收」，含還原進行中關閉視窗仍會詢問、全螢幕、最大化。記錄每項結果。
- [ ] **Step 3: Windows 驗收（使用者操作）** — 交給使用者一份清單：每個畫面的標題列按鈕、拖曳、雙擊、最小化／最大化／關閉、移入時的圖示顏色；100% 與 150% 縮放的朱印與菱格紋；重開三次視窗大小不變。結果未回報前，標為未驗收。
