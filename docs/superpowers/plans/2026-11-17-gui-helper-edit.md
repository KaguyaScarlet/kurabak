# GUI 修改 helper.toml 實作計畫

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** job 頁可就地修改排程與 max-unused，建立精靈可填 `[init]` 與 max-unused；改過排程後排程器從存檔之後起算。

**Architecture:**
- 寫回一律走已有的 `Job::apply_edit`／`JobFile::save`（`src/job.rs`，commit `1a3ae21`），保留註解與手寫格式。
- 函式庫補兩件事：max-unused 依 rustic 規則完整驗證；`create_job` 能帶 `[init]`／max-unused。
- GUI 把精靈的排程輸入抽成可重用的 entity，job 頁與精靈共用；不依賴 gpui 的驗證放 `gui/src/model/`。
- 排程器的 base 加上 helper.toml 修改時間的下限。

**Tech Stack:** Rust 2021；gpui-kit 0.9（gpui-component 0.9）；toml_edit 0.25；bytesize 2；jiff。

**Spec:** `docs/superpowers/specs/2026-11-17-gui-helper-edit-design.md`

## Global Constraints

- 回覆、註解、畫面文字用正體中文；程式碼識別字用英文。
- 註解規則以 `~/.claude/CLAUDE.md` 為準：只寫讀者能驗證的事；測試的 doc 寫成「失敗代表…」。
- **不要跑 `cargo fmt`**：這個 repo 沒照 rustfmt 排版，跑了會重排約 50 個檔案。手動對齊周圍程式碼，行寬 ≤ 100 字元。
- 存檔後 helper.toml 中值沒變的部分（註解、空行、引號、手寫排程寫法）不得改變（spec §2 反目標）。
- 不合法的值不得寫進 helper.toml（spec §2 反目標）。
- 檔案 I/O 不在 UI 執行緒上跑（用 `cx.background_spawn`）。
- 畫面只用主題 token，深色模式要能用。
- CLI 的行為與輸出不變（CLI `new` 傳模板原值）。
- 指令前先 `export PATH=$HOME/.cargo/bin:$PATH`。
  - 根 crate 測試：`cargo test --lib <filter>`
  - GUI 測試：`cargo test -p rustic-helper-gui <filter>`
  - 每個 task 結束前跑 `cargo clippy --all-targets --workspace`，不得有新警告。
- 每個 commit 訊息用正體中文，前綴「函式庫：」或「GUI：」，結尾加：
  `Co-Authored-By: Claude Opus 5.5 (1M context) <noreply@anthropic.com>`

## Review Focus

1. **Windows 記事本存成 CRLF 的 helper.toml。** GUI 編輯後要能存，註解都還在；寫檔經 `write_text` 會轉成 LF，可接受。測試在 Task 1。
2. **helper.toml 修改時間在未來**（從別台時鐘不準的機器複製過來）。排程不能因此無限期延後：下限取 `min(修改時間, now)`。測試在 Task 3。
3. **編輯到一半 job 被移除**（helper.toml 不見了）。儲存要報錯，不得重新建出檔案。測試在 Task 1。
4. **使用者改過精靈進階欄位後回頭換模板。** 改過的值保留，只換沒動過的欄位。測試在 Task 5。
5. **max-unused 前後多了空白**（` 20% `）。GUI 先 trim 再驗證、再存。測試在 Task 5。

---

### Task 1: 函式庫：max-unused 依 rustic 規則驗證

**Files:**
- Modify: `Cargo.toml`（`[dependencies]` 加 `bytesize = "2"`；`[dev-dependencies]` 加 `rustic_core = "0.13"`，與 rustic-rs 0.11.4 用的同一版，`Cargo.lock` 已有 0.13.0）
- Modify: `src/job.rs`
- Test: `src/job.rs` 的 `mod tests`

