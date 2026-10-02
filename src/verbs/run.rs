//! 真正會動到 repo 的動詞：`init`、`seed`、`backup`、`maintain`、`verify`、`remove`。

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};

use crate::job::InitParams;
use crate::paths::{Layout, write_text};
use crate::profile::check_repository;
use crate::rustic::{Retry, Rustic, Status, classify_failure};

use super::{confirm, load_job, load_profile};

/// 建立 repository。chunk／pack／compression 只能在這一步決定。
pub fn init(layout: &Layout, name: &str) -> Result<()> {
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

    let rustic = Rustic::new(layout, name);
    rustic.warn_if_too_old()?;

    ensure_password_file(&paths.password_file())?;

    let args = init_args(&job.init);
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
           現在就執行 `rustic-helper export --job {name}` 把它存到離線位置。",
        paths.password_file().display(),
    );
    Ok(())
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
    write_text(path, &format!("{password}\n"))?;
    println!("· 已產生新的 repo 密碼：{}", path.display());
    Ok(())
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
    write_text(dest, &run.stdout)?;
    println!("· repo config 已存到 {}", dest.display());
    Ok(())
}

/// 首次全量上傳，帶重試迴圈（DESIGN.md §16）。
pub fn seed(layout: &Layout, name: &str, max_attempts: u32) -> Result<()> {
    let profile = load_profile(layout, name)?;
    profile.check_sources_exist()?;
    profile.check_iglobs()?;
    let paths = layout.job(name);
    let rustic = Rustic::new(layout, name);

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
            _ if attempt == max_attempts => break,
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
    let profile = load_profile(layout, name)?;
    profile.check_sources_exist()?;
    profile.check_iglobs()?;
    let paths = layout.job(name);
    let rustic = Rustic::new(layout, name);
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
    let profile = load_profile(layout, name)?;
    profile.check_labels(name)?;
    let paths = layout.job(name);
    let rustic = Rustic::new(layout, name);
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
    let profile = load_profile(layout, name)?;
    let rustic = Rustic::new(layout, name);

    println!("從來源路徑挑選檔案…");
    let samples = sample_files(&profile.sources(), count * 3, 8 * 1024 * 1024);
    if samples.is_empty() {
        bail!("在來源路徑下找不到可供比對的小檔案");
    }
    // 每次 dump 都要重新啟動 rustic 與 rclone、連上遠端，所以逐檔印出結果。
    println!(
        "比對 {count} 個檔案，每個約數秒。候選 {} 個，不在快照裡的會由下一個遞補：",
        samples.len()
    );

    let mut checked = 0usize;
    let mut mismatched = Vec::new();
    let mut unavailable = 0usize;

    for path in samples {
        if checked >= count {
            break;
        }
        let snapshot_path = path.display().to_string();
        let run = rustic.capture_bytes("dump", &["dump", &format!("latest:{snapshot_path}")])?;
        if !run.status.success() {
            println!("  · {snapshot_path} 不在最新快照裡（被排除規則擋掉，或建立於快照之後）");
            unavailable += 1;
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

    if checked == 0 {
        bail!(
            "取樣到的 {} 個檔案全都不在最新快照裡，無法驗證。\n\
             可能是還沒跑過 backup，也可能是快照裡的路徑形式與來源路徑不同。\n\
             用 `rustic -P {name} ls latest` 看快照裡實際的路徑長什麼樣。",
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
    println!("\n✔ 比對了 {checked} 個檔案，內容全部一致。");
    Ok(())
}

/// 移除一個 job（DESIGN.md §8）。
pub fn remove(layout: &Layout, name: &str, assume_yes: bool) -> Result<()> {
    super::require_job_dir(layout, name)?;
    let paths = layout.job(name);
    let profile = layout.rustic_profile(name);
    let tasks = crate::job::task_names(name);

    println!("將移除：");
    println!("  · {}（含密碼檔與快取）", paths.dir().display());
    println!("  · {}", profile.display());
    println!("  · 排程工作 {} 與 {}", tasks[0], tasks[1]);
    println!("\n遠端的 repository 不會被動到 —— 要刪掉資料請自己動手。");
    println!("⚠ 密碼檔一起消失，之後就再也打不開那個 repo 了。");

    if !assume_yes && !confirm("確定移除？", false)? {
        println!("已中止。");
        return Ok(());
    }

    for task in tasks {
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
}
