//! 真正會動到 repo 的動詞：`init`、`seed`、`backup`、`maintain`、`verify`、`remove`。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};

use crate::job::InitParams;
use crate::paths::{JobPaths, Layout, write_text};
use crate::process::Cancel;
use crate::profile::check_repository;
use crate::report::{self, Reporter};
use crate::history::TaskKind;
use crate::rustic::{Retry, RunFailed, Rustic, Status, classify_failure, explain_failure, first_error_line};
use crate::task::TaskRun;

use super::portable::OFFLINE_KEYS;
use super::{confirm, load_job, load_profile};

/// 為這次動詞建立任務，回傳任務與動詞該用的 reporter（已接上任務 log）。
///
/// 沒有 `helper.toml` 的 job（打錯名稱）不建任務，否則會憑空建出 `jobs/<名稱>/`。
/// 建立失敗只印警告，動詞照常執行，只是沒有任務 log 與歷程。
fn begin_task(
    layout: &Layout,
    name: &str,
    kind: TaskKind,
    manual: bool,
    r: Arc<dyn Reporter>,
) -> (Option<Arc<TaskRun>>, Arc<dyn Reporter>) {
    let paths = layout.job(name);
    if !paths.helper_file().is_file() {
        return (None, r);
    }
    match TaskRun::start(&paths, kind, manual) {
        Ok(task) => {
            let wrapped = task.reporter(r);
            (Some(task), wrapped)
        }
        Err(e) => {
            r.info(&format!("⚠ 無法建立任務 log：{e:#}"));
            (None, r)
        }
    }
}

/// 收尾；寫歷程失敗只警告，不蓋掉動詞本身的結果。
///
/// 失敗時先把完整錯誤寫進 log：事前檢查與 verify 的失敗沒有 rustic 輸出，不寫就只剩結尾那行摘要。
/// rustic 執行失敗的錯誤只寫摘要：它帶的 stderr 尾巴已經逐行寫在 log 裡了。
fn finish_task(task: Option<Arc<TaskRun>>, result: &Result<()>) {
    if let Some(task) = task {
        if let Err(e) = result {
            let text = RunFailed::headline_of(e).unwrap_or_else(|| format!("{e:#}"));
            task.line(&text);
        }
        if let Err(e) = task.finish(result) {
            eprintln!("警告：無法寫入任務歷程：{e:#}");
        }
    }
}

/// 動詞用的 `Rustic`：輸出轉給 `r`，有任務時一併寫進任務 log。
fn rustic_for(
    layout: &Layout,
    name: &str,
    r: &Arc<dyn Reporter>,
    task: &Option<Arc<TaskRun>>,
    cancel: Option<&Cancel>,
) -> Rustic {
    let rustic = Rustic::new(layout, name)
        .with_reporter(r.clone())
        .with_cancel(cancel.cloned());
    match task {
        Some(t) => rustic.with_task(t.clone()),
        None => rustic,
    }
}

/// 完整輸出的位置：有任務時是任務 log，否則指向 job 的 `logs` 目錄。
fn full_output_path(layout: &Layout, name: &str, task: &Option<Arc<TaskRun>>) -> PathBuf {
    match task {
        Some(t) => t.log_path(),
        None => layout.job(name).logs_dir(),
    }
}

/// 建立 repository。chunk／pack／compression 只能在這一步決定。
pub fn init(layout: &Layout, name: &str) -> Result<()> {
    init_impl(layout, name, false, None, report::terminal(), true)
}

/// 同 [`init`]，輸出轉給 `r`，可取消。版本警告走 `r.info`，結尾不印 CLI 專用的 export 提示。
pub fn init_with(
    layout: &Layout,
    name: &str,
    manual: bool,
    cancel: Option<Cancel>,
    r: Arc<dyn Reporter>,
) -> Result<()> {
    init_impl(layout, name, manual, cancel, r, false)
}

/// `cli` 為真時是 CLI 的輸出：版本警告印到 stderr（`Terminal::info` 是 stdout），
/// 結尾多一行 export 提示。
fn init_impl(
    layout: &Layout,
    name: &str,
    manual: bool,
    cancel: Option<Cancel>,
    r: Arc<dyn Reporter>,
    cli: bool,
) -> Result<()> {
    let (task, r) = begin_task(layout, name, TaskKind::Init, manual, r);
    let result = init_inner(layout, name, &r, &task, cancel.as_ref(), cli);
    finish_task(task, &result);
    result
}

fn init_inner(
    layout: &Layout,
    name: &str,
    r: &Arc<dyn Reporter>,
    task: &Option<Arc<TaskRun>>,
    cancel: Option<&Cancel>,
    cli: bool,
) -> Result<()> {
    let job = load_job(layout, name)?;
    let profile = load_profile(layout, name)?;
    let paths = layout.job(name);
    profile.check_password_file(&paths.password_file())?;
    check_repository(
        profile
            .repository()
            .ok_or_else(|| anyhow!("{} 沒有 [repository].repository", profile.path.display()))?,
    )?;
    paths.create_dirs()?;

    let rustic = rustic_for(layout, name, r, task, cancel);
    if cli {
        rustic.warn_if_too_old()?;
    } else if let Some(w) = rustic.version_warning() {
        r.info(&w);
    }

    ensure_password_file(&paths, &**r)?;

    // 密碼檔已經在了：之後的失敗都要留下 init 紀錄，GUI 才知道這個 job 的 repository 還沒建立
    let mut site = FailureSite::new("init");
    let result = (|| {
        let args = init_args(&job.init);
        r.info(&format!("執行：rustic -P {} init {}", rustic.profile_path().display(), args.join(" ")));
        let argv: Vec<&str> = std::iter::once("init")
            .chain(args.iter().map(String::as_str))
            .collect();
        let run = rustic.run("init", &argv)?;
        Status::record(&paths, "init", &run)?;
        site.recorded = true;
        run.require_success("rustic init")
    })();
    record_failure(layout, name, &site, result)?;

    export_repo_config(&rustic, &paths.repo_config_json(), &**r, task.as_deref())?;
    let mut done = format!(
        "\n✔ repository 已建立。\n\
         ⚠ {} 遺失就再也打不開這個 repo，rustic 沒有救援機制。",
        paths.password_file().display(),
    );
    if cli {
        done.push_str(&format!(
            "\n現在就執行 `rustic-helper export --job {name}` 把它存到離線位置。"
        ));
    }
    r.info(&done);
    Ok(())
}