**Interfaces:**
- Produces（`rustic_helper::job`）：
  ```rust
  /// rustic prune 的 max-unused 寫法：整數百分比、`unlimited` 或大小。
  pub fn check_max_unused(s: &str) -> Result<()>;
  ```
  `Job::validate` 改呼叫它（取代現有只檢查百分比的那段）。

- [ ] **Step 1: 寫失敗的測試**

```rust
/// 失敗代表 helper 接受了 rustic 不接受的寫法（要等排程維護 prune 才失敗），或反過來擋掉合法寫法。
#[test]
fn max_unused_check_agrees_with_rustic() {
    use std::str::FromStr;
    for s in ["20%", "0%", "unlimited", "100GiB", "100GB", "5 MiB", "1024",
              "20.5%", "abc", "100GX", "", "%", "unlimitedd", "-5%"] {
        let ours = check_max_unused(s).is_ok();
        let rustic = rustic_core::LimitOption::from_str(s).is_ok();
        assert_eq!(ours, rustic, "{s:?}：helper {ours}、rustic {rustic}");
    }
}

/// 失敗代表大小寫錯的 max-unused 會被寫進檔案。
#[test]
fn rejects_bad_max_unused_size() {
    let text = format!("{MINIMAL}\n[prune]\nmax-unused = 'abc'\n");
    let err = format!("{:#}", Job::parse(&text, "d").unwrap_err());
    assert!(err.contains("100GiB"), "錯誤訊息沒給寫法範例：{err}");
}

/// 失敗代表 CRLF 的檔案改不了，或改完註解不見。
#[test]
fn edit_works_on_crlf_text() {
    let text = template_helper().replace('\n', "\r\n");
    let edit = JobEdit { max_unused: Some("30%".into()), ..Default::default() };
    let out = Job::apply_edit(&text, "d", &edit).unwrap();
    assert_eq!(out, text.replace("max-unused = '20%'", "max-unused = '30%'"));
}

/// 失敗代表 job 被移除後，GUI 存檔會重新建出 helper.toml。
#[test]
fn save_fails_when_file_was_removed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("helper.toml");
    std::fs::write(&path, MINIMAL).unwrap();
    let file = JobFile::load(&path, "d").unwrap();
    std::fs::remove_file(&path).unwrap();
    let edit = JobEdit { max_unused: Some("30%".into()), ..Default::default() };
    assert!(file.save(&edit).is_err());
    assert!(!path.exists());
}
```

- [ ] **Step 2: 跑測試確認失敗**

Run: `cargo test --lib job::tests`
Expected: 編譯失敗，`check_max_unused` 不存在。

- [ ] **Step 3: 實作 `check_max_unused`**

規則照 rustic_core 0.13 `commands/prune.rs` 的 `LimitOption::from_str`：最後一個字元是 `%` → 去掉後 `parse::<u64>()`；字面 `unlimited` → OK；其餘 `bytesize::ByteSize::from_str`。
錯誤訊息：`max-unused = {s:?} 看不懂，可寫 '20%'、'100GiB' 或 'unlimited'`。
`Job::validate` 的錯誤要帶 `[prune].` 前綴（既有測試 `rejects_bad_max_unused_percentage` 檢查 `max-unused` 字樣）。
函式上的註解指明規則出處（rustic_core 版本與檔案）。

- [ ] **Step 4: 跑測試確認通過**

Run: `cargo test --lib job::tests`
Expected: 全部 PASS。若 Step 1 的表格裡某個值兩邊不一致，以 rustic 為準修實作，不改測試資料。

- [ ] **Step 5: Commit**

```bash
git add Cargo.toml Cargo.lock src/job.rs
git commit   # 「函式庫：max-unused 依 rustic 的規則驗證」
```

---

### Task 2: 函式庫：模板預設值與 `create_job` 帶 `[init]`／max-unused

**Files:**
- Modify: `src/template.rs`、`src/verbs/new.rs`
- Test: 兩檔各自的 `mod tests`

