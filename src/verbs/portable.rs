//! `export` / `import`：把離線保存必要的檔案加密打包（DESIGN.md §4）。
//!
//! 手動複製這些檔案的風險不是「檔案在兩個目錄」，是「以為備份了但少一個，
//! 要到還原那天才發現」。所以 export 除了打包還要驗證完整性。

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};

use crate::paths::{Layout, rclone_config_path};
use crate::profile::Profile;
use crate::rustic::Status;

use super::{load_job, load_profile};

/// tar 裡的檔名（`<job>/` 之後的部分），import 靠它辨識每個成員。
const NAME_HELPER: &str = "helper.toml";
const NAME_PROFILE: &str = "rustic-profile.toml";
const NAME_PASSWORD: &str = "repo-password.txt";
const NAME_RCLONE: &str = "rclone.conf";
const DIR_IGLOBS: &str = "iglobs/";

/// 打包清單：`members` 是（tar 內檔名, 來源路徑），`has_rclone` 表示含 rclone 設定（OAuth token）。
pub struct ExportPlan {
    pub members: Vec<(String, PathBuf)>,
    pub has_rclone: bool,
}

/// 檢查完整性並列出要打包的檔案。不寫任何東西。
pub fn export_plan(layout: &Layout, name: &str) -> Result<ExportPlan> {
    load_job(layout, name)?;
    let profile = load_profile(layout, name)?;
    let paths = layout.job(name);

    // ── 完整性檢查：少一個就等於整包沒用 ──
    profile.check_password_file(&paths.password_file())?;
    let password_file = paths.password_file();
    if !password_file.is_file() {
        bail!(
            "找不到 repo 密碼檔 {}。\n沒有它的備份包還原不了任何東西，不如不要打包。",
            password_file.display()
        );
    }

    let mut members: Vec<(String, PathBuf)> = vec![
        (NAME_HELPER.to_string(), paths.helper_file()),
        (NAME_PROFILE.to_string(), profile.path.clone()),
        (NAME_PASSWORD.to_string(), password_file),
    ];

    // 還原時照 profile 裡的路徑放回去，所以只存檔名；同名的兩份會互相蓋掉。
    let mut iglobs: BTreeMap<String, String> = BTreeMap::new();
    for f in profile.iglob_files() {
        let file_name = Path::new(&f)
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| anyhow!("看不懂排除清單路徑 {f:?}"))?
            .to_string();
        if let Some(other) = iglobs.insert(file_name.clone(), f.clone()) {
            if other != f {
                bail!("profile 引用了兩份同名的排除清單：{other} 與 {f}。請改掉其中一個檔名。");
            }
        }
    }
    for (file_name, f) in &iglobs {
        if !Path::new(f).is_file() {
            bail!("profile 引用的排除清單 {f} 不存在");
        }
        members.push((format!("{DIR_IGLOBS}{file_name}"), PathBuf::from(f)));
    }

    let mut has_rclone = false;
    if let Some(remote) = profile.remote() {
        let conf = match profile.env("RCLONE_CONFIG") {
            Some(c) => PathBuf::from(c),
            None => rclone_config_path().ok_or_else(|| anyhow!("找不到 rclone.conf 的位置"))?,
        };
        if !conf.is_file() {
            bail!("找不到 rclone.conf（{}）", conf.display());
        }
        let text = std::fs::read_to_string(&conf)?;
        if !has_remote_section(&text, remote) {
            bail!(
                "{} 裡沒有 [{remote}] 這一節。\n\
                 profile 指名的 remote 不在 rclone 設定裡，這包東西還原之後連不上目的地。",
                conf.display()
            );
        }
        members.push((NAME_RCLONE.to_string(), conf));
        has_rclone = true;
    }
    Ok(ExportPlan { members, has_rclone })
}

