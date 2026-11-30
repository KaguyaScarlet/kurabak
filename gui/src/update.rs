//! 內建更新：查詢 GitHub 最新 Release、下載並驗證新版 exe（設計 2026-11-30-self-update）。
//! 這裡只有純邏輯與網路，狀態與畫面在 `ui::updater`。

use std::path::Path;

use anyhow::{Context as _, anyhow, bail};
use serde::Deserialize;

pub const API: &str = "https://api.github.com/repos/KaguyaScarlet/kurabak/releases/latest";
pub const EXE_ASSET: &str = "kurabak.exe";
pub const SHA_ASSET: &str = "kurabak.exe.sha256";

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: semver::Version,
    /// Release 頁面，「版本說明」開啟它。
    pub html_url: String,
    pub exe_url: String,
    pub sha256_url: String,
}

/// 本程式的版本（GUI crate 的 `Cargo.toml`）。
pub fn current() -> semver::Version {
    env!("CARGO_PKG_VERSION")
        .parse()
        .expect("CARGO_PKG_VERSION 必須是 semver")
}

#[derive(Deserialize)]
struct ApiRelease {
    tag_name: String,
    html_url: String,
    assets: Vec<ApiAsset>,
}

#[derive(Deserialize)]
struct ApiAsset {
    name: String,
    browser_download_url: String,
}

/// 解析 `releases/latest` 的回應。缺少 exe 或校驗檔時視為無法更新。
pub fn parse_release(json: &str) -> anyhow::Result<Release> {
    let r: ApiRelease = serde_json::from_str(json).context("無法解析 GitHub 的回應")?;
    let tag = r.tag_name.strip_prefix('v').unwrap_or(&r.tag_name);
    let version = tag
        .parse()
        .with_context(|| format!("版本號格式不正確：{}", r.tag_name))?;
    let asset = |name: &str| {
        r.assets
            .iter()
            .find(|a| a.name == name)
            .map(|a| a.browser_download_url.clone())
            .ok_or_else(|| anyhow!("新版缺少 {name}"))
    };
    Ok(Release {
        version,
        exe_url: asset(EXE_ASSET)?,
        sha256_url: asset(SHA_ASSET)?,
        html_url: r.html_url,
    })
}

pub fn is_newer(current: &semver::Version, release: &Release) -> bool {
    release.version > *current
}

/// 是否浮出卡片：手動檢查一律浮出；定時檢查時，按過「稍後」的版本不再浮出。
pub fn should_pop(release: &semver::Version, dismissed: Option<&str>, manual: bool) -> bool {
    manual || dismissed != Some(release.to_string().as_str())
}

/// `sha_file` 為 sha256sum 格式：第一個欄位是十六進位雜湊，其後可接檔名。
pub fn verify_sha256(path: &Path, sha_file: &str) -> anyhow::Result<()> {
    use sha2::{Digest, Sha256};
    let expected = sha_file
        .split_whitespace()
        .next()
        .ok_or_else(|| anyhow!("校驗檔是空的"))?;
    let mut file =
        std::fs::File::open(path).with_context(|| format!("無法讀取 {}", path.display()))?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher)
        .with_context(|| format!("無法讀取 {}", path.display()))?;
    let actual = format!("{:x}", hasher.finalize());
    if !actual.eq_ignore_ascii_case(expected) {
        bail!("檔案驗證不符");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 失敗代表 tag 的 `v` 前綴沒去掉、或 asset 網址對應錯檔案。
    #[::core::prelude::v1::test]
    fn parse_release_reads_tag_and_assets() {
        let r = parse_release(
            r#"{"tag_name":"v0.3.0","html_url":"https://h",
              "assets":[{"name":"kurabak.exe","browser_download_url":"https://e"},
                        {"name":"kurabak.exe.sha256","browser_download_url":"https://s"}]}"#,
        )
        .unwrap();
        assert_eq!(
            r,
            Release {
                version: semver::Version::new(0, 3, 0),
                html_url: "https://h".into(),
                exe_url: "https://e".into(),
                sha256_url: "https://s".into(),
            }
        );
    }

    /// 失敗代表缺少校驗檔的 Release 仍被當成可更新，下載後無從驗證。
    #[::core::prelude::v1::test]
    fn parse_release_requires_both_assets() {
        let e = parse_release(
            r#"{"tag_name":"v0.3.0","html_url":"h",
              "assets":[{"name":"kurabak.exe","browser_download_url":"e"}]}"#,
        )
        .unwrap_err();
        assert!(format!("{e:#}").contains("kurabak.exe.sha256"), "{e:#}");
    }

    fn rel(v: &str) -> Release {
        Release {
            version: v.parse().unwrap(),
            html_url: String::new(),
            exe_url: String::new(),
            sha256_url: String::new(),
        }
    }

    /// 失敗代表版本以字串比較（0.10.0 被判為比 0.9.0 舊），或同版、舊版也提示更新。
    #[::core::prelude::v1::test]
    fn newer_compares_semver() {
        assert!(is_newer(&"0.9.0".parse().unwrap(), &rel("0.10.0")));
        assert!(!is_newer(&"0.3.0".parse().unwrap(), &rel("0.3.0")));
        assert!(!is_newer(&"0.4.0".parse().unwrap(), &rel("0.3.0")));
    }

    /// 失敗代表按過「稍後」的版本仍反覆浮出卡片，或手動檢查時不浮出。
    #[::core::prelude::v1::test]
    fn pop_once_per_version_unless_manual() {
        let v = semver::Version::new(0, 3, 0);
        assert!(should_pop(&v, None, false));
        assert!(!should_pop(&v, Some("0.3.0"), false));
        assert!(should_pop(&v, Some("0.2.0"), false));
        assert!(should_pop(&v, Some("0.3.0"), true));
    }

    /// 失敗代表 sha256sum 格式（大寫、附檔名）無法驗證，或內容不符時仍通過。
    #[::core::prelude::v1::test]
    fn verify_sha256_accepts_sha256sum_format_and_rejects_mismatch() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("f");
        std::fs::write(&p, "abc").unwrap();
        let h = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        verify_sha256(&p, &format!("{h}\n")).unwrap();
        verify_sha256(&p, &format!("{}  kurabak.exe\n", h.to_uppercase())).unwrap();
        let e = verify_sha256(&p, &"0".repeat(64)).unwrap_err();
        assert!(format!("{e:#}").contains("檔案驗證不符"), "{e:#}");
    }
}