**Interfaces:**
- Consumes: Task 1 的 `check_max_unused`；`Job::apply_edit`、`JobEdit`、`InitParams`。
- Produces：
  ```rust
  // rustic_helper::template
  impl Template {
      /// 模板 helper.toml 的 `[init]` 與 `[prune].max-unused`（排程佔位符以固定值代入後解析）。
      pub fn helper_defaults(&self) -> (InitParams, String);
  }
  // rustic_helper::verbs::new
  pub struct NewJob {
      /* 既有欄位不變 */
      pub init: InitParams,
      pub max_unused: String,
  }
  ```
  `create_job` 在 `vars.render(job.template.helper)` 之後，用
  `Job::apply_edit(&helper_text, name, &JobEdit { init: Some(job.init.clone()), max_unused: Some(job.max_unused.clone()), ..Default::default() })`
  得到要寫的文字，取代原本那行 `Job::parse` 檢查（apply_edit 內含 parse）。錯誤 context 沿用「wizard 收到的值組不成一份合法的 helper.toml」。
  CLI `new`（`src/verbs/new.rs` 開頭的 `NewJob { … }`）與測試的 `new_job` helper 傳 `template.helper_defaults()` 的值。

- [ ] **Step 1: 寫失敗的測試**

`src/template.rs`：
```rust
/// 失敗代表模板改了 [init] 而精靈顯示的預設沒跟上，或某份模板的 helper.toml 解析不了。
#[test]
fn helper_defaults_match_template_files() {
    for t in TEMPLATES {
        let (init, max_unused) = t.helper_defaults();
        assert!(!max_unused.is_empty(), "模板 {}", t.name);
        let _ = init;
    }
    let (init, _) = Template::find("local").unwrap().helper_defaults();
    assert_eq!(init.chunk_size.as_deref(), Some("1MiB"));
    assert_eq!(init.compression, Some(6));
    let (init, _) = Template::find("gdrive-media").unwrap().helper_defaults();
    assert_eq!(init.chunk_size.as_deref(), Some("2MiB"));
}
```

`src/verbs/new.rs`：
```rust
/// 失敗代表精靈填的 [init]／max-unused 沒寫進檔案，或寫的時候把模板的說明註解弄丟。
#[test]
fn create_job_writes_init_and_max_unused() {
    // 用既有測試的 layout 建法與 new_job("local", "d", …) helper
    let mut job = new_job("local", "d", vec![/* 既有測試用的來源 */]);
    job.init = InitParams { chunk_size: Some("4MiB".into()), ..Default::default() };
    job.max_unused = "10%".into();
    let created = create_job(&layout, &job).unwrap();
    let text = std::fs::read_to_string(&created.helper).unwrap();
    let parsed = Job::parse(&text, "d").unwrap();
    assert_eq!(parsed.init, job.init);           // compression 被移除、交給 rustic 預設
    assert_eq!(parsed.prune.max_unused, "10%");
    assert!(text.contains("# rustic 的預設值。"), "模板註解不見了：{text}");
}

/// 失敗代表不合法的 init 值會留下半套 job。
#[test]
fn create_job_rejects_bad_init_without_writing() {
    let mut job = new_job("local", "d", vec![/* … */]);
    job.init.compression = Some(30);
    assert!(create_job(&layout, &job).is_err());
    assert!(!layout.rustic_profile("d").exists());
    assert!(!layout.job("d").helper_file().exists());
}
```

- [ ] **Step 2: 跑測試確認失敗**

Run: `cargo test --lib template:: verbs::new::`
Expected: 編譯失敗（`helper_defaults`、`NewJob.init` 不存在）。

- [ ] **Step 3: 實作 `Template::helper_defaults` 與 `NewJob` 新欄位**