/// 打包並加密寫到 `dir`，回傳備份包路徑。`passphrase` 原樣使用，不 trim。
///
/// `dir` 落在這個 job 的本機 repository 底下時拒絕。成功後記錄 `export`；
/// 記錄失敗時回 Err，訊息說明備份包已寫到哪裡。
pub fn export_to(layout: &Layout, name: &str, dir: &Path, passphrase: &str) -> Result<PathBuf> {
    let plan = export_plan(layout, name)?;
    let profile = load_profile(layout, name)?;
    if let Some(repo) = local_repository(&profile) {
        if normalize(dir).starts_with(normalize(Path::new(repo))) {
            bail!(
                "{} 在這個 job 備份的目的地（{repo}）底下。\n備份包要放在別的地方。",
                dir.display()
            );
        }
    }

    let members: Vec<(String, PathBuf)> = plan
        .members
        .into_iter()
        .map(|(n, p)| (format!("{name}/{n}"), p))
        .collect();
    let tarball = build_tar(&members)?;
    let encrypted = encrypt(&tarball, passphrase)?;

    std::fs::create_dir_all(dir).with_context(|| format!("建立 {} 失敗", dir.display()))?;
    let dest = dir.join(format!(
        "rustic-helper-{name}-{}.tar.age",
        jiff::Zoned::now().strftime("%Y%m%d-%H%M%S")
    ));
    std::fs::write(&dest, encrypted).with_context(|| format!("寫入 {} 失敗", dest.display()))?;

    Status::record_ok(&layout.job(name), "export").with_context(|| {
        format!("備份包已寫到 {}，但記錄到狀態檔失敗", dest.display())
    })?;
    Ok(dest)
}

/// profile 的 repository 是本機路徑時回傳它（有 scheme 的 `rclone:`、`rest:` 等不算）。
fn local_repository(profile: &Profile) -> Option<&str> {
    let repo = profile.repository()?;
    let repo = repo.strip_prefix("local:").unwrap_or(repo);
    match repo.split_once(':') {
        Some((scheme, _)) if scheme.len() > 1 => None,
        _ => Some(repo),
    }
}

/// 轉成可比較的絕對路徑：路徑不存在時，取最近的存在的上層 canonicalize 再接回其餘部分。
fn normalize(path: &Path) -> PathBuf {
    let mut rest: Vec<std::ffi::OsString> = Vec::new();
    let mut cur = path.to_path_buf();
    loop {
        if let Ok(real) = std::fs::canonicalize(&cur) {
            return rest.iter().rev().fold(real, |acc, c| acc.join(c));
        }
        match (cur.file_name().map(|n| n.to_os_string()), cur.parent()) {
            (Some(n), Some(parent)) => {
                rest.push(n);
                cur = parent.to_path_buf();
            }
            _ => return path.to_path_buf(),
        }
    }
}

/// 離線保存在 status.toml 的三個 key；不是執行紀錄，`list` 不顯示。
pub const OFFLINE_KEYS: [&str; 3] = ["export", "import", "export-mark"];

/// 最近一次 export、import 或「我已經離線保存過」的來源。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportSource {
    Export,
    Import,
    Marked,
}

/// 「我已經離線保存過」。
pub fn mark_exported(layout: &Layout, name: &str) -> Result<()> {
    Status::record_ok(&layout.job(name), "export-mark")
}

/// status.toml 裡 export、import、export-mark 三者中最晚的一筆（`finished` 與來源）。
pub fn last_exported(status: &Status) -> Option<(String, ExportSource)> {
    [
        ("export", ExportSource::Export),
        ("import", ExportSource::Import),
        ("export-mark", ExportSource::Marked),
    ]
    .into_iter()
    .filter_map(|(k, src)| status.last.get(k).map(|r| (r.finished.clone(), src)))
    .max_by(|a, b| a.0.cmp(&b.0))
}

pub fn export(layout: &Layout, name: &str, to: &Path) -> Result<()> {
    let plan = export_plan(layout, name)?;
    println!("將打包：");
    for (label, path) in &plan.members {
        println!("  · {label:<28} ← {}", path.display());
    }
    println!(
        "\n⚠ 這包東西裡有 repo 密碼{}，等於整個目的地的鑰匙。",
        if plan.has_rclone {
            "與 rclone 的 OAuth token"
        } else {
            ""
        }
    );
    println!("  存放位置不可以是這個 job 備份的目的地本身。");

    let passphrase = ask_new_passphrase()?;
    let dest = export_to(layout, name, to, &passphrase)?;

    println!("\n✔ 已寫出 {}", dest.display());
    println!("  用 `rustic-helper import --from {}` 還原。", dest.display());
    Ok(())
}

