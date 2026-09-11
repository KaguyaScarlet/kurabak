//! 真正會動到 repo 的動詞：`init`、`seed`、`backup`、`maintain`、`verify`，
//! 以及把任意指令轉發給 rustic 的 `rustic`。

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::job::Job;
use crate::paths::Layout;
use crate::rustic::{Retry, Rustic, Status, classify_failure};
use crate::template::InitParams;

use super::{Loaded, confirm, load};

/// 建立 repository。chunk／pack／compression 只能在這一步決定。
pub fn init(layout: &Layout, name: &str) -> Result<()> {
    let loaded = load(layout, name)?;
    let Loaded { job, template } = &loaded;
    let paths = layout.job(&job.name);
    paths.create_dirs()?;

    let rustic = Rustic::for_job(job, layout)?;
    rustic.ensure_profile_exists()?;
    rustic.warn_if_too_old(&template.min_rustic_version)?;

    ensure_password_file(&paths.password_file())?;
    lock_jobs_dir(layout);

    let args = init_args(job, &template.init);
    println!("執行：rustic -P {} init {}", rustic.profile_path().display(), args.join(" "));
    let argv: Vec<&str> = std::iter::once("init")
        .chain(args.iter().map(String::as_str))
        .collect();
    let run = rustic.run("init", &argv)?;
    Status::record(&paths, "init", &run)?;
    run.require_success("rustic init")?;

    export_repo_config(&rustic, &paths.repo_config_json())?;
    println!(
        "\n✔ repository 已建立。\n\
         ⚠ {} 遺失就再也打不開這個 repo，rustic 沒有救援機制。\n\
           現在就執行 `rustic-helper export --job {}` 把它存到離線位置。",
        paths.password_file().display(),
        job.name
    );
    Ok(())
}

/// init 參數：job.toml 的值優先，其次模板，都沒有就交給 rustic 用自己的預設。
fn init_args(job: &Job, template_init: &InitParams) -> Vec<String> {
    let mut args = Vec::new();
    let chunk = job
        .chunk_size
        .clone()
        .or_else(|| template_init.chunk_size.as_ref().map(|d| d.value.clone()));
    if let Some(v) = chunk {
        args.push("--set-chunk-size".to_string());
        args.push(v);
    }
    let compression = job
        .compression
        .or_else(|| template_init.compression.as_ref().map(|d| d.value));
    if let Some(v) = compression {
        args.push("--set-compression".to_string());
        args.push(v.to_string());
    }
    let pack = job
        .pack_size
        .clone()
        .or_else(|| template_init.pack_size.as_ref().map(|d| d.value.clone()));
    if let Some(v) = pack {
        // pack size 有 tree 與 data 兩組，備份量幾乎都在 data pack。
        args.push("--set-datapack-size".to_string());
        args.push(v);
    }
    if let Some(f) = template_init.pack_growfactor.as_ref().map(|d| d.value) {
        args.push("--set-datapack-growfactor".to_string());
        args.push(f.to_string());
    }
    args
}