`helper_defaults` 把 `{{profile}}`、`{{backup}}`、`{{maintain}}` 換成固定合法值（例如 `x.toml`、`daily 02:00`、`weekly sun 04:00`）後 `Job::parse`，`expect` 失敗（模板是編進 exe 的常數，由上面的測試把關）。

- [ ] **Step 4: 跑測試確認通過，並跑整個根 crate 測試**

Run: `cargo test --lib`
Expected: 全部 PASS（`tests/templates.rs` 也要過：`cargo test -p rustic-helper`）。

- [ ] **Step 5: Commit**（「函式庫：create_job 可帶 [init] 與 max-unused；模板預設值」）

---

### Task 3: 排程器：改過 helper.toml 後從修改時間之後起算

**Files:**
- Modify: `gui/src/ui/scheduler.rs`（`JobInput`、`plan_tick`、讀取 inputs 的函式約 140–160 行）
- Test: `gui/src/ui/scheduler.rs` 的 `mod tests`

**Interfaces:**
- Produces：`JobInput` 新欄位
  ```rust
  /// `helper.toml` 的修改時間（本機時間）；讀不到時 None。排程從這之後起算（spec §4.4）。
  pub edited: Option<DateTime>,
  ```
  `plan_tick` 中 `base = max(base_time(...), min(edited, now))`（`edited` 為 None 時就是 `base_time(...)`）。
  讀取時：`std::fs::metadata(paths.helper_file())?.modified()` → `jiff::Timestamp::try_from(SystemTime)` → `.to_zoned(TimeZone::system()).datetime()`；任一步失敗為 None。

- [ ] **Step 1: 寫失敗的測試**

測試裡既有的 `input(name, schedule, history)` helper 讓 `edited: None`；新測試直接設欄位。

```rust
/// 失敗代表改了排程一存檔就立刻補跑剛過去的時刻（spec §4.4）。
#[test]
fn edit_does_not_trigger_slot_before_save() {
    let since = datetime(2026, 11, 9, 0, 0, 0, 0);
    let now = datetime(2026, 11, 17, 10, 30, 0, 0);
    let hist = vec![/* 2026-11-16 02:00 開始的成功 Backup 紀錄，用既有測試的建法 */];
    // 沒改檔：照舊在寬限內到期
    let untouched = input("a", Ok(job("a", "daily 09:00")), hist.clone());
    assert!(plan_tick(&[untouched], &HashMap::new(), since, now)
        .iter().any(|x| matches!(x, Action::Start { kind: TaskKind::Backup, .. })));
    let mut a = input("a", Ok(job("a", "daily 09:00")), hist);
    a.edited = Some(datetime(2026, 11, 17, 10, 0, 0, 0));
    let actions = plan_tick(&[a], &HashMap::new(), since, now);
    assert!(actions.contains(&Action::Show {
        job: "a".into(), kind: TaskKind::Backup,
        view: SlotView::Next(datetime(2026, 11, 18, 9, 0, 0, 0)),
    }), "{actions:?}");
}

/// 失敗代表修改時間在未來的檔案讓排程無限期延後。
#[test]
fn future_mtime_is_capped_at_now() {
    // 同上設定，edited = 2027-01-01；預期 Backup 下一次是 2026-11-18 09:00，而不是 2027 年
}

/// 失敗代表改檔前被擋下而等待中的時刻，改檔後仍會起跑。
#[test]
fn edit_clears_pending_slot_before_it() {
    // pending (a, Backup) = 2026-11-17 09:00；edited = 10:00 → actions 含 ClearPending，不含 Start
}
```

- [ ] **Step 2: 跑測試確認失敗**

Run: `cargo test -p rustic-helper-gui scheduler::`
Expected: 編譯失敗（`edited` 欄位不存在）。

- [ ] **Step 3: 實作**（`JobInput.edited`、讀取 mtime、`plan_tick` 的 base）

- [ ] **Step 4: 跑測試確認通過**

Run: `cargo test -p rustic-helper-gui scheduler:: autorun::`
Expected: 全部 PASS，既有測試不改。