/// [`import_from`] 的結果。
#[derive(Debug)]
pub struct Imported {
    pub name: String,
    pub restored: Vec<PathBuf>,
    /// 已存在、沿用的排除清單。
    pub kept: Vec<String>,
    /// 備份包裡沒有的排除清單。
    pub missing: Vec<String>,
    pub rclone_temp: Option<PathBuf>,
    /// 要合併進哪一份 rclone.conf。
    pub rclone_target: String,
}

/// 備份包解不開：密碼錯誤。用 [`is_wrong_passphrase`] 辨認。
#[derive(Debug)]
struct WrongPassphrase(age::DecryptError);

impl std::fmt::Display for WrongPassphrase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("解密失敗（密碼錯誤？）")
    }
}

impl std::error::Error for WrongPassphrase {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

/// 密碼錯誤（age 解不開）時為 true。
pub fn is_wrong_passphrase(e: &anyhow::Error) -> bool {
    e.chain().any(|c| c.is::<WrongPassphrase>())
}

pub fn import(layout: &Layout, from: &Path) -> Result<()> {
    std::fs::metadata(from).with_context(|| format!("讀取 {} 失敗", from.display()))?;
    let passphrase = inquire::Password::new("備份包的密碼：")
        .without_confirmation()
        .prompt()?;
    let imp = import_from(layout, from, &passphrase)?;

    for f in &imp.missing {
        println!("· 備份包裡沒有 {f}，請自行補上");
    }
    for f in &imp.kept {
        println!("· 沿用既有的 {f}");
    }
    for p in &imp.restored {
        println!("· 已還原 {}", p.display());
    }

    println!("\n✔ job {} 已還原。", imp.name);
    if let Some(temp) = &imp.rclone_temp {
        // 不蓋掉使用者現有的 rclone.conf（那會毀掉其他 remote），但也不能讓這份副本
        // 長期留著：rclone.conf 是手改的檔案，留兩份就會漂移（DESIGN.md §17）。
        println!(
            "\n⚠ 匯入的 rclone 設定暫放在 {}。\n\
             \x20 請把需要的那一節合併進 {}，**合併完就刪掉這個暫存檔**。\n\
             \x20 不要讓它留著當第二份設定，它是手改的檔案，兩份一定會漂移。",
            temp.display(),
            imp.rclone_target
        );
    }
    println!("\n接下來：rustic-helper doctor --job {}", imp.name);
    Ok(())
}

/// 解開備份包並還原成 job。`passphrase` 原樣使用，不 trim；既有的 profile、helper.toml、
/// 密碼檔一律不覆寫。成功後記錄 `import`。
pub fn import_from(layout: &Layout, file: &Path, passphrase: &str) -> Result<Imported> {
    let encrypted = std::fs::read(file).with_context(|| format!("讀取 {} 失敗", file.display()))?;
    let tarball = decrypt(&encrypted, passphrase)?;

    let mut entries: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut name: Option<String> = None;
    let mut archive = tar::Archive::new(std::io::Cursor::new(tarball));
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.to_string_lossy().replace('\\', "/");
        let (job, member) = path
            .split_once('/')
            .ok_or_else(|| anyhow!("備份包成員 {path:?} 不在 job 目錄底下"))?;
        // job 名稱會變成目錄名，擋掉 `..` 之類的路徑。
        crate::job::validate_name(job).context("備份包裡的 job 名稱不合法")?;
        match &name {
            None => name = Some(job.to_string()),
            Some(n) if n != job => bail!("備份包裡混了兩個 job：{n} 與 {job}"),
            Some(_) => {}
        }
        let mut buf = Vec::new();
        entry.read_to_end(&mut buf)?;
        entries.insert(member.to_string(), buf);
    }
    let name = name.ok_or_else(|| anyhow!("備份包是空的"))?;
    let take = |m: &str| {
        entries
            .get(m)
            .cloned()
            .ok_or_else(|| anyhow!("備份包裡沒有 {m}"))
    };

    let helper = take(NAME_HELPER)?;
    crate::job::Job::parse(&String::from_utf8_lossy(&helper), &name)
        .context("備份包裡的 helper.toml 解析失敗")?;
    let profile_bytes = take(NAME_PROFILE)?;
    let profile_path = layout.rustic_profile(&name);
    let profile = Profile::parse(&profile_path, &String::from_utf8_lossy(&profile_bytes))?;
    let password = take(NAME_PASSWORD)?;

