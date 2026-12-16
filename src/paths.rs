//! 檔案佈局（DESIGN.md §4）。
//!
//! 每個路徑只有一份來源，其餘模組一律向 [`Layout`] 要，不自行拼字串。

use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};

/// 覆寫工作根目錄（預設見 [`default_root`]）。
pub const ROOT_ENV: &str = "KURABAK_ROOT";

/// 覆寫 rustic 設定檔目錄（預設與 rustic 自己的第一順位搜尋目錄相同）。
pub const CONFIG_DIR_ENV: &str = "KURABAK_RUSTIC_CONFIG_DIR";

/// 工具認得的所有目錄。
#[derive(Debug, Clone)]
pub struct Layout {
    root: PathBuf,
    rustic_config_dir: PathBuf,
}

impl Layout {
    /// 由環境決定佈局。
    pub fn discover() -> Result<Self> {
        let root = match std::env::var_os(ROOT_ENV) {
            Some(v) => PathBuf::from(v),
            None => default_root()?,
        };
        let rustic_config_dir = match std::env::var_os(CONFIG_DIR_ENV) {
            Some(v) => PathBuf::from(v),
            None => default_rustic_config_dir()?,
        };
        Ok(Self {
            root,
            rustic_config_dir,
        })
    }

    /// 明確指定兩個目錄，供測試使用。
    pub fn new(root: impl Into<PathBuf>, rustic_config_dir: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            rustic_config_dir: rustic_config_dir.into(),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// 排除清單庫。各 job 的 rustic profile 以絕對路徑引用這裡的檔案，改一份即影響
    /// 所有引用它的 job（DESIGN.md §7）。
    pub fn excludes_dir(&self) -> PathBuf {
        self.root.join("excludes")
    }

    pub fn jobs_dir(&self) -> PathBuf {
        self.root.join("jobs")
    }

    pub fn job(&self, name: &str) -> JobPaths {
        JobPaths {
            dir: self.jobs_dir().join(name),
        }
    }

    /// rustic profile 的位置。排程以絕對路徑指向它（DESIGN.md §4）。
    pub fn rustic_profile(&self, name: &str) -> PathBuf {
        self.rustic_config_dir.join(format!("{name}.toml"))
    }

    pub fn rustic_config_dir(&self) -> &Path {
        &self.rustic_config_dir
    }

    /// 列出所有 job 名稱（有 `kurabak.toml` 的目錄才算）。
    pub fn job_names(&self) -> Result<Vec<String>> {
        let dir = self.jobs_dir();
        if !dir.exists() {
            return Ok(Vec::new());
        }
        let mut names = Vec::new();
        for entry in
            std::fs::read_dir(&dir).with_context(|| format!("讀取 {} 失敗", dir.display()))?
        {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if self.job(&name).helper_file().is_file() {
                names.push(name);
            }
        }
        names.sort();
        Ok(names)
    }
}

/// 單一 job 目錄下的所有位置。
#[derive(Debug, Clone)]
pub struct JobPaths {
    dir: PathBuf,
}

impl JobPaths {
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// 排程時間與 init 參數，rustic 不管的東西（DESIGN.md §6）。
    pub fn helper_file(&self) -> PathBuf {
        self.dir.join("kurabak.toml")
    }

    pub fn secrets_dir(&self) -> PathBuf {
        self.dir.join("secrets")
    }

    /// 遺失即資料永久無法還原（DESIGN.md §4）。
    pub fn password_file(&self) -> PathBuf {
        self.secrets_dir().join("repo-password.txt")
    }

    pub fn repo_config_json(&self) -> PathBuf {
        self.secrets_dir().join("repo-config.json")
    }

    pub fn cache_dir(&self) -> PathBuf {
        self.dir.join("cache")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.dir.join("logs")
    }

    /// 本工具的執行紀錄（子行程 stderr 原文等，DESIGN.md §13 防護 10）。
    pub fn state_dir(&self) -> PathBuf {
        self.dir.join("state")
    }