- [ ] **Step 5: 更新 README**：`README.md` 第 236 行那句改為說明「修改排程後，新排程從存檔之後的時刻開始算，不補跑存檔前剛過的時刻」。Commit（「GUI：排程從 helper.toml 修改時間之後起算」）。

---

### Task 4: 排程輸入抽成共用的 `ScheduleEditor`

**Files:**
- Create: `gui/src/ui/schedule_editor.rs`（在 `gui/src/ui/mod.rs` 註冊）
- Modify: `gui/src/ui/wizard.rs`（刪掉 `ScheduleInputs` 與 `schedule_block` 裡的輸入部分，改用 `ScheduleEditor`）

**Interfaces:**
- Produces（`crate::ui::schedule_editor`）：
  ```rust
  /// 一組排程（頻率、細項、時刻）的輸入元件，精靈與 job 頁共用。
  pub struct ScheduleEditor { /* freq、weekdays、n_days／month_day／time 三個 InputState */ }
  impl ScheduleEditor {
      /// `key` 讓同一畫面上的兩組元件 id 不衝突（例如 "b"、"m"）。
      pub fn new(key: &'static str, s: &Schedule, window: &mut Window, cx: &mut Context<Self>) -> Self;
      pub fn form(&self, cx: &App) -> ScheduleForm;
      /// 換成另一個排程的值（重新載入、精靈套用建議時間用）。
      pub fn set(&mut self, s: &Schedule, window: &mut Window, cx: &mut Context<Self>);
  }
  impl Render for ScheduleEditor { /* 頻率 radio、細項、時刻欄、「＝ …」說明、錯誤列 */ }
  impl EventEmitter<ScheduleChanged> for ScheduleEditor {}
  pub struct ScheduleChanged;
  ```
  任何輸入變動都 `cx.emit(ScheduleChanged)` 並 `cx.notify()`，父畫面訂閱後重繪（「下一步」「儲存」的可用狀態）。
  精靈「偵測到 X 已排在…」的提示留在精靈，渲染在 editor 下方；設定建議時間改用 `set` 只改時刻（保留現有 `schedule_visited` 的行為）。

- [ ] **Step 1: 搬移並改寫**：行為與畫面跟現在的精靈一樣，`ScheduleForm` 仍在 `gui/src/model/wizard.rs`（既有測試涵蓋轉換）。

- [ ] **Step 2: 驗證**

Run: `cargo test -p rustic-helper-gui && cargo clippy --all-targets --workspace`
Expected: PASS、無新警告。

- [ ] **Step 3: 手動驗收精靈排程步驟**：`cargo run -p rustic-helper-gui`，新增 job 走到「排程」：四種頻率切換、星期勾選、錯誤訊息、「＝ 每天 02:00」說明都跟改動前一樣；建議時間仍會帶入。截圖方式見記憶裡的 GUI screenshot 說明。

- [ ] **Step 4: Commit**（「GUI：排程輸入抽成 ScheduleEditor」）

---

### Task 5: GUI 模型：編輯表單與精靈進階欄位

**Files:**
- Create: `gui/src/model/helper_form.rs`（在 `gui/src/model/mod.rs` 註冊）
- Test: 同檔 `mod tests`

