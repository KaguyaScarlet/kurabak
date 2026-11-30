//! 內建更新：查詢 GitHub 最新 Release、下載並驗證新版 exe（設計 2026-11-30-self-update）。
//! 這裡只有純邏輯與網路，狀態與畫面在 `ui::updater`。

use std::path::Path;
use std::time::Duration;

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

/// GitHub API 拒絕沒有 User-Agent 的請求。
fn user_agent() -> String {
    format!("kurabak/{}", env!("CARGO_PKG_VERSION"))
}

/// 查詢與校驗檔：小回應，整體 15 秒。
fn short_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(15)))
        .http_status_as_error(false)
        .build()
        .into()
}

/// 取得最新的正式版。`releases/latest` 本身就排除 draft 與 pre-release。
pub fn fetch_latest(api: &str) -> anyhow::Result<Release> {
    let mut resp = short_agent()
        .get(api)
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", user_agent())
        .call()
        .context("無法連線至 GitHub")?;
    match resp.status().as_u16() {
        200 => {}
        404 => bail!("找不到 Release"),
        403 | 429 => bail!("GitHub 拒絕存取（可能超過查詢次數上限）"),
        s => bail!("GitHub 回應 HTTP {s}"),
    }
    let text = resp
        .body_mut()
        .read_to_string()
        .context("無法讀取 GitHub 的回應")?;
    parse_release(&text)
}

/// 下載校驗檔的內容。
pub fn fetch_text(url: &str) -> anyhow::Result<String> {
    let mut resp = short_agent()
        .get(url)
        .header("User-Agent", user_agent())
        .call()
        .context("無法下載校驗檔")?;
    if resp.status() != 200 {
        bail!("無法下載校驗檔（HTTP {}）", resp.status().as_u16());
    }
    resp.body_mut().read_to_string().context("無法讀取校驗檔")
}

/// 下載 exe 到 `dest`，每讀一塊回報（已下載位元組, Content-Length）。失敗時刪除 `dest`。
pub fn download(
    url: &str,
    dest: &Path,
    progress: impl FnMut(u64, Option<u64>),
) -> anyhow::Result<()> {
    let res = download_to(url, dest, progress);
    if res.is_err() {
        let _ = std::fs::remove_file(dest);
    }
    res
}

fn download_to(
    url: &str,
    dest: &Path,
    mut progress: impl FnMut(u64, Option<u64>),
) -> anyhow::Result<()> {
    use std::io::{Read as _, Write as _};
    // 下載期間作業被凍結，連線卡住不能無限等下去；30 分鐘足以在慢速網路下載完 exe。
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(30)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .timeout_recv_body(Some(Duration::from_secs(30 * 60)))
        .http_status_as_error(false)
        .build()
        .into();
    let mut resp = agent
        .get(url)
        .header("User-Agent", user_agent())
        .call()
        .context("無法連線至下載位置")?;
    if resp.status() != 200 {
        bail!("下載失敗（HTTP {}）", resp.status().as_u16());
    }
    let total = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    let mut file =
        std::fs::File::create(dest).with_context(|| format!("無法寫入 {}", dest.display()))?;
    let mut reader = resp.body_mut().as_reader();
    let mut buf = vec![0u8; 64 * 1024];
    let mut done = 0u64;
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| anyhow!("下載不完整：{e}"))?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n])
            .with_context(|| format!("無法寫入 {}", dest.display()))?;
        done += n as u64;
        progress(done, total);
    }
    if total.is_some_and(|t| done < t) {
        bail!("下載不完整");
    }
    file.sync_all()
        .with_context(|| format!("無法寫入 {}", dest.display()))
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

/// 替換結束後（不論成敗）確保 `exe` 存在：self-replace 先把 exe 改名再複製新檔，中途失敗時
/// 原路徑可能已經沒有 exe（self-replace 1.5.1 `src/windows.rs` 的 `self_replace`），此時把已驗證的
/// 下載檔放回去；exe 存在時刪除下載檔。
pub fn ensure_exe(exe: &Path, download: &Path) -> std::io::Result<()> {
    if exe.exists() {
        match std::fs::remove_file(download) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    } else {
        std::fs::rename(download, exe)
    }
}