/// 沿用既有 repo：把 `password_src` 複製成 job 的密碼檔，再用唯讀的 `rustic cat config` 確認打得開。
///
/// 排程在密碼檔出現後就會開始備份，所以複製之後的任何失敗（含取消）都要把密碼檔刪掉。
/// 目標密碼檔已存在就拒絕，不覆寫（覆寫等於讓原本的 repo 永久打不開）。
/// 成功時刪掉 status.toml 的離線保存紀錄（[`OFFLINE_KEYS`]）：那些紀錄保存的不是這一份密碼。
pub fn adopt_repo(
    layout: &Layout,
    name: &str,
    password_src: &Path,
    cancel: Option<Cancel>,
    r: Arc<dyn Reporter>,
) -> Result<()> {
    let paths = layout.job(name);
    let dest = paths.password_file();
    let mut src = std::fs::File::open(password_src)
        .with_context(|| format!("無法讀取密碼檔 {}", password_src.display()))?;
    paths.create_dirs()?;
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&dest)
        .with_context(|| format!("無法建立 {}（已存在的密碼檔不會被覆寫）", dest.display()))?;
    let copied = std::io::copy(&mut src, &mut out)
        .map(|_| ())
        .with_context(|| format!("複製密碼檔到 {} 失敗", dest.display()));
    drop(out);

    let result = copied.and_then(|()| {
        let rustic = Rustic::new(layout, name)
            .with_reporter(r.clone())
            .with_cancel(cancel);
        r.info(&format!("執行：rustic -P {} cat config", rustic.profile_path().display()));
        let run = rustic.capture("adopt", &["cat", "config"])?;
        run.require_success("rustic cat config")?;
        Status::record_ok_forgetting(&paths, "adopt", &OFFLINE_KEYS)
    });
    match result {
        Ok(()) => {
            r.info("\n✔ 已沿用既有的 repository。");
            Ok(())
        }
        Err(e) => {
            if let Err(rm) = std::fs::remove_file(&dest) {
                return Err(e.context(format!("且無法刪除剛複製的密碼檔 {}：{rm}", dest.display())));
            }
            Err(e)
        }
    }
}

/// helper.toml 的 `[init]`。省略的項目不傳，交給 rustic 用自己的預設。
fn init_args(init: &InitParams) -> Vec<String> {
    let mut args = Vec::new();
    if let Some(v) = &init.chunk_size {
        args.push("--set-chunk-size".to_string());
        args.push(v.clone());
    }
    if let Some(v) = init.compression {
        args.push("--set-compression".to_string());
        args.push(v.to_string());
    }
    if let Some(v) = &init.pack_size {
        // pack size 有 tree 與 data 兩組，備份量幾乎都在 data pack。
        args.push("--set-datapack-size".to_string());
        args.push(v.clone());
    }
    if let Some(f) = init.pack_growfactor {
        args.push("--set-datapack-growfactor".to_string());
        args.push(f.to_string());
    }
    args
}