**Interfaces:**
- Consumes: Task 1 `check_max_unused`；Task 2 `Template::helper_defaults`。
- Produces（`crate::model::helper_form`）：
  ```rust
  /// max-unused 欄的錯誤；None = 合法。先 trim；空白回「不可為空」。
  pub fn max_unused_error(raw: &str) -> Option<String>;

  /// job 頁唯讀「init 參數」列的文字，例如 `chunk-size 2MiB、compression 6`；
  /// 一項都沒寫時「全部使用 rustic 預設」。key 順序：chunk-size、pack-size、pack-growfactor、compression。
  pub fn init_summary(p: &InitParams) -> String;

  /// job 頁「儲存」要送出的 JobEdit；任一欄錯誤時 None（錯誤已顯示在欄旁，按鈕應停用）。
  pub fn job_edit(backup: &ScheduleForm, maintain: &ScheduleForm, max_unused: &str)
      -> Option<JobEdit>;

  #[derive(Debug, Clone, Copy, PartialEq, Eq)]
  pub enum AdvField { ChunkSize, PackSize, PackGrowfactor, Compression, MaxUnused }

  /// 精靈「進階」區五個欄位的文字。
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub struct AdvancedForm { pub chunk_size: String, pub pack_size: String,
      pub pack_growfactor: String, pub compression: String, pub max_unused: String }

  impl AdvancedForm {
      pub fn from_defaults(init: &InitParams, max_unused: &str) -> Self;
      /// 換模板：等於舊模板值的欄位（使用者沒動過）換成新模板值，其餘保留。
      pub fn retemplate(&mut self, old: &AdvancedForm, new: &AdvancedForm);
      /// 每欄先 trim；空字串 = None（max-unused 除外，它不可為空）。
      /// pack-growfactor 要 u32、compression 要 i32，否則「必須是整數」。
      pub fn to_params(&self) -> Result<(InitParams, String), Vec<(AdvField, String)>>;
  }
  ```
  compression 範圍不在這裡檢查：`create_job` 的 `Job::parse` 會擋，錯誤顯示在精靈既有的建立錯誤框。

- [ ] **Step 1: 寫失敗的測試**

```rust
/// 失敗代表空白或錯誤的 max-unused 被當成合法，或前後空白讓合法值被擋。
#[test]
fn max_unused_error_trims_and_rejects() {
    assert_eq!(max_unused_error(" 20% "), None);
    assert_eq!(max_unused_error("unlimited"), None);
    assert_eq!(max_unused_error("  ").as_deref(), Some("不可為空"));
    assert!(max_unused_error("abc").is_some());
}

#[test]
fn init_summary_lists_written_keys() {
    assert_eq!(init_summary(&InitParams::default()), "全部使用 rustic 預設");
    let p = InitParams { chunk_size: Some("2MiB".into()), compression: Some(6), ..Default::default() };
    assert_eq!(init_summary(&p), "chunk-size 2MiB、compression 6");
}

/// 失敗代表 job 頁存檔時 max-unused 帶著空白寫進檔案。
#[test]
fn job_edit_trims_max_unused() {
    let f = ScheduleForm::from_schedule(&Schedule::parse("daily 02:00").unwrap());
    let e = job_edit(&f, &f, " 30% ").unwrap();
    assert_eq!(e.max_unused.as_deref(), Some("30%"));
    assert!(e.init.is_none());
    assert!(job_edit(&f, &f, "").is_none());
}

/// 失敗代表換模板時蓋掉使用者改過的值，或沒動過的值沒跟著換。
#[test]
fn retemplate_keeps_user_edits() {
    let local = AdvancedForm::from_defaults(
        &InitParams { chunk_size: Some("1MiB".into()), compression: Some(6), ..Default::default() }, "20%");
    let media = AdvancedForm::from_defaults(
        &InitParams { chunk_size: Some("2MiB".into()), ..Default::default() }, "20%");
    let mut f = local.clone();
    f.compression = "9".into();                // 使用者改過
    f.retemplate(&local, &media);
    assert_eq!(f.chunk_size, "2MiB");          // 沒動過 → 換
    assert_eq!(f.compression, "9");            // 改過 → 保留
}

/// 失敗代表空白欄位沒變成「交給 rustic 預設」，或非整數被接受。
#[test]
fn advanced_to_params() {
    let mut f = AdvancedForm::from_defaults(&InitParams::default(), "20%");
    f.chunk_size = " 4MiB ".into();
    let (p, m) = f.to_params().unwrap();
    assert_eq!(p.chunk_size.as_deref(), Some("4MiB"));
    assert_eq!(p.pack_size, None);
    assert_eq!(m, "20%");
    f.compression = "high".into();
    f.max_unused = "".into();
    let errs = f.to_params().unwrap_err();
    assert!(errs.iter().any(|(k, _)| *k == AdvField::Compression));
    assert!(errs.iter().any(|(k, _)| *k == AdvField::MaxUnused));
}
```

