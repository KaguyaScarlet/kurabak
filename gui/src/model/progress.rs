//! rustic 輸出的解析：`backup --json-progress` 的進度行與 `repoinfo --json`。

use anyhow::{Context as _, Result};
use serde::Deserialize;

const STATUS_PREFIX: &str = r#"{"message_type":"status""#;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BackupProgress {
    /// 0–100
    pub percent: f64,
    pub bytes_done: u64,
    pub total_bytes: u64,
}

#[derive(Deserialize)]
struct RawStatus {
    percent_done: f64,
    total_bytes: u64,
    bytes_done: u64,
}

/// 在一行中找 `{"message_type":"status"` 開頭的 JSON 並解析；其他行回傳 None。
/// rustic 0.11.4 的進度 JSON 可能出現在 stdout 或 stderr（呼叫端不區分兩者），
/// 也可能和 `[INFO]` 訊息擠在同一行，所以從前綴出現的位置開始解析，忽略 JSON 之後的內容。
pub fn parse_progress_line(line: &str) -> Option<BackupProgress> {
    let start = line.find(STATUS_PREFIX)?;
    let mut values = serde_json::Deserializer::from_str(&line[start..]).into_iter::<RawStatus>();
    let s = values.next()?.ok()?;
    Some(BackupProgress {
        percent: (s.percent_done * 100.0).clamp(0.0, 100.0),
        bytes_done: s.bytes_done,
        total_bytes: s.total_bytes,
    })
}

#[derive(Deserialize)]
struct RepoInfo {
    files: RepoFiles,
}

#[derive(Deserialize)]
struct RepoFiles {
    repo: Vec<RepoFile>,
}

#[derive(Deserialize)]
struct RepoFile {
    tpe: String,
    count: u64,
    size: u64,
}

fn repo_files(json: &[u8]) -> Result<Vec<RepoFile>> {
    let info: RepoInfo =
        serde_json::from_slice(json).context("無法解析 rustic repoinfo --json 的輸出")?;
    Ok(info.files.repo)
}

/// `files.repo[].size` 加總：repo 在遠端實際佔用的大小。
pub fn repo_size(repoinfo_json: &[u8]) -> Result<u64> {
    Ok(repo_files(repoinfo_json)?.iter().map(|f| f.size).sum())
}

/// `files.repo` 中 `tpe = "snapshot"` 的 count。
pub fn snapshot_count(repoinfo_json: &[u8]) -> Result<u64> {
    Ok(repo_files(repoinfo_json)?
        .iter()
        .filter(|f| f.tpe == "snapshot")
        .map(|f| f.count)
        .sum())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 失敗代表進度條讀不到夾在 log 雜訊裡的進度，或把 summary／一般訊息當成進度。
    #[test]
    fn progress_line_inside_log_noise() {
        let l = r#"[{"message_type":"status","seconds_elapsed":0,"percent_done":0.5,"total_bytes":10,"bytes_done":5}"#;
        let p = parse_progress_line(l).unwrap();
        assert_eq!((p.bytes_done, p.total_bytes), (5, 10));
        assert_eq!(p.percent, 50.0);
        assert!(parse_progress_line("[INFO] backup done").is_none());
        assert!(parse_progress_line(r#"{"message_type":"summary","files_new":0}"#).is_none());
    }

    /// 失敗代表 JSON 後面接著其他文字時整行被丟掉。
    #[test]
    fn progress_line_with_trailing_text() {
        let l = r#"{"message_type":"status","seconds_elapsed":3,"percent_done":1.0,"total_bytes":4,"bytes_done":4}[INFO] backup of /src done."#;
        assert_eq!(parse_progress_line(l).unwrap().percent, 100.0);
    }

    /// 失敗代表空間用量的加總漏了某類檔案，或快照數取錯欄位。
    #[test]
    fn repo_size_sums_repo_files() {
        let j = br#"{"files":{"repo":[{"tpe":"key","count":1,"size":363},{"tpe":"pack","count":4,"size":7782}]}}"#;
        assert_eq!(repo_size(j).unwrap(), 8145);
        assert_eq!(snapshot_count(j).unwrap(), 0);
        let j = br#"{"files":{"repo":[{"tpe":"snapshot","count":3,"size":573}]},"index":{}}"#;
        assert_eq!(snapshot_count(j).unwrap(), 3);
        assert!(repo_size(b"[INFO] nope").is_err());
    }
}