/// 替換後是否必須重新啟動：替換成功，或已終止作業（`kill_all` 後本行程無法再啟動 rustic）。
pub fn must_restart(replaced: bool, killed: bool) -> bool {
    replaced || killed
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

    /// 啟動只回應一次的 HTTP 伺服器：送出 `head`（狀態列與標頭，不含空行）與 `body` 後關閉連線。
    /// 回傳 URL 與收到的請求標頭。`Content-Length` 由呼叫端寫在 `head` 裡，可以故意與 body 不符。
    fn serve_once(head: String, body: Vec<u8>) -> (String, std::thread::JoinHandle<String>) {
        use std::io::{BufRead as _, BufReader, Write as _};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/x", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request = String::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
                request.push_str(&line);
            }
            write!(stream, "{head}\r\nConnection: close\r\n\r\n").unwrap();
            stream.write_all(&body).unwrap();
            request
        });
        (url, handle)
    }

    const RELEASE_JSON: &str = r#"{"tag_name":"v0.3.0","html_url":"https://h",
      "assets":[{"name":"kurabak.exe","browser_download_url":"https://e"},
                {"name":"kurabak.exe.sha256","browser_download_url":"https://s"}]}"#;

    fn json_head(status: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}",
            body.len()
        )
    }

    /// 失敗代表沒帶 GitHub API 要求的 User-Agent，或回應沒有解析成 Release。
    #[::core::prelude::v1::test]
    fn fetch_latest_parses_200() {
        let (url, req) = serve_once(json_head("200 OK", RELEASE_JSON), RELEASE_JSON.into());
        let r = fetch_latest(&url).unwrap();
        assert_eq!(r.version, semver::Version::new(0, 3, 0));
        let req = req.join().unwrap().to_ascii_lowercase();
        assert!(req.starts_with("get /x "), "{req}");
        assert!(req.contains("user-agent: kurabak/"), "{req}");
    }

    /// 失敗代表 repo 未公開／無 Release、或超過匿名查詢上限時，頁腳看不出原因。
    #[::core::prelude::v1::test]
    fn fetch_latest_404_and_403_have_reasons() {
        let (url, _) = serve_once(json_head("404 Not Found", "{}"), b"{}".to_vec());
        let e = format!("{:#}", fetch_latest(&url).unwrap_err());
        assert!(e.contains("找不到 Release"), "{e}");
        let (url, _) = serve_once(json_head("403 Forbidden", "{}"), b"{}".to_vec());
        let e = format!("{:#}", fetch_latest(&url).unwrap_err());
        assert!(e.contains("查詢次數上限"), "{e}");
    }

    /// 失敗代表下載內容沒有完整寫入，或進度沒有回報到最後一個位元組。
    #[::core::prelude::v1::test]
    fn download_writes_file_and_reports_progress() {
        let head = "HTTP/1.1 200 OK\r\nContent-Length: 1000".to_string();
        let (url, _) = serve_once(head, vec![7u8; 1000]);
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("new.exe");
        let mut last = None;
        download(&url, &dest, |done, total| last = Some((done, total))).unwrap();
        assert_eq!(std::fs::metadata(&dest).unwrap().len(), 1000);
        assert_eq!(last, Some((1000, Some(1000))));
    }

    /// 失敗代表連線中斷時留下不完整的 exe，之後可能被拿去替換。
    #[::core::prelude::v1::test]
    fn truncated_download_fails_and_removes_file() {
        let head = "HTTP/1.1 200 OK\r\nContent-Length: 1000".to_string();
        let (url, _) = serve_once(head, vec![7u8; 10]);
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("new.exe");
        let e = format!("{:#}", download(&url, &dest, |_, _| {}).unwrap_err());
        assert!(e.contains("下載不完整"), "{e}");
        assert!(!dest.exists());
    }

    /// 失敗代表替換中途失敗、原路徑已沒有 exe 時，已驗證的新版仍被刪掉，下次登入時程式不見了。
    #[::core::prelude::v1::test]
    fn ensure_exe_restores_missing_exe_from_download() {
        let dir = tempfile::tempdir().unwrap();
        let (exe, tmp) = (dir.path().join("kurabak.exe"), dir.path().join("dl"));
        std::fs::write(&tmp, "new").unwrap();
        ensure_exe(&exe, &tmp).unwrap();
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "new");
        assert!(!tmp.exists());
    }

    /// 失敗代表 exe 還在時暫存檔沒有清掉，或把既有的 exe 覆蓋掉。
    #[::core::prelude::v1::test]
    fn ensure_exe_keeps_existing_exe_and_removes_download() {
        let dir = tempfile::tempdir().unwrap();
        let (exe, tmp) = (dir.path().join("kurabak.exe"), dir.path().join("dl"));
        std::fs::write(&exe, "old").unwrap();
        std::fs::write(&tmp, "new").unwrap();
        ensure_exe(&exe, &tmp).unwrap();
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "old");
        assert!(!tmp.exists());
    }

    /// 失敗代表終止作業後（rustic 已無法再啟動）替換失敗時，舊版被留著繼續跑而靜默停止備份；
    /// 或沒終止作業、也沒替換成功時卻重新啟動。
    #[::core::prelude::v1::test]
    fn restart_after_replace_or_kill() {
        assert!(must_restart(true, false));
        assert!(must_restart(true, true));
        assert!(must_restart(false, true));
        assert!(!must_restart(false, false));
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
