//! 檔案佈局（DESIGN.md §4）。
//!
//! 每個路徑只有一份來源，其餘模組一律向 [`Layout`] 要，不自行拼字串。

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};

/// 覆寫工作根目錄（預設 `C:\rustic`）。非 Windows 平台開發與測試靠它。
pub const ROOT_ENV: &str = "RUSTIC_HELPER_ROOT";

/// 覆寫 rustic 設定檔目錄（預設與 rustic 自己的第一順位搜尋目錄相同）。
pub const CONFIG_DIR_ENV: &str = "RUSTIC_HELPER_RUSTIC_CONFIG_DIR";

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

    pub fn bin_dir(&self) -> PathBuf {
        self.root.join("bin")
    }

    /// 外部模板目錄。存在同名檔案時覆寫內建模板（DESIGN.md §7）。
    pub fn templates_dir(&self) -> PathBuf {
        self.root.join("templates")
    }

    pub fn external_excludes_dir(&self) -> PathBuf {
        self.templates_dir().join("excludes")
    }

    pub fn jobs_dir(&self) -> PathBuf {
        self.root.join("jobs")
    }

    pub fn job(&self, name: &str) -> JobPaths {
        JobPaths {
            dir: self.jobs_dir().join(name),
        }
    }

    /// rustic 設定檔的落地位置。排程以絕對路徑指向它（DESIGN.md §4）。
    pub fn rustic_profile(&self, name: &str) -> PathBuf {
        self.rustic_config_dir.join(format!("{name}.toml"))
    }

    pub fn rustic_config_dir(&self) -> &Path {
        &self.rustic_config_dir
    }

    /// 列出所有 job 名稱（有 `job.toml` 的目錄才算）。
    pub fn job_names(&self) -> Result<Vec<String>> {
        let dir = self.jobs_dir();
        if !dir.exists() {
            return Ok(Vec::new());
        }
        let mut names = Vec::new();
        for entry in std::fs::read_dir(&dir)
            .with_context(|| format!("讀取 {} 失敗", dir.display()))?
        {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if self.job(&name).descriptor().is_file() {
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

    /// 唯一手寫的檔案。
    pub fn descriptor(&self) -> PathBuf {
        self.dir.join("job.toml")
    }

    pub fn custom_iglobs(&self, filename: &str) -> PathBuf {
        self.dir.join(filename)
    }

    pub fn excludes_dir(&self) -> PathBuf {
        self.dir.join("excludes")
    }

    pub fn merged_iglobs(&self) -> PathBuf {
        self.excludes_dir().join("merged.iglobs")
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

    pub fn log_file(&self) -> PathBuf {
        self.logs_dir().join("rustic.log")
    }

    /// 本工具的執行紀錄（子行程 stderr 原文等，DESIGN.md §13 防護 10）。
    pub fn state_dir(&self) -> PathBuf {
        self.dir.join("state")
    }

    /// 建立 job 需要的所有目錄。
    pub fn create_dirs(&self) -> Result<()> {
        for d in [
            self.dir.clone(),
            self.excludes_dir(),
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
/// repo 字串請走 [`crate::generate::repository_string`]。
pub fn toml_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn default_root() -> Result<PathBuf> {
    if cfg!(windows) {
        Ok(PathBuf::from(r"C:\rustic"))
    } else {
        // 非 Windows 不是交付平台，但開發與測試要跑得起來。
        let dirs = directories::ProjectDirs::from("", "", "rustic-helper")
            .ok_or_else(|| anyhow!("無法決定資料目錄，請設定 {ROOT_ENV}"))?;
        Ok(dirs.data_dir().to_path_buf())
    }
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

    /// 若有人把 job 目錄的結構改成別的形狀，這個測試會失敗。
    #[test]
    fn job_paths_are_all_under_the_job_dir() {
        let layout = Layout::new("/root", "/cfg");
        let job = layout.job("d-drive");
        for p in [
            job.descriptor(),
            job.merged_iglobs(),
            job.password_file(),
            job.cache_dir(),
            job.log_file(),
            job.state_dir(),
        ] {
            assert!(
                p.starts_with("/root/jobs/d-drive"),
                "{} 不在 job 目錄下",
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