    let paths = layout.job(&name);
    for p in [paths.helper_file(), profile_path.clone(), paths.password_file()] {
        if p.exists() {
            bail!(
                "{} 已經存在。先把現有的 job 移走或改名，import 不覆寫任何東西。",
                p.display()
            );
        }
    }
    paths.create_dirs()?;

    let mut writes: Vec<(PathBuf, &[u8])> = vec![
        (paths.helper_file(), &helper),
        (profile_path, &profile_bytes),
        (paths.password_file(), &password),
    ];
    let mut kept = Vec::new();
    let mut missing = Vec::new();
    // 排除清單照 profile 裡的路徑放回去；已存在的不動（那可能是別的 job 共用、改過的版本）。
    for f in profile.iglob_files() {
        let Some(file_name) = Path::new(&f).file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(bytes) = entries.get(&format!("{DIR_IGLOBS}{file_name}")) else {
            missing.push(f);
            continue;
        };
        if Path::new(&f).exists() {
            kept.push(f);
            continue;
        }
        writes.push((PathBuf::from(f), bytes));
    }
    // rclone.conf 是手改的檔案，蓋掉使用者現有的那份等於毀掉其他 remote。
    let imported_rclone = paths.dir().join("imported-rclone.conf");
    let has_rclone = entries.contains_key(NAME_RCLONE);
    if let Some(bytes) = entries.get(NAME_RCLONE) {
        writes.push((imported_rclone.clone(), bytes));
    }

    let mut restored = Vec::new();
    for (dest, bytes) in writes {
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&dest, bytes).with_context(|| format!("寫入 {} 失敗", dest.display()))?;
        restored.push(dest);
    }

    Status::record_ok(&paths, "import").context("job 已還原，但記錄到狀態檔失敗")?;

    Ok(Imported {
        name,
        restored,
        kept,
        missing,
        rclone_temp: has_rclone.then_some(imported_rclone),
        rclone_target: profile
            .env("RCLONE_CONFIG")
            .map(str::to_string)
            .or_else(|| rclone_config_path().map(|p| p.display().to_string()))
            .unwrap_or_else(|| "你的 rclone.conf".to_string()),
    })
}

/// rclone.conf 裡有沒有 `[remote]` 這一節。
fn has_remote_section(conf: &str, remote: &str) -> bool {
    let wanted = format!("[{remote}]");
    conf.lines().any(|l| l.trim() == wanted)
}

fn build_tar(members: &[(String, PathBuf)]) -> Result<Vec<u8>> {
    let mut builder = tar::Builder::new(Vec::new());
    for (name, path) in members {
        builder
            .append_path_with_name(path, name)
            .with_context(|| format!("打包 {} 失敗", path.display()))?;
    }
    builder.into_inner().context("產生 tar 失敗")
}

/// export 一律加密，不提供明文選項（DESIGN.md §4）。
fn ask_new_passphrase() -> Result<String> {
    let pass = inquire::Password::new("設定備份包的密碼：")
        .with_custom_confirmation_message("再輸入一次：")
        .with_custom_confirmation_error_message("兩次輸入不一致")
        .with_help_message("這個密碼不會存在任何地方。忘了就解不開這個檔案。")
        .prompt()?;
    if pass.trim().is_empty() {
        bail!("密碼不可為空");
    }
    Ok(pass)
}

fn encrypt(plaintext: &[u8], passphrase: &str) -> Result<Vec<u8>> {
    let recipient = age::scrypt::Recipient::new(age::secrecy::SecretString::from(
        passphrase.to_string(),
    ));
    let encryptor = age::Encryptor::with_recipients([&recipient as &dyn age::Recipient].into_iter())
        .context("建立加密器失敗")?;
    let mut out = Vec::new();
    let mut writer = encryptor.wrap_output(&mut out)?;
    writer.write_all(plaintext)?;
    writer.finish()?;
    Ok(out)
}

