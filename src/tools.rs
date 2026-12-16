//! 外部工具（rustic、rclone）的位置：決定子行程的 PATH 與 rustic 執行檔。
//!
//! 從 Finder 或 Dock 啟動的 macOS App 只繼承精簡的 PATH，不含 Homebrew 的目錄，
//! 所以子行程的 PATH 依序為：設定頁指定的目錄、（Windows）執行檔所在目錄、繼承的 PATH、常見安裝目錄。

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};

/// 設定頁指定的工具位置；未指定的欄位走搜尋目錄。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ToolPaths {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rustic: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rclone: Option<PathBuf>,
}

static CONFIGURED: RwLock<ToolPaths> = RwLock::new(ToolPaths {
    rustic: None,
    rclone: None,
});

fn configured() -> ToolPaths {
    CONFIGURED.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// 設定本行程使用的工具位置。
pub fn configure(paths: ToolPaths) {
    *CONFIGURED.write().unwrap_or_else(|e| e.into_inner()) = paths;
}

#[cfg(unix)]
fn well_known_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = ["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin"]
        .into_iter()
        .map(PathBuf::from)
        .collect();
    if let Some(home) = std::env::home_dir() {
        dirs.push(home.join(".cargo/bin"));
    }
    dirs
}

#[cfg(windows)]
fn well_known_dirs() -> Vec<PathBuf> {
    Vec::new()
}

/// 優先於繼承 PATH 的目錄。Windows 為執行檔所在目錄（rustic.exe 可放在 kurabak.exe 旁）。
#[cfg(windows)]
fn leading_dirs() -> Vec<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .into_iter()
        .collect()
}

#[cfg(unix)]
fn leading_dirs() -> Vec<PathBuf> {
    Vec::new()
}

/// 搜尋目錄：指定位置所在的目錄、`leading`、繼承的 PATH、`well_known`；重複的只留第一個。
/// rclone 的目錄排在 rustic 之前：rustic 以絕對路徑啟動，此順序只影響它找到哪個 rclone。
fn search_dirs(
    cfg: &ToolPaths,
    leading: &[PathBuf],
    inherited: Option<&OsStr>,
    well_known: &[PathBuf],
) -> Vec<PathBuf> {
    let specified = [&cfg.rclone, &cfg.rustic]
        .into_iter()
        .flatten()
        .filter_map(|p| p.parent())
        .map(Path::to_path_buf);
    let inherited = inherited.into_iter().flat_map(std::env::split_paths);
    let mut dirs: Vec<PathBuf> = Vec::new();
    for dir in specified
        .chain(leading.iter().cloned())
        .chain(inherited)
        .chain(well_known.iter().cloned())
    {
        if !dir.as_os_str().is_empty() && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

/// 給子行程的 PATH。
pub fn search_path() -> OsString {
    let inherited = std::env::var_os("PATH");
    let dirs = search_dirs(
        &configured(),
        &leading_dirs(),
        inherited.as_deref(),
        &well_known_dirs(),
    );
    std::env::join_paths(dirs).unwrap_or_else(|_| inherited.unwrap_or_default())
}

fn find_in_search_path(name: &str) -> Option<PathBuf> {
    // 繼承的 PATH 若含相對目錄，which_in 以此處傳入的 cwd 解析。
    which::which_in(name, Some(search_path()), std::env::temp_dir()).ok()
}

/// 指定了 rustic 位置就只認該位置（檔案須存在），不退回搜尋目錄；未指定才在搜尋目錄找。
pub fn find_rustic() -> Option<PathBuf> {
    match configured().rustic {
        Some(p) => p.is_file().then_some(p),
        None => find_in_search_path("rustic"),
    }
}

/// 指定了 rclone 位置就只認該位置（檔案須存在）；未指定才在搜尋目錄找。
pub fn find_rclone() -> Option<PathBuf> {
    match configured().rclone {
        Some(p) => p.is_file().then_some(p),
        None => find_in_search_path("rclone"),
    }
}

/// 啟動 rustic 用的路徑。找不到時回傳指定的位置或 `rustic`，讓啟動失敗的訊息顯示它。
pub fn rustic_exe() -> PathBuf {
    find_rustic()
        .or_else(|| configured().rustic)
        .unwrap_or_else(|| PathBuf::from("rustic"))
}

fn check_file(path: &Path) -> Result<()> {
    if !path.is_absolute() {
        bail!("須為絕對路徑：{}", path.display());
    }
    if !path.is_file() {
        bail!("找不到檔案：{}", path.display());
    }
    Ok(())
}

/// 設定頁指定的 rustic 須為存在的檔案。
pub fn check_rustic_path(path: &Path) -> Result<()> {
    check_file(path)
}

/// 設定頁指定的 rclone 須為存在的檔案，且檔名為 `rclone`（Windows 為 `rclone.exe`）：rustic 以此名稱呼叫 rclone。
pub fn check_rclone_path(path: &Path) -> Result<()> {
    check_file(path)?;
    let name = path.file_name().and_then(OsStr::to_str).unwrap_or_default();
    let ok = if cfg!(windows) {
        name.eq_ignore_ascii_case("rclone.exe")
    } else {
        name == "rclone"
    };
    if !ok {
        bail!("檔名須為 rclone：rustic 以此名稱呼叫 rclone");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 失敗代表設定頁指定的位置（rclone 先於 rustic）沒有優先、執行檔目錄沒有排在繼承 PATH 之前、常見安裝目錄沒有補上，或 PATH 出現重複目錄。
    #[test]
    fn search_dirs_order_and_dedup() {
        let cfg = ToolPaths {
            rustic: Some("/a/rustic".into()),
            rclone: Some("/b/rclone".into()),
        };
        let inherited = std::env::join_paths(["/usr/bin", "/opt/homebrew/bin"]).unwrap();
        let leading = [PathBuf::from("/exe"), PathBuf::from("/usr/bin")];
        let wk = [
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/usr/local/bin"),
        ];
        assert_eq!(
            search_dirs(&cfg, &leading, Some(&inherited), &wk),
            [
                "/b",
                "/a",
                "/exe",
                "/usr/bin",
                "/opt/homebrew/bin",
                "/usr/local/bin"
            ]
            .map(PathBuf::from)
        );
    }

    /// 失敗代表檔名不是 rclone 的執行檔被接受；rustic 以 `rclone` 為名呼叫，這種設定不會生效。
    #[test]
    fn rclone_path_must_be_named_rclone() {
        let d = tempfile::tempdir().unwrap();
        for name in ["rclone-v1.68", "rclone.sh"] {
            let bad = d.path().join(name);
            std::fs::write(&bad, "").unwrap();
            assert!(
                format!("{:#}", check_rclone_path(&bad).unwrap_err()).contains("檔名須為 rclone")
            );
        }
        let good = d.path().join(if cfg!(windows) {
            "rclone.exe"
        } else {
            "rclone"
        });
        std::fs::write(&good, "").unwrap();
        check_rclone_path(&good).unwrap();
        assert!(check_rclone_path(&d.path().join("missing/rclone")).is_err());
    }

    /// 失敗代表相對路徑被接受；子行程的工作目錄不固定，相對路徑會指到不同檔案。
    #[test]
    fn tool_paths_must_be_absolute() {
        for check in [check_rustic_path, check_rclone_path] {
            let err = check(Path::new("rclone")).unwrap_err();
            assert!(format!("{err:#}").contains("須為絕對路徑"));
        }
    }
}