- [ ] **Step 2: 跑測試確認失敗** — Run: `cargo test -p rustic-helper-gui helper_form::`，Expected: 編譯失敗。
- [ ] **Step 3: 實作** — 排程用 `ScheduleForm::to_schedule().ok()`，任一欄不合法就回 None。
- [ ] **Step 4: 跑測試確認通過** — 同上指令，全部 PASS。
- [ ] **Step 5: Commit**（「GUI：helper.toml 編輯表單的模型」）

---

### Task 6: job 頁：概況就地編輯

**Files:**
- Modify: `gui/src/ui/job.rs`（`JobView` 欄位、`overview_section`、新的編輯相關方法）
- Modify: `README.md` 第 279–282 行附近的 job 頁說明

**Interfaces:**
- Consumes: `JobFile`、`ChangedOnDisk`（`rustic_helper::job`）；Task 4 `ScheduleEditor`；Task 5 `max_unused_error`、`init_summary`、`job_edit`；`scheduler::refresh(cx)`。
- 新增狀態（放在 `JobView`）：
  ```rust
  /// 編輯模式；None = 一般顯示。
  edit: Option<EditState>,

  struct EditState {
      file: JobFile,                       // 進入編輯時 load 的版本，save 的比對基準
      backup: Entity<ScheduleEditor>,
      maintain: Entity<ScheduleEditor>,
      max_unused: Entity<InputState>,
      saving: bool,
      /// 儲存失敗的訊息；changed = true 時另顯示「重新載入」
      error: Option<(String, bool)>,
      _subs: Vec<Subscription>,
  }
  ```

行為（照 spec §4.1、§4.2）：
- 概況標題列右側「編輯排程」按鈕：背景 `JobFile::load(&layout.job(name).helper_file(), name)`，成功後建 `EditState`；失敗時不進編輯模式，錯誤放提示列。`page.row.backup_schedule` 為 None（helper.toml 讀不到）時按鈕停用，tooltip「helper.toml 有問題，請用編輯器修正」。
- 編輯模式：「備份排程」「維護排程」兩列的值換成 `ScheduleEditor`；其後加「max-unused」列（輸入框 + 提示「例如 20%、100GiB 或 unlimited」+ `max_unused_error` 的錯誤）與唯讀「init 參數」列（`init_summary(&file.job.init)`）；區塊底部「儲存」（`job_edit(...)` 為 None 或 `saving` 時停用，`saving` 時 loading）與「取消」。
- 儲存：背景 `file.save(&edit)`。成功 → `edit = None`、`scheduler::refresh(cx)`、`self.refresh(cx)`。錯誤 `downcast_ref::<ChangedOnDisk>()` 為 Some → `error = Some(("helper.toml 在你編輯時被改過".into(), true))`，旁邊「重新載入」按鈕重新 load 並 `set` 兩個 editor 與 max-unused 的值；其他錯誤 → `(format!("{e:#}"), false)`。
- 取消：`edit = None`。`JobView` 被丟棄時編輯狀態隨之消失，不另確認。