    /// 把 `status.toml` 記的 log 名稱解成路徑：含 `/` 的是相對 job 目錄的路徑，
    /// 不含的是舊紀錄，只有 `state/` 底下的檔名。
    pub fn resolve_log(&self, name: &str) -> PathBuf {
        if name.contains('/') {
            self.dir.join(name)
        } else {
            self.state_dir().join(name)
        }
    }

    /// 任務歷程，一行一筆 JSON。
    pub fn history_file(&self) -> PathBuf {
        self.state_dir().join("history.jsonl")
    }

    /// 序列化歷程寫入的檔案鎖。只鎖這個檔，不鎖資料檔。
    pub fn history_lock(&self) -> PathBuf {
        self.state_dir().join("history.lock")
    }

    /// 歷程起點（第一次啟用歷程的時間）。
    pub fn history_start_file(&self) -> PathBuf {
        self.state_dir().join("history-start")
    }

    /// 執行中任務的標記目錄。
    pub fn running_dir(&self) -> PathBuf {
        self.state_dir().join("running")
    }

    /// 建立 job 需要的所有目錄。
    pub fn create_dirs(&self) -> Result<()> {
        for d in [
            self.dir.clone(),
            self.secrets_dir(),
            self.cache_dir(),
            self.logs_dir(),
            self.state_dir(),
        ] {
            std::fs::create_dir_all(&d)
                .with_context(|| format!("建立目錄 {} 失敗", d.display()))?;
        }
        Ok(())
    }
}

/// 把路徑寫進 toml 時一律用正斜線。
///
/// **不得用於 `repository` 欄位**：rustic 解析 repo 字串時取第一個 `:` 之前的當 scheme，
/// `C:/rustic/repo` 會被判成 scheme `C` 而失敗（DESIGN.md §3.5）。
/// repo 字串由 [`crate::profile::check_repository`] 把關。
pub fn toml_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// 寫檔：無 BOM、行尾一律 `\n`（DESIGN.md §13 防護 6）。
pub fn write_text(path: &Path, text: &str) -> Result<()> {
    std::fs::write(path, text.replace("\r\n", "\n"))
        .with_context(|| format!("寫入 {} 失敗", path.display()))
}

/// 以 `text` 取代 `path` 的內容：同目錄暫存檔寫入並 `sync_all` 後再 rename。
/// 讀的一方只會看到完整的舊檔或新檔，斷電也不會留下空檔。行尾規則同 [`write_text`]。
pub fn replace_text(path: &Path, text: &str) -> Result<()> {
    use std::io::Write as _;
    let dir = path
        .parent()
        .ok_or_else(|| anyhow!("{} 沒有上層目錄", path.display()))?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)
        .with_context(|| format!("在 {} 建立暫存檔失敗", dir.display()))?;
    tmp.write_all(text.replace("\r\n", "\n").as_bytes())
        .and_then(|()| tmp.as_file().sync_all())
        .with_context(|| format!("寫入 {} 的暫存檔失敗", path.display()))?;
    tmp.persist(path)
        .map_err(|e| e.error)
        .with_context(|| format!("寫入 {} 失敗", path.display()))?;
    Ok(())
}

/// rclone 設定檔的位置：`RCLONE_CONFIG` 優先，否則依平台套用 rclone 的預設規則。
pub fn rclone_config_path() -> Option<PathBuf> {
    if let Some(v) = std::env::var_os("RCLONE_CONFIG") {
        return Some(PathBuf::from(v));
    }
    default_rclone_config()
}

/// rclone 在 Windows 上讀 `%APPDATA%\rclone\rclone.conf`。
#[cfg(windows)]
fn default_rclone_config() -> Option<PathBuf> {
    let appdata = std::env::var_os("APPDATA")?;
    Some(PathBuf::from(appdata).join("rclone").join("rclone.conf"))
}

#[cfg(unix)]
fn default_rclone_config() -> Option<PathBuf> {
    let xdg = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    Some(unix_rclone_config(&std::env::home_dir()?, xdg.as_deref()))
}

