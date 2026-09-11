//! `export` / `import`：把離線保存必要的檔案加密打包（DESIGN.md §4）。
//!
//! 手動複製這三個檔案的風險不是「檔案在兩個目錄」，是「以為備份了但少一個，
//! 要到還原那天才發現」。所以 export 除了打包還要驗證完整性。

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::paths::Layout;

use super::{Loaded, load};

/// tar 裡的檔名，import 靠它辨識每個成員。
const NAME_DESCRIPTOR: &str = "job.toml";
const NAME_PASSWORD: &str = "secrets/repo-password.txt";
const NAME_RCLONE: &str = "rclone.conf";
const NAME_CUSTOM: &str = "custom.iglobs";

pub fn export(layout: &Layout, name: &str, to: &Path) -> Result<()> {
    let Loaded { job, .. } = load(layout, name)?;
    let paths = layout.job(name);

    // ── 完整性檢查：少一個就等於整包沒用 ──
    let password_file = paths.password_file();
    if !password_file.is_file() {
        bail!(
            "找不到 repo 密碼檔 {}。\n沒有它的備份包還原不了任何東西，不如不要打包。",
            password_file.display()
        );
    }

    let mut members: Vec<(String, PathBuf)> = vec![
        (NAME_DESCRIPTOR.to_string(), paths.descriptor()),
        (NAME_PASSWORD.to_string(), password_file),
    ];

    if let Some(custom) = &job.custom_iglobs {
        let path = paths.custom_iglobs(custom);
        if !path.is_file() {
            bail!(
                "job.toml 指名了自訂排除清單 {custom:?}，但 {} 不存在",
                path.display()
            );
        }
        members.push((NAME_CUSTOM.to_string(), path));
    }

    if let Some(remote) = &job.remote {
        let conf = crate::generate::rclone_config_path()
            .ok_or_else(|| anyhow::anyhow!("找不到 rclone.conf 的位置"))?;
        if !conf.is_file() {
            bail!("找不到 rclone.conf（{}）", conf.display());
        }
        let text = std::fs::read_to_string(&conf)?;
        if !has_remote_section(&text, remote) {
            bail!(
                "{} 裡沒有 [{remote}] 這一節。\n\
                 描述檔指名的 remote 不在 rclone 設定裡，這包東西還原之後連不上目的地。",
                conf.display()
            );
        }
        members.push((NAME_RCLONE.to_string(), conf));
    }

    println!("將打包：");
    for (label, path) in &members {
        println!("  · {label:<28} ← {}", path.display());
    }
    println!(
        "\n⚠ 這包東西裡有 repo 密碼{}，等於整個目的地的鑰匙。",
        if job.remote.is_some() {
            "與 rclone 的 OAuth token"
        } else {
            ""
        }
    );
    println!("  存放位置不可以是這個 job 備份的目的地本身。");

    let passphrase = ask_new_passphrase()?;
    let tarball = build_tar(&members)?;
    let encrypted = encrypt(&tarball, &passphrase)?;

    std::fs::create_dir_all(to).with_context(|| format!("建立 {} 失敗", to.display()))?;
    let dest = to.join(format!(
        "rustic-helper-{name}-{}.tar.age",
        jiff::Zoned::now().strftime("%Y%m%d-%H%M%S")
    ));
    std::fs::write(&dest, encrypted).with_context(|| format!("寫入 {} 失敗", dest.display()))?;

    println!("\n✔ 已寫出 {}", dest.display());
    println!("  用 `rustic-helper import --from {}` 還原。", dest.display());
    Ok(())
}

pub fn import(layout: &Layout, from: &Path) -> Result<()> {
    let encrypted = std::fs::read(from).with_context(|| format!("讀取 {} 失敗", from.display()))?;
    let passphrase = inquire::Password::new("備份包的密碼：")
        .without_confirmation()
        .prompt()?;
    let tarball = decrypt(&encrypted, &passphrase)?;

    let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
    let mut archive = tar::Archive::new(std::io::Cursor::new(tarball));
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.display().to_string();
        let mut buf = Vec::new();
        entry.read_to_end(&mut buf)?;
        entries.push((path, buf));
    }

    let descriptor = entries
        .iter()
        .find(|(n, _)| n == NAME_DESCRIPTOR)
        .map(|(_, b)| b.clone())
        .ok_or_else(|| anyhow::anyhow!("備份包裡沒有 job.toml"))?;
    let job = crate::job::Job::parse(&String::from_utf8_lossy(&descriptor))
        .context("備份包裡的 job.toml 解析失敗")?;

    let paths = layout.job(&job.name);
    if paths.descriptor().exists() {
        bail!(
            "{} 已經存在。先把現有的 job 移走或改名，import 不覆寫任何東西。",
            paths.descriptor().display()
        );
    }
    paths.create_dirs()?;

    for (name, bytes) in &entries {
        let dest = match name.as_str() {
            NAME_DESCRIPTOR => paths.descriptor(),
            NAME_PASSWORD => paths.password_file(),
            NAME_CUSTOM => paths.custom_iglobs(
                job.custom_iglobs.as_deref().unwrap_or("custom.iglobs"),
            ),
            // rclone.conf 是手改的檔案，蓋掉使用者現有的那份等於毀掉其他 remote。
            NAME_RCLONE => paths.dir().join("imported-rclone.conf"),
            other => {
                println!("· 略過不認得的成員 {other}");
                continue;
            }
        };
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&dest, bytes).with_context(|| format!("寫入 {} 失敗", dest.display()))?;
        println!("· 已還原 {}", dest.display());
    }

    println!("\n✔ job {} 已還原。", job.name);
    if entries.iter().any(|(n, _)| n == NAME_RCLONE) {
        // 不蓋掉使用者現有的 rclone.conf（那會毀掉其他 remote），但也不能讓這份副本
        // 長期留著：rclone.conf 是手改的檔案，留兩份就會漂移（DESIGN.md §17）。
        println!(
            "\n⚠ 匯入的 rclone 設定暫放在 {}。\n\
             \x20 請把需要的那一節合併進 {}，**合併完就刪掉這個暫存檔**。\n\
             \x20 不要讓它留著當第二份設定，它是手改的檔案，兩份一定會漂移。",
            paths.dir().join("imported-rclone.conf").display(),
            crate::generate::rclone_config_path()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "你的 rclone.conf".to_string())
        );
    }
    println!("\n接下來：rustic-helper apply --job {}", job.name);
    Ok(())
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
        .context("解密失敗（密碼錯誤？）")?;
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
        let tarball = build_tar(&[("job.toml".to_string(), f)]).unwrap();

        let mut archive = tar::Archive::new(std::io::Cursor::new(tarball));
        let entries: Vec<String> = archive
            .entries()
            .unwrap()
            .map(|e| e.unwrap().path().unwrap().display().to_string())
            .collect();
        assert_eq!(entries, vec!["job.toml"]);
    }
}
