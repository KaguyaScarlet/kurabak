//! 還原畫面對 rustic 的查詢。皆為阻塞呼叫，UI 端放到背景執行。
//!
//! 失敗時錯誤訊息包含 rustic stderr 原文，供錯誤面板顯示完整內容。

use std::path::Path;

use anyhow::{Context as _, Result, bail};
use rustic_helper::paths::Layout;
use rustic_helper::rustic::{Run, Rustic, strip_ansi};
use serde::Deserialize;

use crate::applog;
use crate::model::progress::{repo_size, snapshot_count};
use crate::model::snapshot::{RestoreSummary, parse_restore_summary};

pub struct SnapshotInfo {
    pub id: String,
    pub time: String,
    pub paths: Vec<String>,
    pub files: Option<u64>,
    pub bytes: Option<u64>,
}

impl SnapshotInfo {
    pub fn short_id(&self) -> &str {
        self.id.get(..8).unwrap_or(&self.id)
    }

    /// 快照 `paths` 是 `X:...` 形式即為 Windows 快照。
    pub fn is_windows(&self) -> bool {
        self.paths
            .first()
            .is_some_and(|p| p.as_bytes().get(1) == Some(&b':'))
    }

    /// 本地時區的 `YYYY-MM-DD HH:MM`；解析不了時原樣回傳。
    pub fn local_time(&self) -> String {
        match self.time.parse::<jiff::Timestamp>() {
            Ok(t) => t
                .to_zoned(jiff::tz::TimeZone::system())
                .strftime("%Y-%m-%d %H:%M")
                .to_string(),
            Err(_) => self.time.clone(),
        }
    }
}

#[derive(Deserialize)]
struct Group {
    snapshots: Vec<RawSnapshot>,
}

#[derive(Deserialize)]
struct RawSnapshot {
    id: String,
    time: String,
    #[serde(default)]
    paths: Vec<String>,
    summary: Option<RawSummary>,
}

#[derive(Deserialize)]
struct RawSummary {
    total_files_processed: u64,
    total_bytes_processed: u64,
}

/// 依 time 由新到舊。
pub fn snapshots(layout: &Layout, job: &str) -> Result<Vec<SnapshotInfo>> {
    let run = capture(layout, job, "snapshots", &["snapshots", "--json"])?;
    parse_snapshots(run.stdout.as_bytes())
}

fn parse_snapshots(json: &[u8]) -> Result<Vec<SnapshotInfo>> {
    let groups: Vec<Group> =
        serde_json::from_slice(json).context("無法解析 rustic snapshots --json 的輸出")?;
    let mut all: Vec<(Option<jiff::Timestamp>, SnapshotInfo)> = groups
        .into_iter()
        .flat_map(|g| g.snapshots)
        .map(|s| {
            let info = SnapshotInfo {
                files: s.summary.as_ref().map(|x| x.total_files_processed),
                bytes: s.summary.as_ref().map(|x| x.total_bytes_processed),
                id: s.id,
                time: s.time,
                paths: s.paths,
            };
            (info.time.parse().ok(), info)
        })
        .collect();
    // 時間字串帶各自的時區位移，字典序不等於時間先後
    all.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.time.cmp(&a.1.time)));
    Ok(all.into_iter().map(|(_, s)| s).collect())
}

/// `rustic ls --json <id>` 的 stdout 原始位元組。
pub fn ls(layout: &Layout, job: &str, snapshot_id: &str) -> Result<Vec<u8>> {
    let rustic = Rustic::new(layout, job);
    let args = ["ls", "--json", snapshot_id];
    let cmd = rustic.command_line(&args);
    applog::line(&format!("{job}：{cmd}"));
    let out = rustic
        .capture_bytes("ls", &args)
        .with_context(|| format!("無法執行 {cmd}"))
        .inspect_err(|e| applog::line(&format!("{job}：{e:#}")))?;
    if !out.status.success() {
        let msg = failure_text(&cmd, out.status.code(), &out.stderr, out.log.as_deref());
        applog::line(&format!("{job}：{msg}"));
        bail!(msg);
    }
    applog::line(&format!(
        "{job}：rustic ls 完成，{} bytes",
        out.stdout.len()
    ));
    Ok(out.stdout)
}

