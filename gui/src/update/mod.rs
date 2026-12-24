//! 內建更新：查詢 GitHub 最新 Release、下載並比對 SHA-256（設計 2026-11-30-self-update），
//! 以及各平台的替換與重新啟動 [`Install`]（macOS 見設計 2026-12-24-macos-self-update）。
//! 狀態與畫面在 `ui::updater`。

#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(unix, path = "unix.rs")]
mod imp;

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, anyhow, bail};
use serde::Deserialize;

pub use imp::Install;

const API: &str = "https://api.github.com/repos/KaguyaScarlet/kurabak/releases/latest";

/// 本平台用來更新的附件與它的校驗檔。
#[cfg(windows)]
pub const ASSET: &str = "kurabak.exe";
#[cfg(windows)]
pub const SHA_ASSET: &str = "kurabak.exe.sha256";
#[cfg(unix)]
pub const ASSET: &str = "Kurabak.app.zip";
#[cfg(unix)]
pub const SHA_ASSET: &str = "Kurabak.app.zip.sha256";

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: semver::Version,
    /// Release 頁面，「版本說明」開啟它。
    pub html_url: String,
    pub url: String,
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

/// 解析 `releases/latest` 的回應。缺少附件或校驗檔時視為無法更新。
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
        url: asset(ASSET)?,
        sha256_url: asset(SHA_ASSET)?,
        html_url: r.html_url,
    })
}

/// 查詢新版的網址。debug 建置可由 `KURABAK_UPDATE_API` 指定，供本機測試更新流程。
pub fn api() -> String {
    #[cfg(debug_assertions)]
    if let Ok(url) = std::env::var("KURABAK_UPDATE_API") {
        return url;
    }
    API.to_string()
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
    parse_release(&fetch_latest_json(api)?)
}

/// GitHub `releases/latest` 的回應原文。
pub fn fetch_latest_json(api: &str) -> anyhow::Result<String> {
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
    resp.body_mut()
        .read_to_string()
        .context("無法讀取 GitHub 的回應")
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

/// 下載附件到 `dest`，每讀一塊回報（已下載位元組, Content-Length）。失敗時刪除 `dest`。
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
    // 下載期間作業被凍結，連線卡住不能無限等下去；30 分鐘足以在慢速網路下載完附件。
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

/// 執行檔所在的 `.app`。不在 `.app` 內，或從 App Translocation 的唯讀路徑執行時無法更新。
#[cfg_attr(windows, allow(dead_code))] // 只有 unix 的 Install 使用；測試涵蓋所有平台
fn bundle_of(exe: &Path) -> anyhow::Result<PathBuf> {
    if crate::autostart::is_translocated(exe) {
        bail!("請將 Kurabak 移至「應用程式」資料夾後重新開啟");
    }
    exe.parent()
        .filter(|macos| macos.ends_with("Contents/MacOS"))
        .and_then(|macos| macos.ancestors().nth(2))
        .filter(|app| app.extension().is_some_and(|e| e == "app"))
        .map(Path::to_path_buf)
        .ok_or_else(|| anyhow!("不是從 Kurabak.app 執行，無法更新"))
}

/// 從 `codesign -d -r-` 的輸出取出 designated requirement：系統以它認定兩個版本是同一個程式。
#[cfg_attr(windows, allow(dead_code))] // 只有 unix 的 Install 使用；測試涵蓋所有平台
fn designated_requirement(codesign_output: &str) -> Option<&str> {
    codesign_output.lines().find_map(|line| {
        line.trim_start_matches("# ")
            .strip_prefix("designated => ")
            .map(str::trim)
    })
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
        let r = parse_release(&release_json()).unwrap();
        assert_eq!(
            r,
            Release {
                version: semver::Version::new(0, 3, 0),
                html_url: "https://h".into(),
                url: "https://e".into(),
                sha256_url: "https://s".into(),
            }
        );
    }

    /// 失敗代表缺少校驗檔的 Release 仍被當成可更新，下載後無從驗證。
    #[::core::prelude::v1::test]
    fn parse_release_requires_both_assets() {
        let json = release_json().replace(SHA_ASSET, "other");
        let e = parse_release(&json).unwrap_err();
        assert!(format!("{e:#}").contains(SHA_ASSET), "{e:#}");
    }

    fn rel(v: &str) -> Release {
        Release {
            version: v.parse().unwrap(),
            html_url: String::new(),
            url: String::new(),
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

    fn release_json() -> String {
        format!(
            r#"{{"tag_name":"v0.3.0","html_url":"https://h",
              "assets":[{{"name":"{ASSET}","browser_download_url":"https://e"}},
                        {{"name":"{SHA_ASSET}","browser_download_url":"https://s"}}]}}"#
        )
    }

    fn json_head(status: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}",
            body.len()
        )
    }

    /// 失敗代表沒帶 GitHub API 要求的 User-Agent，或回應沒有解析成 Release。
    #[::core::prelude::v1::test]
    fn fetch_latest_parses_200() {
        let (url, req) = serve_once(json_head("200 OK", &release_json()), release_json().into());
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

    /// 失敗代表連線中斷時留下不完整的檔案，之後可能被拿去替換。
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

    /// 失敗代表更新會替換錯誤的資料夾，或改過名稱、不在「應用程式」的 Kurabak 無法更新。
    #[::core::prelude::v1::test]
    fn bundle_of_finds_app_from_exe() {
        let f = |p: &str| bundle_of(Path::new(p));
        assert_eq!(
            f("/Applications/Kurabak.app/Contents/MacOS/kurabak").unwrap(),
            Path::new("/Applications/Kurabak.app")
        );
        assert_eq!(
            f("/Users/a/Applications/備份 工具.app/Contents/MacOS/kurabak").unwrap(),
            Path::new("/Users/a/Applications/備份 工具.app")
        );
        // 上層資料夾碰巧以 .app 結尾，但執行檔不在 .app 的標準位置
        for p in [
            "/repo/target/debug/kurabak",
            "/x/My.app/target/debug/kurabak",
        ] {
            let e = format!("{:#}", f(p).unwrap_err());
            assert!(e.contains("不是從 Kurabak.app 執行，無法更新"), "{e}");
        }
        let e = f("/private/var/folders/x/AppTranslocation/1/d/Kurabak.app/Contents/MacOS/kurabak")
            .unwrap_err();
        let e = format!("{e:#}");
        assert!(
            e.contains("請將 Kurabak 移至「應用程式」資料夾後重新開啟"),
            "{e}"
        );
    }

    /// 失敗代表取不到目前程式的簽章條件，所有更新都會被拒絕。
    #[::core::prelude::v1::test]
    fn designated_requirement_reads_codesign_output() {
        let out = "Executable=/A.app/Contents/MacOS/kurabak\n\
                   designated => identifier \"a.b\" and certificate root = H\"00\"\n";
        assert_eq!(
            designated_requirement(out),
            Some("identifier \"a.b\" and certificate root = H\"00\"")
        );
        // ad-hoc 簽章時 codesign 在前面加上 `# `
        assert_eq!(
            designated_requirement("# designated => cdhash H\"00\"\n"),
            Some("cdhash H\"00\"")
        );
        assert_eq!(
            designated_requirement("code object is not signed at all\n"),
            None
        );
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