/// 同 rclone `fs/config/config.go` 的 `makeConfigPath`：
/// XDG（未設定則 `~/.config`）下的 `rclone/rclone.conf` 存在就用它；
/// 否則 `~/.rclone.conf` 存在就用它；兩者皆無則取前者作為新檔位置。
#[cfg(unix)]
fn unix_rclone_config(home: &Path, xdg: Option<&Path>) -> PathBuf {
    let config_home = xdg.map_or_else(|| home.join(".config"), Path::to_path_buf);
    let primary = config_home.join("rclone").join("rclone.conf");
    let legacy = home.join(".rclone.conf");
    if !primary.exists() && legacy.exists() {
        legacy
    } else {
        primary
    }
}

/// Windows 上是 `%LOCALAPPDATA%\kurabak\data`。
///
/// 不得改為 `data_dir()`（Roaming）：`cache\` 可達數 GB，漫遊設定檔會在每次登入登出時同步它。
/// 密碼檔的保護也靠這個位置 —— 使用者設定檔目錄預設只有本人、SYSTEM 與 Administrators
/// 讀得到（DESIGN.md §10）。
fn default_root() -> Result<PathBuf> {
    let dirs = directories::ProjectDirs::from("", "", "kurabak")
        .ok_or_else(|| anyhow!("無法決定資料目錄，請設定 {ROOT_ENV}"))?;
    Ok(dirs.data_local_dir().to_path_buf())
}

/// 與 rustic 的第一順位搜尋目錄一致：rustic 呼叫 `ProjectDirs::from("", "", "rustic")`
/// 取 `config_dir()`（DESIGN.md §3.2）。這裡用同一個 crate 的同一組參數，避免兩邊算出不同路徑。
fn default_rustic_config_dir() -> Result<PathBuf> {
    let dirs = directories::ProjectDirs::from("", "", "rustic")
        .ok_or_else(|| anyhow!("無法決定 rustic 設定目錄，請設定 {CONFIG_DIR_ENV}"))?;
    Ok(dirs.config_dir().to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 失敗代表 macOS 上模板寫進 profile 的 RCLONE_CONFIG 不是 rclone 實際讀的檔案。
    #[cfg(unix)]
    #[test]
    fn unix_rclone_config_follows_rclone() {
        let home = tempfile::tempdir().unwrap();
        let h = home.path();
        assert_eq!(
            unix_rclone_config(h, None),
            h.join(".config/rclone/rclone.conf")
        );
        assert_eq!(
            unix_rclone_config(h, Some(Path::new("/x"))),
            Path::new("/x/rclone/rclone.conf")
        );
        std::fs::write(h.join(".rclone.conf"), "").unwrap();
        assert_eq!(unix_rclone_config(h, None), h.join(".rclone.conf"));
        std::fs::create_dir_all(h.join(".config/rclone")).unwrap();
        std::fs::write(h.join(".config/rclone/rclone.conf"), "").unwrap();
        assert_eq!(
            unix_rclone_config(h, None),
            h.join(".config/rclone/rclone.conf")
        );
    }

    /// 失敗代表取代既有檔案後內容不對、行尾沒有轉成 LF，或暫存檔留在目錄裡。
    #[test]
    fn replace_text_overwrites_and_leaves_no_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("status.toml");
        replace_text(&path, "a = 1\r\n").unwrap();
        replace_text(&path, "b = 2\r\n").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "b = 2\n");
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from("status.toml")]);
    }

    /// 若有人把 job 目錄的結構改成別的形狀，這個測試會失敗。
    #[test]
    fn job_paths_are_all_under_the_job_dir() {
        let layout = Layout::new("/root", "/cfg");
        let job = layout.job("d-drive");
        for p in [
            job.helper_file(),
            job.password_file(),
            job.cache_dir(),
            job.logs_dir(),
            job.state_dir(),
        ] {
            assert!(
                p.starts_with("/root/jobs/d-drive"),
                "{} 不在任務目錄下",
                p.display()
            );
        }
    }

    /// toml 裡的路徑用反斜線會被 TOML 的跳脫規則吃掉。
    #[test]
    fn toml_path_uses_forward_slashes() {
        assert_eq!(
            toml_path(Path::new(r"C:\rustic\jobs\d-drive\cache")),
            "C:/rustic/jobs/d-drive/cache"
        );
    }
}