/// `source` 是 `<id>:<快照內路徑>`。
pub fn restore_dry_run(
    layout: &Layout,
    job: &str,
    source: &str,
    target: &Path,
) -> Result<RestoreSummary> {
    let target = path_arg(target)?;
    let run = capture(
        layout,
        job,
        "restore",
        &["restore", "--dry-run", source, target],
    )?;
    // rustic 0.11.4 的 `Files:` 摘要行在 stdout 與 stderr 都可能出現，兩者一起找
    let text = format!("{}\n{}", run.stdout, run.stderr);
    match parse_restore_summary(&text) {
        Some(s) => {
            applog::line(&format!(
                "{job}：預檢結果為還原 {} 個、覆寫 {} 個，目的地另有 {} 個",
                s.to_restore, s.to_modify, s.additional
            ));
            Ok(s)
        }
        None => bail!("無法解析 rustic restore --dry-run 的輸出：\n{text}"),
    }
}

pub fn restore(layout: &Layout, job: &str, source: &str, target: &Path) -> Result<()> {
    let target = path_arg(target)?;
    capture(layout, job, "restore", &["restore", source, target])?;
    Ok(())
}

pub struct RepoUsage {
    pub bytes: u64,
    pub snapshots: u64,
}

/// `rustic repoinfo --json`：repo 佔用的大小與快照數。會連遠端。
pub fn repo_usage(layout: &Layout, job: &str) -> Result<RepoUsage> {
    let run = capture(layout, job, "repoinfo", &["repoinfo", "--json"])?;
    let json = run.stdout.as_bytes();
    let usage = RepoUsage {
        bytes: repo_size(json)?,
        snapshots: snapshot_count(json)?,
    };
    applog::line(&format!(
        "{job}：空間用量 {}，{} 個快照",
        human_size(usage.bytes),
        usage.snapshots
    ));
    Ok(usage)
}

fn path_arg(p: &Path) -> Result<&str> {
    p.to_str()
        .with_context(|| format!("目的地路徑含有無法處理的字元：{}", p.display()))
}

fn capture(layout: &Layout, job: &str, verb: &str, args: &[&str]) -> Result<Run> {
    let rustic = Rustic::new(layout, job);
    let cmd = rustic.command_line(args);
    applog::line(&format!("{job}：{cmd}"));
    let run = rustic
        .capture(verb, args)
        .with_context(|| format!("無法執行 {cmd}"))
        .inspect_err(|e| applog::line(&format!("{job}：{e:#}")))?;
    if !run.ok() {
        let msg = failure_text(&cmd, run.status.code(), &run.stderr, run.log.as_deref());
        applog::line(&format!("{job}：{msg}"));
        bail!(msg);
    }
    applog::line(&format!("{job}：rustic {verb} 完成"));
    Ok(run)
}

/// 錯誤面板第二層的內容（設計 §6.1）：執行的指令、exit code、log 位置、stderr 原文。
fn failure_text(cmd: &str, code: Option<i32>, stderr: &str, log: Option<&Path>) -> String {
    let log = match log {
        Some(p) => format!("log：{}\n", p.display()),
        None => String::new(),
    };
    format!(
        "rustic 執行失敗（exit code {}）\n指令：{cmd}\n{log}\n{}",
        code.unwrap_or(-1),
        strip_ansi(stderr).trim_end()
    )
}

pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = bytes as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{bytes} B")
    } else {
        format!("{v:.1} {}", UNITS[i])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::snapshot::{build_tree, restore_target, to_snapshot_path};

    /// 失敗代表快照表格的順序不是由新到舊（不同時區位移的時間被當字串比較）。
    #[test]
    fn snapshots_sorted_newest_first_across_offsets() {
        let json = br#"[{"snapshots":[
            {"id":"aaaaaaaaaaaa","time":"2026-11-06T10:00:00+08:00","paths":["/src"]},
            {"id":"bbbbbbbbbbbb","time":"2026-11-06T03:30:00+00:00","paths":["/src"],
             "summary":{"total_files_processed":3,"total_bytes_processed":2048}}
        ]},{"snapshots":[
            {"id":"cccccccccccc","time":"2026-11-05T23:00:00+00:00","paths":["D:\\"]}
        ]}]"#;
        let s = parse_snapshots(json).unwrap();
        let ids: Vec<&str> = s.iter().map(|x| x.short_id()).collect();
        assert_eq!(ids, ["bbbbbbbb", "aaaaaaaa", "cccccccc"]);
        assert_eq!((s[0].files, s[0].bytes), (Some(3), Some(2048)));
        assert_eq!(s[1].files, None);
        assert!(s[2].is_windows());
        assert!(!s[0].is_windows());
    }

    /// 失敗代表錯誤面板的完整內容少了指令、log 位置或 stderr 原文，
    /// 或 stderr 的 ANSI 色碼沒去掉。
    #[test]
    fn failure_text_has_command_log_and_stderr() {
        let t = failure_text(
            "rustic -P /cfg/j.toml ls --json abc",
            Some(1),
            "\u{1b}[31merror:\u{1b}[0m boom\n",
            Some(Path::new("/root/jobs/j/state/ls.log")),
        );
        assert_eq!(
            t,
            "rustic 執行失敗（exit code 1）\n指令：rustic -P /cfg/j.toml ls --json abc\n\
             log：/root/jobs/j/state/ls.log\n\nerror: boom"
        );
    }

    #[test]
    fn human_size_units() {
        assert_eq!(human_size(4), "4 B");
        assert_eq!(human_size(2048), "2.0 KB");
        assert_eq!(human_size(5 * 1024 * 1024 * 1024), "5.0 GB");
    }

    /// 整合測試：只在 `RUSTIC_HELPER_IT=1` 時執行，需要本機 rustic 與計畫「手動驗證環境」
    /// 建好的測試 repo（`RUSTIC_HELPER_ROOT`／`RUSTIC_HELPER_RUSTIC_CONFIG_DIR` 指向它）。
    /// 失敗代表 GUI 用的 rustic 指令或路徑轉換在真實 repo 上不成立：
    /// 讀不到快照、ls 建不出樹、dry-run 的計數不對、還原資料夾沒有建立同名子資料夾，
    /// 或密碼錯誤時錯誤面板認不出「repo 密碼錯誤」。
    #[test]
    fn it_snapshots_ls_and_restore() {
        if std::env::var("RUSTIC_HELPER_IT").as_deref() != Ok("1") {
            return;
        }
        let layout = Layout::discover().unwrap();
        let job = layout
            .job_names()
            .unwrap()
            .into_iter()
            .next()
            .expect("沒有任何 job");

        let snaps = snapshots(&layout, &job).unwrap();
        assert!(!snaps.is_empty());
        let snap = &snaps[0];

        let tree = build_tree(&snap.paths, &ls(&layout, &job, &snap.id).unwrap()).unwrap();
        let root = &tree.roots[0];
        assert!(!root.children.is_empty());

        let mut dir = root;
        while let Some(d) = dir.children.iter().find(|c| c.is_dir) {
            dir = d;
        }
        let file = dir
            .children
            .iter()
            .find(|c| !c.is_dir)
            .or_else(|| root.children.iter().find(|c| !c.is_dir))
            .expect("快照裡沒有檔案");
        let source = |tree_path: &str| {
            format!(
                "{}:{}",
                snap.id,
                to_snapshot_path(tree_path, snap.is_windows())
            )
        };

        let dest = tempfile::tempdir().unwrap();
        let target = restore_target(dest.path(), &file.name, false);
        let s = restore_dry_run(&layout, &job, &source(&file.tree_path), &target).unwrap();
        assert_eq!((s.to_restore, s.to_modify), (1, 0));

        restore(&layout, &job, &source(&file.tree_path), &target).unwrap();
        let restored = target.join(&file.name);
        assert!(restored.is_file(), "{} 不存在", restored.display());

        std::fs::write(&restored, "changed by test").unwrap();
        let s = restore_dry_run(&layout, &job, &source(&file.tree_path), &target).unwrap();
        assert_eq!((s.to_restore, s.to_modify), (0, 1));

        let folder = &root
            .children
            .iter()
            .find(|c| c.is_dir)
            .expect("快照裡沒有資料夾");
        let target = restore_target(dest.path(), &folder.name, true);
        restore(&layout, &job, &source(&folder.tree_path), &target).unwrap();
        assert!(dest.path().join(&folder.name).is_dir());
        assert!(
            std::fs::read_dir(&target).unwrap().next().is_some(),
            "{} 是空的",
            target.display()
        );

        let bad = tempfile::tempdir().unwrap();
        let profile = std::fs::read_to_string(layout.rustic_profile(&job)).unwrap();
        let profile: Vec<String> = profile
            .lines()
            .map(|l| {
                if l.trim_start().starts_with("password") {
                    "password = \"not-the-password\"".to_string()
                } else {
                    l.to_string()
                }
            })
            .collect();
        std::fs::write(bad.path().join(format!("{job}.toml")), profile.join("\n")).unwrap();
        let bad_layout = Layout::new(bad.path().join("root"), bad.path());
        let err = format!(
            "{:#}",
            snapshots(&bad_layout, &job).err().expect("密碼錯了卻成功")
        );
        assert_eq!(
            rustic_helper::rustic::explain_failure(&err),
            Some("repo 密碼錯誤"),
            "{err}"
        );
        let profile = bad_layout.rustic_profile(&job);
        assert!(
            err.contains(&format!("-P {} snapshots --json", profile.display())),
            "{err}"
        );
        assert!(err.contains("log："), "{err}");
    }
}