/// 密碼檔存在就一律保留不動（DESIGN.md §13 防護 5）。
///
/// 覆寫一個既有 repo 的密碼檔，等於讓那個 repo 永久打不開。
fn ensure_password_file(path: &Path) -> Result<()> {
    if path.is_file() {
        println!(
            "· 沿用既有的密碼檔 {}。\n  要新增金鑰請用 `rustic key add`，不要改這個檔案。",
            path.display()
        );
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let password = random_password()?;
    crate::generate::write_text(path, &format!("{password}\n"))?;
    println!("· 已產生新的 repo 密碼：{}", path.display());
    Ok(())
}

/// 密碼檔一落地就鎖住 jobs 目錄（DESIGN.md §10）。
///
/// 鎖在 `jobs` 這一層，靠 `(OI)(CI)` 繼承到每個 job 的 `secrets\`。失敗只警告不中止：
/// repo 已經建好了，為了 ACL 讓 init 整個失敗只會留下更難收拾的半成品。
fn lock_jobs_dir(layout: &Layout) {
    if !cfg!(windows) {
        return;
    }
    match crate::acl::lock(&layout.jobs_dir(), &crate::schedule::current_user()) {
        Ok(()) => println!("· 已鎖定 {}，其他使用者讀不到密碼檔", layout.jobs_dir().display()),
        Err(e) => eprintln!(
            "⚠ 鎖定 {} 失敗：{e:#}\n  機器上的其他使用者現在讀得到 repo 密碼。\n  \
             排除問題後執行 `rustic-helper lock-acl`。",
            layout.jobs_dir().display()
        ),
    }
}

/// 32 bytes 的十六進位字串。
fn random_password() -> Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("取得亂數失敗：{e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// 把 repo config 匯出成可讀性參考（DESIGN.md §4）。
fn export_repo_config(rustic: &Rustic, dest: &Path) -> Result<()> {
    let run = rustic.capture("cat-config", &["cat", "config"])?;
    if !run.ok() {
        eprintln!("⚠ 無法匯出 repo config（不影響備份）");
        return Ok(());
    }
    crate::generate::write_text(dest, &run.stdout)?;
    println!("· repo config 已存到 {}", dest.display());
    Ok(())
}

/// 首次全量上傳，帶重試迴圈（DESIGN.md §16）。
pub fn seed(layout: &Layout, name: &str, max_attempts: u32) -> Result<()> {
    let loaded = load(layout, name)?;
    let Loaded { job, .. } = &loaded;
    let paths = layout.job(&job.name);
    job.validate_sources_exist()?;

    let rustic = Rustic::for_job(job, layout)?;
    rustic.ensure_profile_exists()?;

    for attempt in 1..=max_attempts {
        println!("\n── 種子備份，第 {attempt}/{max_attempts} 次嘗試 ──");
        let run = rustic.run("seed", &["backup"])?;
        Status::record(&paths, "seed", &run)?;

        if run.ok() {
            report_skipped(&run.stderr);
            println!("\n✔ 種子備份完成。");
            return Ok(());
        }

        match classify_failure(&run.stderr) {
            // 重試不會有幫助，直接把 rustic 的錯誤原文交出去。
            Retry::Never => return run.require_success("種子備份"),
            // 6 小時：每日配額的重置時點無法從錯誤訊息得知，所以不等「到隔天」，
            // 而是一天分四次試 —— 配額一放出來最多浪費 6 小時，而不是浪費一整天。
            Retry::AfterQuotaReset => {
                let wait = Duration::from_secs(6 * 3600);
                println!(
                    "\n· 撞到每日上傳配額，等 {} 小時後再試（一天最多試 4 次）。",
                    wait.as_secs() / 3600
                );
                sleep_with_notice(wait);
            }
            Retry::Soon => {
                let wait = Duration::from_secs(5 * 60);
                println!("\n· 暫時性失敗，{} 分鐘後重試。", wait.as_secs() / 60);
                sleep_with_notice(wait);
            }
        }
    }
    bail!("種子備份重試 {max_attempts} 次後仍未完成。state\\ 裡有每一次的完整輸出。")
}

fn sleep_with_notice(d: Duration) {
    println!("  （現在是 {}，中斷後重跑 seed 會從斷點繼續）", crate::rustic::now_string());
    std::thread::sleep(d);
}

/// 增量備份（排程用）。
pub fn backup(layout: &Layout, name: &str, dry_run: bool) -> Result<()> {
    let loaded = load(layout, name)?;
    let Loaded { job, .. } = &loaded;
    let paths = layout.job(&job.name);
    job.validate_sources_exist()?;

    let rustic = Rustic::for_job(job, layout)?;
    let mut args = vec!["backup"];
    if dry_run {
        args.push("--dry-run");
    }
    let run = rustic.run("backup", &args)?;
    Status::record(&paths, "backup", &run)?;
    run.require_success("備份")?;
    report_skipped(&run.stderr);
    Ok(())
}

/// forget + prune + check。
pub fn maintain(layout: &Layout, name: &str) -> Result<()> {
    let loaded = load(layout, name)?;
    let Loaded { job, .. } = &loaded;
    let paths = layout.job(&job.name);

    let rustic = Rustic::for_job(job, layout)?;
    for (verb, args) in [
        ("forget", vec!["forget"]),
        ("prune", vec!["prune"]),
        ("check", vec!["check"]),
    ] {
        println!("\n── {verb} ──");
        let run = rustic.run(verb, &args)?;
        Status::record(&paths, verb, &run)?;
        run.require_success(verb)?;
    }
    println!("\n✔ 維護完成。");
    Ok(())
}

/// 還原演練：從最新快照取回幾個檔案，逐檔比對 SHA256（DESIGN.md §8）。
///
/// 取樣是從**來源路徑**挑檔案而不是從快照列表挑：這樣比對的兩邊一邊是磁碟上的真實
/// 檔案、一邊是 repo 裡的內容，真的驗到了「還原出來的東西跟原檔一樣」。
pub fn verify(layout: &Layout, name: &str, count: usize) -> Result<()> {
    let loaded = load(layout, name)?;
    let Loaded { job, .. } = &loaded;
    let rustic = Rustic::for_job(job, layout)?;
    rustic.ensure_profile_exists()?;

    let samples = sample_files(&job.sources, count * 3, 8 * 1024 * 1024);
    if samples.is_empty() {
        bail!("在來源路徑下找不到可供比對的小檔案");
    }

    let mut checked = 0usize;
    let mut mismatched = Vec::new();
    let mut unavailable = Vec::new();

    for path in samples {
        if checked >= count {
            break;
        }
        let snapshot_path = path.display().to_string();
        let run = rustic.capture_bytes("dump", &["dump", &format!("latest:{snapshot_path}")])?;
        if !run.status.success() {
            unavailable.push(snapshot_path);
            continue;
        }
        let local = std::fs::read(&path)
            .with_context(|| format!("讀取 {} 失敗", path.display()))?;
        let (a, b) = (sha256(&run.stdout), sha256(&local));
        if a == b {
            println!("  ✔ {snapshot_path}");
        } else {
            println!("  ✘ {snapshot_path}\n      快照 {a}\n      磁碟 {b}");
            mismatched.push(snapshot_path);
        }
        checked += 1;
    }

    for p in &unavailable {
        println!("  · {p} 不在最新快照裡（被排除規則擋掉，或建立於快照之後）");
    }

    if checked == 0 {
        bail!(
            "取樣到的 {} 個檔案全都不在最新快照裡，無法驗證。\n\
             可能是還沒跑過 backup，也可能是快照裡的路徑形式與來源路徑不同。\n\
             用 `rustic-helper rustic --job {name} -- ls latest` 看快照裡實際的路徑長什麼樣。",
            unavailable.len()
        );
    }
    if !mismatched.is_empty() {
        bail!(
            "{} 個檔案的內容與快照不一致。這代表 repo 或還原路徑有問題，先別依賴這份備份。",
            mismatched.len()
        );
    }
    println!("\n✔ 比對了 {checked} 個檔案，內容全部一致。");
    Ok(())
}

/// 把任意指令轉發給 rustic，保留手動逃生口（DESIGN.md 決策 10）。
pub fn forward(layout: &Layout, name: &str, args: &[String]) -> Result<()> {
    let loaded = load(layout, name)?;
    let rustic = Rustic::for_job(&loaded.job, layout)?;
    let argv: Vec<&str> = args.iter().map(String::as_str).collect();
    let run = rustic.run("rustic", &argv)?;
    if !run.ok() {
        std::process::exit(run.status.code().unwrap_or(1));
    }
    Ok(())
}

/// 移除一個 job（DESIGN.md §8）。
pub fn remove(layout: &Layout, name: &str, assume_yes: bool) -> Result<()> {
    let loaded = load(layout, name)?;
    let job = &loaded.job;
    let paths = layout.job(name);
    let profile = layout.rustic_profile(job.profile());

    println!("將移除：");
    println!("  · {}（含密碼檔與快取）", paths.dir().display());
    println!("  · {}", profile.display());
    println!("  · 排程工作 {} 與 {}", job.backup_task_name(), job.maintain_task_name());
    println!("\n遠端的 repository 不會被動到 —— 要刪掉資料請自己動手。");
    println!("⚠ 密碼檔一起消失，之後就再也打不開那個 repo 了。");

    if !assume_yes && !confirm("確定移除？", false)? {
        println!("已中止。");
        return Ok(());
    }

    for task in [job.backup_task_name(), job.maintain_task_name()] {
        if crate::schedule::exists(&task) {
            crate::schedule::unregister(&task)?;
            println!("· 已移除排程工作 {task}");
        }
    }
    if profile.exists() {
        std::fs::remove_file(&profile)?;
        println!("· 已刪除 {}", profile.display());
    }
    if paths.dir().exists() {
        std::fs::remove_dir_all(paths.dir())?;
        println!("· 已刪除 {}", paths.dir().display());
    }
    Ok(())
}

/// 從 rustic 的輸出裡撈出讀取失敗的檔案數（DESIGN.md §11）。
///
/// 不支援 VSS 的唯一行為改變就是「被獨占鎖定的檔案讀不到」。這個數字異常增長，
/// 代表有東西常駐鎖檔。
fn report_skipped(stderr: &str) {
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
    println!("\n· 有 {} 個檔案沒有進到快照：", skipped.len());
    for line in skipped.iter().take(10) {
        println!("    {}", line.trim());
    }
    if skipped.len() > 10 {
        println!("    …另有 {} 筆，完整內容在 state\\ 裡", skipped.len() - 10);
    }
    println!("  （不支援 VSS，被獨占鎖定的檔案讀不到。這個數字異常增長代表有東西常駐鎖檔。）");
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
    let mut queue: Vec<PathBuf> = sources.iter().map(PathBuf::from).collect();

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::template::{Documented, InitParams};

    fn job(extra: &str) -> Job {
        Job::parse(&format!(
            r#"
name = "d-drive"
sources = ['D:\']
backend = "local"
backup-at = "02:00"
{extra}

[keep]
last = 3

[maintain-at]
day = "Sunday"
time = "04:00"
"#
        ))
        .unwrap()
    }

    fn template_init() -> InitParams {
        InitParams {
            chunk_size: Some(Documented {
                value: "2MiB".to_string(),
                why: None,
            }),
            pack_size: Some(Documented {
                value: "128MiB".to_string(),
                why: None,
            }),
            pack_growfactor: Some(Documented {
                value: 32,
                why: None,
            }),
            compression: Some(Documented {
                value: 1,
                why: None,
            }),
        }
    }

    /// init 參數一旦傳錯，repo 就得整個重建才改得回來。
    #[test]
    fn init_args_come_from_the_template_by_default() {
        let args = init_args(&job(""), &template_init());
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

    #[test]
    fn job_toml_overrides_the_template() {
        let args = init_args(&job("chunk-size = \"4MiB\"\ncompression = 6"), &template_init());
        let joined = args.join(" ");
        assert!(joined.contains("--set-chunk-size 4MiB"), "{joined}");
        assert!(joined.contains("--set-compression 6"), "{joined}");
    }

    /// 模板沒給的參數就不要傳，讓 rustic 用自己的預設。
    #[test]
    fn empty_template_produces_no_init_args() {
        assert!(init_args(&job(""), &InitParams::default()).is_empty());
    }

    #[test]
    fn sha256_matches_known_value() {
        assert_eq!(
            sha256(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
