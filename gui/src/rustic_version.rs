//! 查詢 rustic 在 GitHub 上的最新正式版。只告知，不代為下載或更新；狀態與畫面在 `ui::rustic_check`。

use anyhow::Context as _;
use serde::Deserialize;

use crate::update;

pub const API: &str = "https://api.github.com/repos/rustic-rs/rustic/releases/latest";
/// 未安裝或版本過舊時的下載頁，GitHub 會導向最新的 Release。
pub const DOWNLOAD_PAGE: &str = "https://github.com/rustic-rs/rustic/releases/latest";

#[derive(Clone, Debug, PartialEq)]
pub struct Latest {
    pub version: semver::Version,
    /// 該版的 Release 頁面，「下載頁」開啟它。
    pub html_url: String,
}

#[derive(Deserialize)]
struct ApiRelease {
    tag_name: String,
    html_url: String,
}

pub fn parse_latest(json: &str) -> anyhow::Result<Latest> {
    let r: ApiRelease = serde_json::from_str(json).context("無法解析 GitHub 的回應")?;
    let version = r
        .tag_name
        .strip_prefix('v')
        .unwrap_or(&r.tag_name)
        .parse()
        .with_context(|| format!("版本號格式不正確：{}", r.tag_name))?;
    Ok(Latest {
        version,
        html_url: r.html_url,
    })
}

pub fn fetch_latest() -> anyhow::Result<Latest> {
    parse_latest(&update::fetch_latest_json(API)?)
}

/// 本機版本比最新版舊。本機版本不是 semver 時不算，寧可不提示也不要誤報。
pub fn is_outdated(installed: &str, latest: &Latest) -> bool {
    installed
        .strip_prefix('v')
        .unwrap_or(installed)
        .parse::<semver::Version>()
        .is_ok_and(|v| v < latest.version)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 失敗代表 tag 的 `v` 前綴沒去掉，或 Release 頁面網址取錯欄位。
    #[::core::prelude::v1::test]
    fn parse_latest_reads_tag_and_page() {
        let l =
            parse_latest(r#"{"tag_name":"v0.12.0","html_url":"https://h","assets":[]}"#).unwrap();
        assert_eq!(l.version, semver::Version::new(0, 12, 0));
        assert_eq!(l.html_url, "https://h");
    }

    /// 失敗代表同版或較新的本機版本被提示更新，或看不懂的版本字串造成誤報。
    #[::core::prelude::v1::test]
    fn outdated_only_when_strictly_older() {
        let latest = Latest {
            version: semver::Version::new(0, 12, 0),
            html_url: String::new(),
        };
        assert!(is_outdated("0.11.4", &latest));
        assert!(is_outdated("v0.11.4", &latest));
        assert!(!is_outdated("0.12.0", &latest));
        assert!(!is_outdated("0.13.0", &latest));
        assert!(!is_outdated("nightly", &latest));
    }
}