fn decrypt(ciphertext: &[u8], passphrase: &str) -> Result<Vec<u8>> {
    let identity = age::scrypt::Identity::new(age::secrecy::SecretString::from(
        passphrase.to_string(),
    ));
    let decryptor = age::Decryptor::new(ciphertext).context("這不是一個 age 加密檔")?;
    let mut reader = decryptor
        .decrypt([&identity as &dyn age::Identity].into_iter())
        .map_err(|e| match e {
            age::DecryptError::DecryptionFailed => {
                anyhow::Error::new(WrongPassphrase(age::DecryptError::DecryptionFailed))
            }
            other => anyhow::Error::new(other).context("備份包損毀或不是用密碼加密的"),
        })?;
    let mut out = Vec::new();
    reader.read_to_end(&mut out)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 解不開的備份包等於沒有備份，這一條 round-trip 是 export 唯一的保證。
    #[test]
    fn encrypt_decrypt_round_trip() {
        let data = b"repo password: hunter2".to_vec();
        let encrypted = encrypt(&data, "correct horse").unwrap();
        assert_ne!(encrypted, data, "輸出不可以是明文");
        assert_eq!(decrypt(&encrypted, "correct horse").unwrap(), data);
    }

    #[test]
    fn wrong_passphrase_fails() {
        let encrypted = encrypt(b"secret", "right").unwrap();
        assert!(decrypt(&encrypted, "wrong").is_err());
    }

    /// 只有節名完全相符才算數：`[gdrive-old]` 不能被當成 `[gdrive]`。
    #[test]
    fn remote_section_detection_is_exact() {
        let conf = "[gdrive]\ntype = drive\n\n[gdrive-old]\ntype = drive\n";
        assert!(has_remote_section(conf, "gdrive"));
        assert!(has_remote_section(conf, "gdrive-old"));
        assert!(!has_remote_section(conf, "gdriv"));
        assert!(!has_remote_section(conf, "onedrive"));
    }

    #[test]
    fn tar_round_trip_preserves_names() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("a.txt");
        std::fs::write(&f, b"hello").unwrap();
        let tarball = build_tar(&[("d-drive/helper.toml".to_string(), f)]).unwrap();

        let mut archive = tar::Archive::new(std::io::Cursor::new(tarball));
        let entries: Vec<String> = archive
            .entries()
            .unwrap()
            .map(|e| e.unwrap().path().unwrap().display().to_string())
            .collect();
        assert_eq!(entries, vec!["d-drive/helper.toml"]);
    }

    /// 讓 `export_plan` 通過的完整 local job：helper、profile、密碼檔都在，repository 指向 `repo`。
    fn local_job(layout: &Layout, name: &str, repo: &Path) {
        let paths = layout.job(name);
        paths.create_dirs().unwrap();
        std::fs::write(
            paths.helper_file(),
            "backup = \"daily 02:00\"\nmaintain = \"weekly sun 04:00\"\n",
        )
        .unwrap();
        std::fs::write(paths.password_file(), "s3cret\n").unwrap();
        std::fs::create_dir_all(layout.rustic_config_dir()).unwrap();
        std::fs::write(
            layout.rustic_profile(name),
            format!(
                "[repository]\nrepository = '{}'\npassword-file = '{}'\n",
                repo.display(),
                paths.password_file().display()
            ),
        )
        .unwrap();
    }

    fn two_layouts() -> (tempfile::TempDir, Layout, tempfile::TempDir, Layout) {
        let a = tempfile::tempdir().unwrap();
        let src = Layout::new(a.path().join("root"), a.path().join("cfg"));
        let b = tempfile::tempdir().unwrap();
        let dst = Layout::new(b.path().join("root"), b.path().join("cfg"));
        (a, src, b, dst)
    }

    /// 失敗代表含空白或中文的密碼在打包或解包時被改寫，GUI 打的包解不開。
    #[test]
    fn export_import_round_trip_keeps_passphrase_verbatim() {
        let (a, src, _b, dst) = two_layouts();
        local_job(&src, "j", &a.path().join("repo"));
        let out_dir = a.path().join("out");
        let pass = " 正體 密碼 ";
        let file = export_to(&src, "j", &out_dir, pass).unwrap();
        let e = import_from(&dst, &file, pass.trim()).unwrap_err();
        assert!(is_wrong_passphrase(&e));
        let imp = import_from(&dst, &file, pass).unwrap();
        assert_eq!(imp.name, "j");
        assert_eq!(
            std::fs::read(dst.job("j").password_file()).unwrap(),
            std::fs::read(src.job("j").password_file()).unwrap()
        );
    }

    /// 失敗代表匯入的 job 被當成「還沒離線保存」，或 export 沒有留下紀錄。
    #[test]
    fn export_and_import_are_recorded() {
        let (a, src, _b, dst) = two_layouts();
        local_job(&src, "j", &a.path().join("repo"));
        let file = export_to(&src, "j", &a.path().join("out"), "p").unwrap();
        import_from(&dst, &file, "p").unwrap();
        assert_eq!(
            last_exported(&Status::load(&src.job("j"))).map(|x| x.1),
            Some(ExportSource::Export)
        );
        assert_eq!(
            last_exported(&Status::load(&dst.job("j"))).map(|x| x.1),
            Some(ExportSource::Import)
        );
    }

    /// 失敗代表備份包可以寫進這個 job 自己的備份目的地。
    #[test]
    fn export_refuses_dir_inside_local_repository() {
        let (a, src, _b, _dst) = two_layouts();
        let repo_dir = a.path().join("repo");
        std::fs::create_dir_all(&repo_dir).unwrap();
        local_job(&src, "j", &repo_dir);
        assert!(export_to(&src, "j", &repo_dir.join("offline"), "p").is_err());
        assert!(!repo_dir.join("offline").exists());
        assert!(export_to(&src, "j", &a.path().join("elsewhere"), "p").is_ok());
    }

    /// 失敗代表匯入蓋掉了既有 job 的密碼檔。
    #[test]
    fn import_refuses_existing_job() {
        let (a, src, _b, dst) = two_layouts();
        local_job(&src, "j", &a.path().join("repo"));
        let file = export_to(&src, "j", &a.path().join("out"), "p").unwrap();
        std::fs::create_dir_all(dst.job("j").secrets_dir()).unwrap();
        std::fs::write(dst.job("j").password_file(), "mine").unwrap();
        assert!(import_from(&dst, &file, "p").is_err());
        assert_eq!(std::fs::read_to_string(dst.job("j").password_file()).unwrap(), "mine");
    }

    /// 失敗代表用公鑰加密的檔案被當成密碼錯誤，GUI 會一直要求重打密碼。
    #[test]
    fn x25519_file_is_not_wrong_passphrase() {
        let id = age::x25519::Identity::generate();
        let recipient = id.to_public();
        let enc = age::Encryptor::with_recipients([&recipient as &dyn age::Recipient].into_iter())
            .unwrap();
        let mut out = Vec::new();
        let mut w = enc.wrap_output(&mut out).unwrap();
        w.write_all(b"x").unwrap();
        w.finish().unwrap();
        let e = decrypt(&out, "p").unwrap_err();
        assert!(!is_wrong_passphrase(&e), "{e:#}");
    }

    /// 失敗代表標頭損毀的備份包被當成密碼錯誤，GUI 會一直要求重打密碼。
    #[test]
    fn corrupted_header_mac_is_not_wrong_passphrase() {
        let mut enc = encrypt(b"x", "p").unwrap();
        let start = enc.windows(4).position(|w| w == b"--- ").unwrap() + 4;
        enc[start] = if enc[start] == b'A' { b'B' } else { b'A' };
        let e = decrypt(&enc, "p").unwrap_err();
        assert!(!is_wrong_passphrase(&e), "{e:#}");
    }

    /// 失敗代表 list 把離線保存的紀錄當成執行紀錄顯示。
    #[test]
    fn offline_keys_match_recorded_kinds() {
        assert_eq!(OFFLINE_KEYS, ["export", "import", "export-mark"]);
    }

    /// 失敗代表「我已經離線保存過」沒有消掉提醒。
    #[test]
    fn mark_exported_is_recognised() {
        let (a, src, _b, _dst) = two_layouts();
        local_job(&src, "j", &a.path().join("repo"));
        assert!(last_exported(&Status::load(&src.job("j"))).is_none());
        mark_exported(&src, "j").unwrap();
        assert_eq!(
            last_exported(&Status::load(&src.job("j"))).map(|x| x.1),
            Some(ExportSource::Marked)
        );
    }
}