- [ ] **Step 1: 實作**
- [ ] **Step 2: 驗證** — Run: `cargo test -p rustic-helper-gui && cargo clippy --all-targets --workspace`，PASS、無新警告。
- [ ] **Step 3: 手動驗收**（`cargo run -p rustic-helper-gui`，用一個測試 job）：
  1. 改備份時刻 → 儲存 → 概況「下次備份」立即更新；`git diff --no-index` 比對存檔前後的 helper.toml，只有那一行變。
  2. 按「編輯排程」後用編輯器改 helper.toml 存檔，再按「儲存」→ 出現「被改過」與「重新載入」；按重新載入後欄位是編輯器存的值。
  3. max-unused 打 `abc` → 欄旁錯誤、儲存停用。
  4. 深色模式下各列可讀。
- [ ] **Step 4: README**：job 頁說明加上「編輯排程」（排程、max-unused 可在 GUI 改；init 參數只在建立時可填）。
- [ ] **Step 5: Commit**（「GUI：job 頁可就地修改排程與 max-unused」）

---

### Task 7: 精靈：「進階」區填 `[init]` 與 max-unused

**Files:**
- Modify: `gui/src/ui/wizard.rs`（排程步驟、確認步驟、換模板、建立檔案）
- Modify: `gui/src/model/wizard.rs`（`new_job` 多收 `init: InitParams, max_unused: String`）
- Modify: `README.md`（精靈說明）

**Interfaces:**
- Consumes: Task 2 `NewJob.init`／`max_unused`、`Template::helper_defaults`；Task 5 `AdvancedForm`、`AdvField`。
- `WizardView` 新增：五個 `Entity<InputState>`、`advanced_open: bool`、`advanced_defaults: AdvancedForm`（目前模板的預設，`retemplate` 的 old）。
- `new_job(template, &basics, backup, maintain, init, max_unused) -> NewJob`。

行為（照 spec §4.3）：
- 排程步驟兩個 editor 下方一個預設收合的「進階」列，點擊展開／收合。展開後頂端警告「這些參數建立 repository 後就不能改。在後面的步驟選擇沿用既有 repository 時，不會用到這些 init 參數。」，下面五個欄位，空的 init 欄位 placeholder「rustic 預設」。欄位說明：
  - chunk-size：「切塊大小，影響去重效果與索引大小」
  - pack-size：「pack 檔的目標大小，影響上傳檔案數」
  - pack-growfactor：「pack 大小隨 repo 成長的倍數」
  - compression：「zstd 壓縮等級（-7–22，0 為不壓縮）」
  - max-unused：「例如 20%、100GiB 或 unlimited」
- 換模板時：`current.retemplate(&old_defaults, &new_defaults)` 後把結果寫回五個輸入框，`advanced_defaults = new_defaults`。
- 「下一步」離開排程步驟前 `to_params()` 必須 Ok；錯誤顯示在對應欄位旁，有錯時自動展開進階區。
- 確認步驟摘要：與模板預設不同的進階值逐項列出（例如「chunk-size：4MiB（模板 2MiB）」）；都沒改時寫「進階參數：沿用模板」。

- [ ] **Step 1: 實作**
- [ ] **Step 2: 驗證** — `cargo test -p rustic-helper-gui && cargo test --lib && cargo clippy --all-targets --workspace`，PASS、無新警告。
- [ ] **Step 3: 手動驗收**：
  1. 選 local、展開進階 → chunk-size 1MiB、compression 6；改 compression 為 9，回頭換 gdrive-media → chunk-size 變 2MiB、compression 仍 9。
  2. compression 打 `high` → 欄旁錯誤、不能下一步。
  3. 建立後打開 helper.toml：`[init]` 是填的值、模板註解都在；job 頁「編輯排程」的 init 參數列顯示相同的值。
- [ ] **Step 4: README**：精靈說明加上「進階」區。
- [ ] **Step 5: Commit**（「GUI：精靈可填 [init] 與 max-unused」）

---

## 完成後

- 全部測試、clippy 通過後，用 superpowers:requesting-code-review 做整條分支的審閱。
- 更新記憶裡的 GUI 交接紀錄：這批 commit 範圍、待 Windows CI 與手動驗收（存檔後排程不立即起跑、CRLF 檔案）。