/// 密碼檔存在就一律保留不動（DESIGN.md §13 防護 5）。
///
/// 覆寫一個既有 repo 的密碼檔，等於讓那個 repo 永久打不開。所以新檔用 `create_new` 寫：
/// 檢查之後另一個行程搶先寫出密碼檔時，這裡失敗而不是蓋掉它。
/// 產生新密碼前先刪掉 status.toml 的離線保存紀錄（[`OFFLINE_KEYS`]）：那些紀錄保存的不是新密碼。
fn ensure_password_file(paths: &JobPaths, r: &dyn Reporter) -> Result<()> {
    let path = &paths.password_file();
    if path.is_file() {
        r.info(&format!(
            "· 沿用既有的密碼檔 {}。\n  要新增金鑰請用 `rustic key add`，不要改這個檔案。",
            path.display()
        ));
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    Status::forget(paths, &OFFLINE_KEYS)?;
    let password = random_password()?;
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .with_context(|| format!("無法建立 {}（已存在的密碼檔不會被覆寫）", path.display()))?;
    if let Err(e) = std::io::Write::write_all(&mut out, format!("{password}\n").as_bytes()) {
        drop(out);
        // 寫到一半的密碼檔會被下一次 init 當成既有密碼沿用
        let rm = std::fs::remove_file(path)
            .err()
            .map(|rm| format!("；且無法刪除寫到一半的檔案：{rm}"))
            .unwrap_or_default();
        bail!("寫入 {} 失敗：{e}{rm}", path.display());
    }
    r.info(&format!("· 已產生新的 repo 密碼：{}", path.display()));
    Ok(())
}

/// 32 bytes 的十六進位字串。
fn random_password() -> Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("取得亂數失敗：{e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// 把 repo config 匯出成可讀性參考（DESIGN.md §4）。
fn export_repo_config(
    rustic: &Rustic,
    dest: &Path,
    r: &dyn Reporter,
    task: Option<&TaskRun>,
) -> Result<()> {
    let run = rustic.capture("cat-config", &["cat", "config"])?;
    if !run.ok() {
        let warning = "⚠ 無法匯出 repo config（不影響備份）";
        eprintln!("{warning}");
        if let Some(t) = task {
            t.line(warning);
        }
        return Ok(());
    }
    write_text(dest, &run.stdout)?;
    r.info(&format!("· repo config 已存到 {}", dest.display()));
    Ok(())
}

/// 首次全量上傳，帶重試迴圈（DESIGN.md §16）。
pub fn seed(layout: &Layout, name: &str, max_attempts: u32) -> Result<()> {
    let (task, r) = begin_task(layout, name, TaskKind::Seed, false, report::terminal());
    let result = seed_inner(layout, name, max_attempts, &r, &task);
    finish_task(task, &result);
    result
}

fn seed_inner(
    layout: &Layout,
    name: &str,
    max_attempts: u32,
    r: &Arc<dyn Reporter>,
    task: &Option<Arc<TaskRun>>,
) -> Result<()> {
    let profile = load_profile(layout, name)?;
    profile.check_sources_exist()?;
    profile.check_iglobs()?;
    let paths = layout.job(name);
    let rustic = rustic_for(layout, name, r, task, None);

    for attempt in 1..=max_attempts {
        r.info(&format!("\n── 種子備份，第 {attempt}/{max_attempts} 次嘗試 ──"));
        let run = rustic.run("seed", &["backup"])?;
        Status::record(&paths, "seed", &run)?;

        if run.ok() {
            report_skipped(&run.stderr, &full_output_path(layout, name, task), &**r);
            r.info("\n✔ 種子備份完成。");
            return Ok(());
        }

        match classify_failure(&run.stderr) {
            // 重試不會有幫助，直接把 rustic 的錯誤原文交出去。
            Retry::Never => return run.require_success("種子備份"),
            _ if attempt == max_attempts => break,
            // 6 小時：每日配額的重置時點無法從錯誤訊息得知，所以不等「到隔天」，
            // 而是一天分四次試 —— 配額一放出來最多浪費 6 小時，而不是浪費一整天。
            Retry::AfterQuotaReset => {
                let wait = Duration::from_secs(6 * 3600);
                r.info(&format!(
                    "\n· 撞到每日上傳配額，等 {} 小時後再試（一天最多試 4 次）。",
                    wait.as_secs() / 3600
                ));
                sleep_with_notice(wait, &**r);
            }
            Retry::Soon => {
                let wait = Duration::from_secs(5 * 60);
                r.info(&format!("\n· 暫時性失敗，{} 分鐘後重試。", wait.as_secs() / 60));
                sleep_with_notice(wait, &**r);
            }
        }
    }
    bail!(
        "種子備份重試 {max_attempts} 次後仍未完成。每一次的完整輸出在 {}。",
        full_output_path(layout, name, task).display()
    )
}

fn sleep_with_notice(d: Duration, r: &dyn Reporter) {
    r.info(&format!("  （現在是 {}，中斷後重跑 seed 會從斷點繼續）", crate::rustic::now_string()));
    std::thread::sleep(d);
}

/// 動詞失敗時要寫進 status.toml 的位置；`recorded` 為 true 代表 rustic 已執行且已由 `Status::record` 記過。
struct FailureSite {
    verb: &'static str,
    recorded: bool,
}

impl FailureSite {
    fn new(verb: &'static str) -> Self {
        Self { verb, recorded: false }
    }
}

/// `result` 失敗且尚未記錄時寫入 `error`；寫入本身失敗不會蓋掉原本的錯誤。
fn record_failure(
    layout: &Layout,
    name: &str,
    site: &FailureSite,
    result: Result<()>,
) -> Result<()> {
    if let Err(e) = &result {
        // 不存在的 job（打錯名稱）沒有 helper.toml；記錄會替它建出 jobs/<名稱>/state/。
        if !site.recorded && layout.job(name).helper_file().is_file() {
            if let Err(rec) = Status::record_error(&layout.job(name), site.verb, &format!("{e:#}")) {
                eprintln!("警告：無法把失敗寫入狀態檔：{rec:#}");
            }
        }
    }
    result
}

/// 增量備份（排程用）。
pub fn backup(layout: &Layout, name: &str, dry_run: bool) -> Result<()> {
    let opts = BackupOpts { dry_run, json_progress: false, manual: false, cancel: None };
    backup_with(layout, name, opts, report::terminal())
}

pub struct BackupOpts {
    /// 試跑不動 repo，不算一次備份，不建任務。
    pub dry_run: bool,
    /// 讓 rustic 把進度改寫成逐行 JSON（`--json-progress`），供 GUI 解析。
    pub json_progress: bool,
    /// 由使用者手動觸發（GUI），而非排程。
    pub manual: bool,
    pub cancel: Option<Cancel>,
}

pub fn backup_with(
    layout: &Layout,
    name: &str,
    opts: BackupOpts,
    r: Arc<dyn Reporter>,
) -> Result<()> {
    let mut site = FailureSite::new("backup");
    let (task, r) = if opts.dry_run {
        (None, r)
    } else {
        begin_task(layout, name, TaskKind::Backup, opts.manual, r)
    };
    let result = backup_inner(layout, name, &opts, &r, &task, &mut site);
    let result = if opts.dry_run {
        result
    } else {
        record_failure(layout, name, &site, result)
    };
    finish_task(task, &result);
    result
}

fn backup_inner(
    layout: &Layout,
    name: &str,
    opts: &BackupOpts,
    r: &Arc<dyn Reporter>,
    task: &Option<Arc<TaskRun>>,
    site: &mut FailureSite,
) -> Result<()> {
    let profile = load_profile(layout, name)?;
    profile.check_sources_exist()?;
    profile.check_iglobs()?;
    let paths = layout.job(name);
    let rustic = rustic_for(layout, name, r, task, opts.cancel.as_ref());
    let mut args = vec!["backup"];
    if opts.dry_run {
        args.push("--dry-run");
    }
    if opts.json_progress {
        // rustic 0.11.4 輸出不是終端機時，沒指定 --progress-interval 只會印開始與結束兩筆進度。
        args.extend(["--json-progress", "--progress-interval", "1s"]);
    }
    let run = rustic.run("backup", &args)?;
    // GUI 的「上次成功備份」會讀 status.toml 的 backup 項。
    if !opts.dry_run {
        Status::record(&paths, "backup", &run)?;
        site.recorded = true;
    }
    run.require_success("備份")?;
    report_skipped(&run.stderr, &full_output_path(layout, name, task), &**r);
    Ok(())
}

/// forget + prune + check。
pub fn maintain(layout: &Layout, name: &str) -> Result<()> {
    maintain_with(layout, name, false, None, report::terminal())
}

pub fn maintain_with(
    layout: &Layout,
    name: &str,
    manual: bool,
    cancel: Option<Cancel>,
    r: Arc<dyn Reporter>,
) -> Result<()> {
    let mut site = FailureSite::new("forget");
    let (task, r) = begin_task(layout, name, TaskKind::Maintain, manual, r);
    let result = maintain_inner(layout, name, &r, &task, cancel.as_ref(), &mut site);
    let result = record_failure(layout, name, &site, result);
    finish_task(task, &result);
    result
}

fn maintain_inner(
    layout: &Layout,
    name: &str,
    r: &Arc<dyn Reporter>,
    task: &Option<Arc<TaskRun>>,
    cancel: Option<&Cancel>,
    site: &mut FailureSite,
) -> Result<()> {
    let profile = load_profile(layout, name)?;
    profile.check_labels(name)?;
    let job = load_job(layout, name)?;
    let paths = layout.job(name);
    let rustic = rustic_for(layout, name, r, task, cancel);
    for (verb, args) in [
        ("forget", vec!["forget"]),
        (
            "prune",
            vec!["prune", "--max-unused", job.prune.max_unused.as_str()],
        ),
        ("check", vec!["check"]),
    ] {
        r.info(&format!("\n── {verb} ──"));
        site.verb = verb;
        site.recorded = false;
        let run = rustic.run(verb, &args)?;
        Status::record(&paths, verb, &run)?;
        site.recorded = true;
        run.require_success(verb)?;
    }
    r.info("\n✔ 維護完成。");
    Ok(())
}

/// 還原演練：從最新快照取回幾個檔案，逐檔比對 SHA256（DESIGN.md §8）。
///
/// 取樣是從**來源路徑**挑檔案而不是從快照列表挑：這樣比對的兩邊一邊是磁碟上的真實
/// 檔案、一邊是 repo 裡的內容，真的驗到了「還原出來的東西跟原檔一樣」。
pub fn verify(layout: &Layout, name: &str, count: usize) -> Result<()> {
    verify_with(layout, name, count, false, None, report::terminal())
}

pub fn verify_with(
    layout: &Layout,
    name: &str,
    count: usize,
    manual: bool,
    cancel: Option<Cancel>,
    r: Arc<dyn Reporter>,
) -> Result<()> {
    let site = FailureSite::new("verify");
    let (task, r) = begin_task(layout, name, TaskKind::Verify, manual, r);
    let mut result = verify_inner(layout, name, count, &r, &task, cancel.as_ref());
    if result.is_ok() {
        result = Status::record_ok(&layout.job(name), "verify");
    }
    let result = record_failure(layout, name, &site, result);
    finish_task(task, &result);
    result
}

fn verify_inner(
    layout: &Layout,
    name: &str,
    count: usize,
    r: &Arc<dyn Reporter>,
    task: &Option<Arc<TaskRun>>,
    cancel: Option<&Cancel>,
) -> Result<()> {
    let profile = load_profile(layout, name)?;
    let rustic = rustic_for(layout, name, r, task, cancel);

    r.info("從來源路徑挑選檔案…");
    let samples = sample_files(&profile.sources(), count * 3, 8 * 1024 * 1024);
    if samples.is_empty() {
        bail!("在來源路徑下找不到可供比對的小檔案");
    }
    // 每次 dump 都要重新啟動 rustic 與 rclone、連上遠端，所以逐檔印出結果。
    r.info(&format!(
        "比對 {count} 個檔案，每個約數秒。候選 {} 個，不在快照裡的會由下一個遞補：",
        samples.len()
    ));

    let mut checked = 0usize;
    let mut mismatched = Vec::new();
    let mut unavailable = 0usize;
    let mut last_failure: Option<(String, Option<PathBuf>)> = None;

    for path in samples {
        if checked >= count {
            break;
        }
        let snapshot_path = path.display().to_string();
        let run = rustic.capture_bytes("dump", &["dump", &format!("latest:{snapshot_path}")])?;
        if !run.status.success() {
            if let Some(msg) = repo_level_dump_failure(&run.stderr, run.log.as_deref()) {
                bail!(msg);
            }
            r.info(&format!("  · {snapshot_path} 不在最新快照裡（被排除規則擋掉，或建立於快照之後）"));
            unavailable += 1;
            last_failure = Some((run.stderr, run.log));
            continue;
        }
        let local = std::fs::read(&path)
            .with_context(|| format!("讀取 {} 失敗", path.display()))?;
        let (a, b) = (sha256(&run.stdout), sha256(&local));
        if a == b {
            r.info(&format!("  ✔ {snapshot_path}"));
        } else {
            r.info(&format!("  ✘ {snapshot_path}\n      快照 {a}\n      磁碟 {b}"));
            mismatched.push(snapshot_path);
        }
        checked += 1;
    }

    if checked == 0 {
        let last = match &last_failure {
            Some((stderr, log)) => format!(
                "\n最後一次 dump 的錯誤：{}{}",
                first_error_line(stderr).unwrap_or_default(),
                log_suffix(log.as_deref())
            ),
            None => String::new(),
        };
        bail!(
            "取樣到的 {} 個檔案全都不在最新快照裡，無法驗證。\n\
             可能是還沒跑過 backup，也可能是快照裡的路徑形式與來源路徑不同。\n\
             用 `rustic -P {name} ls latest` 看快照裡實際的路徑長什麼樣。{last}",
            unavailable
        );
    }
    if !mismatched.is_empty() {
        bail!(
            "{} 個檔案的內容與快照不一致。\n\
             若這些檔案在最新快照之後改過，不一致是正常的：先跑一次 backup 再 verify。\n\
             沒改過卻不一致，代表 repo 或還原路徑有問題，先別依賴這份備份。",
            mismatched.len()
        );
    }
    if let Some(t) = task {
        t.set_summary(format!("{checked}/{checked} 相符"));
    }
    r.info(&format!("\n✔ 比對了 {checked} 個檔案，內容全部一致。"));
    Ok(())
}

/// dump 失敗的原因認得出是 repo 層級（密碼錯、授權失效、remote 不存在…）時回傳要給使用者的訊息；
/// 認不出來回傳 `None`，由呼叫端當成「這個檔案不在快照裡」。
fn repo_level_dump_failure(stderr: &str, log: Option<&Path>) -> Option<String> {
    let plain = explain_failure(stderr)?;
    Some(format!("{plain}（rustic dump 失敗{}）", log_suffix(log)))
}

fn log_suffix(log: Option<&Path>) -> String {
    match log {
        Some(p) => format!("，log：{}", p.display()),
        None => String::new(),
    }
}

/// 移除一個 job（DESIGN.md §8）。
pub fn remove(layout: &Layout, name: &str, assume_yes: bool) -> Result<()> {
    super::require_job_dir(layout, name)?;
    let paths = layout.job(name);
    let profile = layout.rustic_profile(name);

    println!("將移除：");
    println!("  · {}（含密碼檔與快取）", paths.dir().display());
    println!("  · {}", profile.display());
    println!("\n遠端的 repository 不會被動到 —— 要刪掉資料請自己動手。");
    println!("⚠ 密碼檔一起消失，之後就再也打不開那個 repo 了。");

    if !assume_yes && !confirm("確定移除？", false)? {
        println!("已中止。");
        return Ok(());
    }

    for p in remove_job(layout, name)? {
        println!("· 已刪除 {}", p.display());
    }
    Ok(())
}

/// 刪除 job 目錄與 rustic profile，回傳實際刪掉的路徑。不詢問。
pub fn remove_job(layout: &Layout, name: &str) -> Result<Vec<PathBuf>> {
    super::require_job_dir(layout, name)?;
    let paths = layout.job(name);
    let profile = layout.rustic_profile(name);
    let mut removed = Vec::new();
    if profile.exists() {
        std::fs::remove_file(&profile)?;
        removed.push(profile);
    }
    if paths.dir().exists() {
        std::fs::remove_dir_all(paths.dir())?;
        removed.push(paths.dir().to_path_buf());
    }
    Ok(removed)
}

/// 從 rustic 的輸出裡撈出讀取失敗的檔案數（DESIGN.md §11）。
///
/// 不支援 VSS 的唯一行為改變就是「被獨占鎖定的檔案讀不到」。這個數字異常增長，
/// 代表有東西常駐鎖檔。
fn report_skipped(stderr: &str, full_output: &Path, r: &dyn Reporter) {
    let skipped: Vec<&str> = stderr
        .lines()
        .filter(|l| {
            let lower = l.to_lowercase();
            lower.contains("warn")
                && (lower.contains("ignoring")
                    || lower.contains("permission denied")
                    || lower.contains("being used by another process")
                    || lower.contains("access is denied"))
        })
        .collect();

    if skipped.is_empty() {
        return;
    }
    r.info(&format!("\n· 有 {} 個檔案沒有進到快照：", skipped.len()));
    for line in skipped.iter().take(10) {
        r.info(&format!("    {}", line.trim()));
    }
    if skipped.len() > 10 {
        r.info(&format!(
            "    …另有 {} 筆，完整內容在 {}",
            skipped.len() - 10,
            full_output.display()
        ));
    }
    r.info("  （不支援 VSS，被獨占鎖定的檔案讀不到。這個數字異常增長代表有東西常駐鎖檔。）");
}

fn sha256(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// 從來源路徑裡挑幾個夠小的檔案。
///
/// 走訪有上限，不會為了挑 5 個檔案掃過 10 TB。
fn sample_files(sources: &[String], want: usize, max_size: u64) -> Vec<PathBuf> {
    const MAX_VISITED: usize = 20_000;
    let mut out = Vec::new();
    let mut visited = 0usize;
    let mut queue: Vec<PathBuf> = sources.iter().map(|s| canonical_source(s)).collect();

    while let Some(dir) = queue.pop() {
        if out.len() >= want || visited >= MAX_VISITED {
            break;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            visited += 1;
            if visited >= MAX_VISITED || out.len() >= want {
                break;
            }
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                queue.push(entry.path());
            } else if meta.is_file() && meta.len() > 0 && meta.len() <= max_size {
                out.push(entry.path());
            }
        }
    }
    out
}

/// 來源路徑換成磁碟上實際的大小寫。
///
/// rustic 備份前會把來源路徑 canonicalize（rustic_core 0.13.0 snapshotfile.rs 的
/// `PathList::sanitize`），快照裡存的是磁碟上的實際名稱；`dump` 找路徑時逐段比對名稱，
/// 區分大小寫（blob/tree.rs 的 `Tree::node_from_path`）。profile 寫 `D:\abyss`、
/// 磁碟上是 `D:\Abyss` 時，不先換掉就一個檔案都取不到。
fn canonical_source(source: &str) -> PathBuf {
    match std::fs::canonicalize(source) {
        Ok(p) => strip_verbatim(p),
        Err(_) => PathBuf::from(source),
    }
}

/// `std::fs::canonicalize` 在 Windows 上回傳 `\\?\D:\…`，去掉前綴讓輸出與快照路徑同形。
fn strip_verbatim(path: PathBuf) -> PathBuf {
    let s = path.to_string_lossy().into_owned();
    match s.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        _ => path,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 失敗代表 remove_job 沒刪掉 profile 或 job 目錄，或回報的路徑與實際刪掉的不符。
    #[test]
    fn remove_job_deletes_profile_and_dir() {
        let (_d, layout) = crate::test_support::job_fixture("j");
        let paths = layout.job("j");
        paths.create_dirs().unwrap();
        std::fs::write(paths.helper_file(), "").unwrap();
        let removed = remove_job(&layout, "j").unwrap();
        assert_eq!(removed, vec![layout.rustic_profile("j"), paths.dir().to_path_buf()]);
        assert!(!layout.rustic_profile("j").exists());
        assert!(!paths.dir().exists());
        assert!(remove_job(&layout, "j").is_err());
    }

    /// 前綴沒去掉時，verify 印出的路徑和 `rustic ls` 對不上；UNC 被誤砍則路徑壞掉。
    #[test]
    fn strip_verbatim_only_touches_disk_prefixes() {
        assert_eq!(strip_verbatim(PathBuf::from(r"\\?\D:\Abyss")), PathBuf::from(r"D:\Abyss"));
        assert_eq!(
            strip_verbatim(PathBuf::from(r"\\?\UNC\nas\share")),
            PathBuf::from(r"\\?\UNC\nas\share")
        );
        assert_eq!(strip_verbatim(PathBuf::from("/home/u")), PathBuf::from("/home/u"));
    }
    /// init 參數一旦傳錯，repo 就得整個重建才改得回來。
    #[test]
    fn init_args_map_every_field_to_its_rustic_flag() {
        let args = init_args(&InitParams {
            chunk_size: Some("2MiB".to_string()),
            pack_size: Some("128MiB".to_string()),
            pack_growfactor: Some(32),
            compression: Some(1),
        });
        assert_eq!(
            args,
            vec![
                "--set-chunk-size",
                "2MiB",
                "--set-compression",
                "1",
                "--set-datapack-size",
                "128MiB",
                "--set-datapack-growfactor",
                "32",
            ]
        );
    }

    /// 沒給的參數就不要傳，讓 rustic 用自己的預設。
    #[test]
    fn empty_init_section_produces_no_init_args() {
        assert!(init_args(&InitParams::default()).is_empty());
    }

    #[test]
    fn sha256_matches_known_value() {
        assert_eq!(
            sha256(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    /// `jobs/j/helper.toml` 存在、profile 不存在的 layout。
    fn layout_with_job(dir: &Path) -> Layout {
        let layout = Layout::new(dir.join("root"), dir.join("cfg"));
        let paths = layout.job("j");
        std::fs::create_dir_all(paths.dir()).unwrap();
        std::fs::write(paths.helper_file(), "").unwrap();
        layout
    }

    fn layout_with_profile(dir: &Path, sources: &str) -> Layout {
        let layout = layout_with_job(dir);
        std::fs::create_dir_all(layout.rustic_config_dir()).unwrap();
        std::fs::write(
            layout.rustic_profile("j"),
            format!("[[backup.snapshots]]\nsources = [{sources}]\n"),
        )
        .unwrap();
        layout
    }

    /// 失敗代表 D: 沒接上時排程備份失敗了，status.toml 卻還記著上次成功。
    #[test]
    fn backup_records_precheck_failure() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("沒有這個來源");
        let layout = layout_with_profile(dir.path(), &format!("{:?}", missing.display().to_string()));
        assert!(backup(&layout, "j", false).is_err());
        let s = Status::try_load(&layout.job("j")).unwrap().unwrap();
        assert_ne!(s.last["backup"].exit_code, 0);
        assert!(s.last["backup"].error.as_deref().unwrap().contains("來源路徑不存在"));
    }

    /// 失敗代表找不到可比對的檔案時，verify 的失敗沒有記進 status.toml。
    #[test]
    fn verify_records_failure_when_no_samples() {
        let dir = tempfile::tempdir().unwrap();
        let empty = dir.path().join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        let layout = layout_with_profile(dir.path(), &format!("{:?}", empty.display().to_string()));
        assert!(verify(&layout, "j", 5).is_err());
        let s = Status::try_load(&layout.job("j")).unwrap().unwrap();
        assert_ne!(s.last["verify"].exit_code, 0);
        assert!(s.last["verify"].error.as_deref().unwrap().contains("找不到可供比對的小檔案"));
    }

    /// 失敗代表 profile 不存在時 verify 沒有留下紀錄。
    #[test]
    fn verify_records_missing_profile() {
        let dir = tempfile::tempdir().unwrap();
        let layout = layout_with_job(dir.path());
        assert!(verify(&layout, "j", 5).is_err());
        let s = Status::try_load(&layout.job("j")).unwrap().unwrap();
        assert!(s.last["verify"].error.as_deref().unwrap().contains("不存在"));
    }

    /// 失敗代表維護在第一步之前就失敗時，status.toml 的 forget 紀錄沒有錯誤。
    #[test]
    fn maintain_records_precheck_failure_under_forget() {
        let dir = tempfile::tempdir().unwrap();
        let layout = layout_with_job(dir.path());
        assert!(maintain(&layout, "j").is_err());
        let s = Status::try_load(&layout.job("j")).unwrap().unwrap();
        assert_ne!(s.last["forget"].exit_code, 0);
        assert!(s.last["forget"].error.is_some());
    }

    /// 失敗代表打錯 job 名稱跑 backup 會憑空建出 jobs/<名稱>/，之後被當成一個 job。
    #[test]
    fn failure_on_unknown_job_creates_no_job_dir() {
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout::new(dir.path().join("root"), dir.path().join("cfg"));
        assert!(backup(&layout, "typo", false).is_err());
        assert!(!layout.job("typo").dir().exists());
    }

    /// 失敗代表密碼錯、授權失效這類 repo 層級的錯誤被 verify 當成「檔案不在快照裡」，
    /// 或一般的路徑找不到被誤報成 repo 壞掉。
    #[test]
    fn dump_failure_tells_repo_level_errors_from_missing_paths() {
        let log = Path::new("state/dump-1.log");
        let wrong_password =
            "[ERROR] error: C002: No suitable key found for the given password.";
        assert_eq!(
            repo_level_dump_failure(wrong_password, Some(log)).as_deref(),
            Some(format!("repo 密碼錯誤（rustic dump 失敗，log：{}）", log.display()).as_str())
        );
        let auth = "oauth2: cannot fetch token: \"invalid_grant\"";
        assert!(
            repo_level_dump_failure(auth, None)
                .unwrap()
                .starts_with("Google Drive 授權已失效")
        );
        let missing = "[ERROR] error: path /src/a.txt not found in snapshot";
        assert_eq!(repo_level_dump_failure(missing, Some(log)), None);
    }

    /// 不做任何事的 reporter。
    struct Quiet;
    impl Reporter for Quiet {
        fn info(&self, _text: &str) {}
        fn rustic_line(&self, _stream: crate::report::Stream, _line: &str) {}
    }

    fn quiet() -> Arc<dyn Reporter> {
        Arc::new(Quiet)
    }

    /// 失敗代表事前檢查的失敗（來源不存在）沒有進歷程，GUI 的格子會少一個紅格。
    #[test]
    fn preflight_failure_is_a_failed_task() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("沒有這個來源");
        let layout = layout_with_profile(dir.path(), &format!("{:?}", missing.display().to_string()));
        let opts = BackupOpts { dry_run: false, json_progress: false, manual: true, cancel: None };
        let err = backup_with(&layout, "j", opts, quiet()).unwrap_err();

        let history = crate::history::load(&layout.job("j")).unwrap();
        assert_eq!(history.records.len(), 1);
        let rec = &history.records[0];
        assert_eq!(rec.kind, TaskKind::Backup);
        assert_eq!(rec.result, crate::history::TaskResult::Failed);
        assert!(rec.manual);
        assert_eq!(rec.reason.as_deref(), explain_failure(&format!("{err:#}")));
        assert!(rec.reason.is_some());
        let log = std::fs::read_to_string(layout.job("j").dir().join(&rec.log)).unwrap();
        assert!(log.contains("以下來源路徑不存在"), "{log}");
    }

    /// 失敗代表 rustic 失敗時，錯誤帶的 stderr 尾巴又在任務 log 末尾重複一次，
    /// 或摘要那行沒寫進 log。
    #[test]
    fn rustic_failure_tail_is_not_repeated_in_task_log() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        let layout = layout_with_profile(dir.path(), &format!("{:?}", src.display().to_string()));
        let _fake = crate::test_support::FakeRustic::new(&[], &["[ERROR] boom"], 1);
        let opts = BackupOpts { dry_run: false, json_progress: false, manual: true, cancel: None };
        let err = backup_with(&layout, "j", opts, quiet()).unwrap_err();
        assert!(format!("{err:#}").contains("[ERROR] boom"), "錯誤本身仍要帶 stderr 尾巴");

        let history = crate::history::load(&layout.job("j")).unwrap();
        let log = std::fs::read_to_string(layout.job("j").dir().join(&history.records[0].log)).unwrap();
        assert_eq!(log.matches("[ERROR] boom").count(), 1, "{log}");
        assert!(log.contains("備份 失敗（exit code 1）。"), "{log}");
        assert!(!log.contains("完整輸出："), "{log}");
    }

    /// 失敗代表打錯 job 名稱也會建出 jobs/<名稱>/ 與歷程。
    #[test]
    fn unknown_job_creates_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout::new(dir.path().join("root"), dir.path().join("cfg"));
        assert!(maintain_with(&layout, "nope", false, None, quiet()).is_err());
        assert!(!layout.job("nope").dir().exists());
    }

    /// 失敗代表 dry-run 也被當成一次備份記進歷程或 status.toml，GUI 會把試跑時間顯示成上次成功備份。
    #[test]
    fn dry_run_is_not_a_task() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        let layout = layout_with_profile(dir.path(), &format!("{:?}", src.display().to_string()));
        let _fake = crate::test_support::FakeRustic::new(&["ok"], &[], 0);
        let opts = BackupOpts { dry_run: true, json_progress: false, manual: false, cancel: None };
        backup_with(&layout, "j", opts, quiet()).unwrap();
        assert!(crate::history::load(&layout.job("j")).unwrap().records.is_empty());
        assert!(Status::load(&layout.job("j")).last.is_empty());
    }

    /// 放著密碼檔的 tempdir 與檔案路徑。
    fn password_src(dir: &Path) -> PathBuf {
        let src = dir.join("src-password");
        std::fs::write(&src, "secret\n").unwrap();
        src
    }

    /// 失敗代表打不開的既有 repo 留下了複製進來的密碼檔，排程會把它當成已 init。
    #[test]
    fn adopt_repo_rolls_back_password_on_failure() {
        let (dir, layout) = crate::test_support::job_fixture("j");
        let src = password_src(dir.path());
        let _fake = crate::test_support::FakeRustic::new(&[], &["[ERROR] wrong password"], 1);
        assert!(adopt_repo(&layout, "j", &src, None, quiet()).is_err());
        assert!(!layout.job("j").password_file().exists());
        assert!(!Status::load(&layout.job("j")).last.contains_key("adopt"));
    }

    /// 失敗代表沿用既有 repo 時蓋掉了已存在的密碼檔，或拒絕時順手把它刪了。
    #[test]
    fn adopt_repo_never_overwrites_password() {
        let (dir, layout) = crate::test_support::job_fixture("j");
        let src = password_src(dir.path());
        let paths = layout.job("j");
        std::fs::create_dir_all(paths.secrets_dir()).unwrap();
        std::fs::write(paths.password_file(), "old\n").unwrap();
        let _fake = crate::test_support::FakeRustic::new(&["ok"], &[], 0);
        assert!(adopt_repo(&layout, "j", &src, None, quiet()).is_err());
        assert_eq!(std::fs::read_to_string(paths.password_file()).unwrap(), "old\n");
    }

    /// 失敗代表成功沿用後 status.toml 沒有 adopt 紀錄，doctor 不會在密碼檔遺失時警告。
    #[test]
    fn adopt_repo_records_status() {
        let (dir, layout) = crate::test_support::job_fixture("j");
        let src = password_src(dir.path());
        let _fake = crate::test_support::FakeRustic::new(&["ok"], &[], 0);
        adopt_repo(&layout, "j", &src, None, quiet()).unwrap();
        assert!(Status::load(&layout.job("j")).last.contains_key("adopt"));
        assert_eq!(std::fs::read_to_string(layout.job("j").password_file()).unwrap(), "secret\n");
    }

    /// 失敗代表密碼來源不存在時還是在 job 底下留下空的密碼檔。
    #[test]
    fn adopt_repo_missing_source_leaves_nothing() {
        let (dir, layout) = crate::test_support::job_fixture("j");
        let _fake = crate::test_support::FakeRustic::new(&["ok"], &[], 0);
        assert!(adopt_repo(&layout, "j", &dir.path().join("none"), None, quiet()).is_err());
        assert!(!layout.job("j").password_file().exists());
    }

    /// status.toml 裡放好 export、import、export-mark 與 backup 四筆成功紀錄。
    fn seed_offline_records(paths: &crate::paths::JobPaths) {
        for verb in ["export", "import", "export-mark", "backup"] {
            Status::record_ok(paths, verb).unwrap();
        }
    }

    fn offline_keys_left(paths: &crate::paths::JobPaths) -> Vec<String> {
        let s = Status::load(paths);
        OFFLINE_KEYS.iter().filter(|k| s.last.contains_key(**k)).map(|k| k.to_string()).collect()
    }

    /// 失敗代表產生新密碼檔後，status.toml 還留著上一份密碼的離線保存紀錄（GUI 不再提醒，
    /// 備份包裡卻是另一份密碼），或沿用既有密碼檔時誤刪了紀錄、碰了其他紀錄。
    #[test]
    fn new_password_file_forgets_offline_records() {
        let (_d, layout) = crate::test_support::job_fixture("j");
        let paths = layout.job("j");
        seed_offline_records(&paths);
        ensure_password_file(&paths, &Quiet).unwrap();
        assert!(paths.password_file().is_file());
        assert_eq!(offline_keys_left(&paths), Vec::<String>::new());
        assert!(Status::load(&paths).last.contains_key("backup"));

        seed_offline_records(&paths);
        let before = std::fs::read_to_string(paths.password_file()).unwrap();
        ensure_password_file(&paths, &Quiet).unwrap();
        assert_eq!(std::fs::read_to_string(paths.password_file()).unwrap(), before);
        assert_eq!(offline_keys_left(&paths).len(), 3);
    }

    /// 失敗代表沿用既有 repo 成功後還留著上一份密碼的離線保存紀錄，或沿用失敗（密碼檔已撤回）時
    /// 動了原本的紀錄。
    #[test]
    fn adopt_repo_forgets_offline_records_only_on_success() {
        let (dir, layout) = crate::test_support::job_fixture("j");
        let src = password_src(dir.path());
        let paths = layout.job("j");
        seed_offline_records(&paths);
        {
            let _fake = crate::test_support::FakeRustic::new(&[], &["[ERROR] wrong password"], 1);
            assert!(adopt_repo(&layout, "j", &src, None, quiet()).is_err());
        }
        assert_eq!(offline_keys_left(&paths).len(), 3);

        let _fake = crate::test_support::FakeRustic::new(&["ok"], &[], 0);
        adopt_repo(&layout, "j", &src, None, quiet()).unwrap();
        assert_eq!(offline_keys_left(&paths), Vec::<String>::new());
        let s = Status::load(&paths);
        assert!(s.last.contains_key("adopt") && s.last.contains_key("backup"));
    }

    /// 用 default 模板建立 job `j`（remote repo，通過 init 的事前檢查）。
    fn created_job(dir: &Path) -> Layout {
        use crate::job::Schedule;
        use crate::template::Template;
        let layout = Layout::new(dir.join("root"), dir.join("cfg"));
        let template = Template::find("default").unwrap();
        let (init, max_unused) = template.helper_defaults();
        let job = super::super::new::NewJob {
            template,
            name: "j".into(),
            sources: vec![dir.join("src").display().to_string()],
            remote: "r".into(),
            repo_path: super::super::new::default_repo_path(template, "j"),
            backup: Schedule::parse("daily 02:00").unwrap(),
            maintain: super::super::new::default_maintain(),
            init,
            max_unused,
        };
        super::super::new::create_job(&layout, &job).unwrap();
        layout
    }

    /// 失敗代表密碼檔產生之後、rustic 執行之前就失敗（含中止）的 init 沒有記進 status.toml：
    /// GUI 會把留下密碼檔的 job 當成已建立 repository，不再提供重新建立。
    #[test]
    fn init_failure_after_password_is_recorded() {
        let dir = tempfile::tempdir().unwrap();
        let layout = created_job(dir.path());
        let _fake = crate::test_support::FakeRustic::new(&["ok"], &[], 0);
        let cancel = Cancel::new();
        cancel.cancel();
        assert!(init_with(&layout, "j", true, Some(cancel), quiet()).is_err());
        let paths = layout.job("j");
        assert!(paths.password_file().is_file());
        let s = Status::try_load(&paths).unwrap().unwrap();
        assert_ne!(s.last["init"].exit_code, 0);
    }

    /// 失敗代表失敗的 dry-run 蓋掉 status.toml 裡上一次真正備份的紀錄。
    #[test]
    fn failed_dry_run_leaves_status_alone() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        let layout = layout_with_profile(dir.path(), &format!("{:?}", src.display().to_string()));
        let _fake = crate::test_support::FakeRustic::new(&[], &["[ERROR] boom"], 1);
        let opts = BackupOpts { dry_run: true, json_progress: false, manual: false, cancel: None };
        assert!(backup_with(&layout, "j", opts, quiet()).is_err());
        assert!(Status::load(&layout.job("j")).last.is_empty());
    }
}
