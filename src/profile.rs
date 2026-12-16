//! 讀取 rustic 自己的 profile，以及對它的檢查（DESIGN.md §9）。
//!
//! profile 是使用者直接編輯的檔案，本工具只讀不寫（`new` 建立第一份除外）。
//! 這裡的每一項檢查都對應一種「rustic 不會報錯、但備份悄悄失效」的手改錯誤。

use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};

use crate::os::Os;

pub struct Profile {
    pub path: PathBuf,
    value: toml::Table,
}

impl Profile {
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("讀取 rustic profile {} 失敗", path.display()))?;
        Self::parse(path, &text)
    }

    pub fn parse(path: &Path, text: &str) -> Result<Self> {
        let value = toml::from_str(text)
            .with_context(|| format!("rustic profile {} 不是合法的 TOML", path.display()))?;
        Ok(Self {
            path: path.to_path_buf(),
            value,
        })
    }

    fn str_at(&self, table: &str, key: &str) -> Option<&str> {
        self.value.get(table)?.get(key)?.as_str()
    }

    fn strings_at(v: Option<&toml::Value>) -> Vec<&str> {
        v.and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str()).collect())
            .unwrap_or_default()
    }

    pub fn repository(&self) -> Option<&str> {
        self.str_at("repository", "repository")
    }

    pub fn password_file(&self) -> Option<&str> {
        self.str_at("repository", "password-file")
    }

    /// `rclone:<remote>:<path>` 的 remote 部分。
    pub fn remote(&self) -> Option<&str> {
        let rest = self.repository()?.strip_prefix("rclone:")?;
        rest.split_once(':').map(|(r, _)| r)
    }

    /// `[global] log-file`。
    pub fn log_file(&self) -> Option<&str> {
        self.str_at("global", "log-file")
    }

    /// `[global.env]` 裡的值。
    pub fn env(&self, name: &str) -> Option<&str> {
        self.value.get("global")?.get("env")?.get(name)?.as_str()
    }

    fn snapshots(&self) -> Vec<&toml::Value> {
        self.value
            .get("backup")
            .and_then(|b| b.get("snapshots"))
            .and_then(|s| s.as_array())
            .map(|a| a.iter().collect())
            .unwrap_or_default()
    }

    /// 所有 `[[backup.snapshots]]` 的來源路徑。
    pub fn sources(&self) -> Vec<String> {
        self.snapshots()
            .into_iter()
            .flat_map(|s| Self::strings_at(s.get("sources")))
            .map(str::to_string)
            .collect()
    }

    /// `[forget]` 有設定的 `keep-*` 整數值，依 last、hourly、daily、weekly、monthly、yearly 排列。
    pub fn keep_rules(&self) -> Vec<(String, i64)> {
        const KEYS: [&str; 6] = [
            "keep-last",
            "keep-hourly",
            "keep-daily",
            "keep-weekly",
            "keep-monthly",
            "keep-yearly",
        ];
        let Some(forget) = self.value.get("forget") else {
            return Vec::new();
        };
        KEYS.iter()
            .filter_map(|k| Some((k.to_string(), forget.get(*k)?.as_integer()?)))
            .collect()
    }

    /// `[backup]` 與每個 `[[backup.snapshots]]` 引用的排除清單。
    pub fn iglob_files(&self) -> Vec<String> {
        let mut out: Vec<String> =
            Self::strings_at(self.value.get("backup").and_then(|b| b.get("iglob-files")))
                .into_iter()
                .map(str::to_string)
                .collect();
        for s in self.snapshots() {
            out.extend(
                Self::strings_at(s.get("iglob-files"))
                    .into_iter()
                    .map(str::to_string),
            );
        }
        out
    }

    /// forget 只能動這個 job 自己的快照（DESIGN.md §5）。
    ///
    /// `[backup].label` 與 `[forget].filter-labels` 對不上時，rustic 不會報錯：
    /// filter-labels 漏寫會讓這份保留策略套到同一個 repo 裡別人的快照上；label 改了
    /// 則 forget 永遠找不到任何快照，repo 只增不減。`maintain` 在呼叫 forget 前必須
    /// 先過這一關。
    pub fn check_labels(&self, name: &str) -> Result<()> {
        let label = self.str_at("backup", "label");
        if label != Some(name) {
            bail!(
                "{} 的 [backup].label 是 {label:?}，必須是任務名稱 {name:?}。\n\
                 forget 靠 label 認出此任務的快照。",
                self.path.display()
            );
        }
        let filter = Self::strings_at(
            self.value
                .get("forget")
                .and_then(|f| f.get("filter-labels")),
        );
        if filter != [name] {
            bail!(
                "{} 的 [forget].filter-labels 是 {filter:?}，必須是 [{name:?}]。\n\
                 少了它，forget 會把保留策略套到不屬於此任務的快照上。",
                self.path.display()
            );
        }
        Ok(())
    }

    /// `password-file` 必須指向 job 目錄裡的那一份：`init` 在那裡產生密碼、`export`
    /// 打包那一份。指到別處時兩者都會對錯的檔案動作。
    pub fn check_password_file(&self, expected: &Path) -> Result<()> {
        let found = self
            .password_file()
            .ok_or_else(|| anyhow!("{} 沒有 [repository].password-file", self.path.display()))?;
        if !same_path(found, expected) {
            bail!(
                "{} 的 password-file 是 {found:?}，必須是 {}。\n\
                 init 在那裡產生密碼、export 打包那一份。",
                self.path.display(),
                expected.display()
            );
        }
        Ok(())
    }

    /// `[global.env]` 不得設 `RCLONE_LOG_FILE`。
    ///
    /// rustic 啟動 rclone 後在 stderr 上等 `Serving restic REST API on` 那一行才繼續
    /// （rustic_backend 0.7.0 rclone.rs 的 rest_url 迴圈）。設了 log 檔，rclone 把這行
    /// 也寫進檔案，rustic 就永遠等下去，不報錯也不結束。
    pub fn check_rclone_log_file(&self) -> Result<()> {
        if let Some(f) = self.env("RCLONE_LOG_FILE") {
            bail!(
                "{} 的 [global.env] 設了 RCLONE_LOG_FILE = {f:?}，rustic 會卡住。\n\
                 rustic 靠 rclone 的 stderr 取得 REST 網址；拿掉它，rclone 的輸出\n\
                 會以 `rclone output:` 開頭出現在 rustic 的 log 裡。",
                self.path.display()
            );
        }
        Ok(())
    }

    /// 每份排除清單都存在，且每一行都以 `!` 開頭。
    pub fn check_iglobs(&self) -> Result<()> {
        for f in self.iglob_files() {
            let text = std::fs::read_to_string(&f).with_context(|| {
                format!("讀取排除清單 {f} 失敗（profile 的 iglob-files 引用了它）")
            })?;
            validate_iglobs(&text, &f)?;
        }
        Ok(())
    }

    /// 備份前檢查來源路徑真的存在（DESIGN.md §13 防護 8）。
    ///
    /// 打錯一個字母的來源路徑在 rustic 那邊只是一則 warning，快照照樣建立但少了整顆碟。
    pub fn check_sources_exist(&self) -> Result<()> {
        let sources = self.sources();
        if sources.is_empty() {
            bail!("{} 沒有任何 [[backup.snapshots]] 來源", self.path.display());
        }
        let missing: Vec<String> = sources
            .into_iter()
            .filter(|s| !Path::new(s).exists())
            .collect();
        if !missing.is_empty() {
            return Err(SourcesMissing(missing).into());
        }
        Ok(())
    }
}

/// [`Profile::check_sources_exist`] 找到不存在的來源路徑。
#[derive(Debug)]
pub struct SourcesMissing(pub Vec<String>);

impl std::fmt::Display for SourcesMissing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let quoted: Vec<String> = self.0.iter().map(|s| format!("{s:?}")).collect();
        write!(f, "以下來源路徑不存在：{}", quoted.join("、"))
    }
}

impl std::error::Error for SourcesMissing {}

/// 兩個路徑字串是否指向同一處。只正規化分隔字元與大小寫（Windows 路徑不分大小寫）。
fn same_path(a: &str, b: &Path) -> bool {
    let norm = |s: &str| s.replace('\\', "/").to_lowercase();
    norm(a) == norm(&b.to_string_lossy())
}

/// repository 字串不可掉進 rustic 判定本機路徑的陷阱（DESIGN.md §3.5、§13 防護 2），以執行平台的規則檢查。
pub fn check_repository(repo: &str) -> Result<()> {
    check_repository_for(repo, Os::HOST)
}

/// 依 `os` 檢查 repository 字串。
///
/// rustic_backend 0.7.0 util.rs 的 location_to_type_and_path：
/// - Windows：判定本機路徑的條件是「冒號前只有一個字元，且整個字串不含正斜線」，
///   否則就把冒號前的部分當 scheme。`C:/rustic/repo` 因此會被判成 scheme "C" 而失敗
///   （該 case 在它的測試裡標了 #[should_panic]）。
/// - 非 Windows：以 `/` 開頭者為本機路徑，其餘含 `:` 者把冒號前當 scheme；
///   不含 `:` 的相對路徑與 `~` 開頭的路徑都當成本機路徑，`~` 不會展開。
///
/// 沒有絕對路徑的相對 repo 會建在排程行程的當前目錄下。
pub fn check_repository_for(repo: &str, os: Os) -> Result<()> {
    if os == Os::Macos && repo.starts_with('/') {
        if repo.contains(':') {
            bail!("本機 repo 路徑 {repo:?} 含冒號，rustic 會把冒號前的部分當成 scheme。");
        }
        return Ok(());
    }
    if let Some((scheme, _)) = repo.split_once(':') {
        if scheme.len() > 1 {
            return Ok(());
        }
    }
    if os == Os::Windows {
        if repo.contains('/') {
            bail!("本機 repo 路徑 {repo:?} 含正斜線，rustic 會把碟符當成 scheme。請改用反斜線。");
        }
        if is_absolute_windows_path(repo) {
            return Ok(());
        }
    }
    bail!(
        "本機 repo 路徑 {repo:?} 不是絕對路徑，repo 會建在啟動行程的當前目錄下。\n\
         請寫成 '{}' 這種形式。",
        example_local_repo(os, "<name>")
    );
}

/// 本機 repo 路徑的範例。
pub fn example_local_repo(os: Os, name: &str) -> String {
    match os {
        Os::Windows => format!(r"E:\rustic\{name}"),
        Os::Macos => format!("/Volumes/Backup/rustic/{name}"),
    }
}

/// 碟符開頭（`C:\…`）或 UNC（`\\server\share`）。
///
/// 在非 Windows 主機上檢查給 Windows 用的設定是常態（測試、跨平台開發），所以不能
/// 用 `Path::is_absolute` —— 它在 macOS 上會說 `C:\rustic` 不是絕對路徑。
fn is_absolute_windows_path(path: &str) -> bool {
    if path.starts_with("\\\\") {
        return true;
    }
    let mut chars = path.chars();
    matches!(
        (chars.next(), chars.next(), chars.next()),
        (Some(c), Some(':'), Some('\\')) if c.is_ascii_alphabetic()
    )
}

/// 每一行都必須以 `!` 開頭（DESIGN.md §13 防護 7）。
///
/// rustic 把清單的每一行原封不動送進 `ignore` crate 的 `OverrideBuilder::add()`。
/// 在 override 的語意裡 `!` 開頭是排除，不帶 `!` 的是「只包含這些」；而
/// `Override::matched()` 在「存在任何不帶 `!` 的 glob」時，會把未匹配的檔案一律
/// 判定為 ignore（ignore 0.4.33 overrides.rs：`num_whitelists()` 回傳的其實是
/// `self.0.num_ignores()`，也就是不帶 `!` 的數量）。
///
/// 也就是說，清單裡混進**一行**不帶 `!` 的 pattern，整顆碟就只剩那一行匹配到的檔案
/// 會被備份。這個錯誤不會有任何報錯，只會讓快照突然變小。
///
/// 空行與**頂格**的 `#` 開頭會被 `GitignoreBuilder::add_line()` 跳過，是安全的；
/// 縮排過的 `#` 不會被跳過，所以註解必須頂格。
pub fn validate_iglobs(text: &str, source: &str) -> Result<()> {
    for (i, line) in text.lines().enumerate() {
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        if !line.starts_with('!') {
            bail!(
                "{source} 第 {} 行沒有以 '!' 開頭：{line:?}\n\
                 這一行會讓整份清單翻轉成白名單，其餘檔案全部不會進快照。\n\
                 （註解必須頂格寫 '#'，縮排過的 '#' 會被當成 pattern。）",
                i + 1
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROFILE: &str = r#"
[global.env]
RCLONE_CONFIG = 'C:/Users/u/AppData/Roaming/rclone/rclone.conf'

[repository]
repository = 'rclone:gdrive:rustic/d-drive'
password-file = 'C:/rustic/jobs/d-drive/secrets/repo-password.txt'

[backup]
label = 'd-drive'
iglob-files = ['C:/rustic/excludes/common.iglobs']

[[backup.snapshots]]
sources = ['D:\', 'E:\shared']

[[backup.snapshots]]
sources = ['F:\']
iglob-files = ['C:/rustic/excludes/games.iglobs']

[forget]
filter-labels = ['d-drive']
keep-last = 3
"#;

    fn profile(text: &str) -> Profile {
        Profile::parse(Path::new("d-drive.toml"), text).unwrap()
    }

    #[test]
    fn reads_what_the_tool_needs() {
        let p = profile(PROFILE);
        assert_eq!(p.remote(), Some("gdrive"));
        assert_eq!(p.sources(), vec![r"D:\", r"E:\shared", r"F:\"]);
        assert_eq!(p.iglob_files().len(), 2);
        assert!(p.env("RCLONE_CONFIG").is_some());
    }

    /// 失敗代表 doctor 不會提醒既有 job 的 rustic.log 已經多餘。
    #[test]
    fn profile_reads_log_file() {
        assert_eq!(profile(PROFILE).log_file(), None);
        let p = profile("[global]\nlog-file = 'x'\n");
        assert_eq!(p.log_file(), Some("x"));
    }

    /// 失敗代表 job 頁的保留策略順序與 profile 的書寫順序有關、漏列某個 keep-*，
    /// 或把沒設定的、非 keep-* 的鍵列出來。
    #[test]
    fn keep_rules_in_fixed_order() {
        let p = profile(
            "[forget]\nfilter-labels = ['x']\nkeep-yearly = 5\nkeep-monthly = 12\n\
             keep-daily = 14\nkeep-weekly = 8\nkeep-last = 3\nkeep-hourly = 24\n",
        );
        let rules: Vec<(String, i64)> = [
            ("keep-last", 3),
            ("keep-hourly", 24),
            ("keep-daily", 14),
            ("keep-weekly", 8),
            ("keep-monthly", 12),
            ("keep-yearly", 5),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        assert_eq!(p.keep_rules(), rules);
        assert_eq!(
            profile(PROFILE).keep_rules(),
            vec![("keep-last".to_string(), 3)]
        );
        assert!(profile("[backup]\nlabel = 'x'\n").keep_rules().is_empty());
    }

    /// 手改 profile 時最危險的錯：forget 不再只動自己的快照。
    #[test]
    fn label_checks_catch_a_mismatch() {
        profile(PROFILE).check_labels("d-drive").unwrap();
        assert!(profile(PROFILE).check_labels("e-drive").is_err());

        let no_filter = PROFILE.replace("filter-labels = ['d-drive']", "");
        assert!(profile(&no_filter).check_labels("d-drive").is_err());

        let renamed = PROFILE.replace("label = 'd-drive'", "label = 'old'");
        assert!(profile(&renamed).check_labels("d-drive").is_err());

        let extra = PROFILE.replace("['d-drive']\nkeep", "['d-drive', 'e-drive']\nkeep");
        assert!(profile(&extra).check_labels("d-drive").is_err());
    }

    /// 漏抓時，設了 RCLONE_LOG_FILE 的 job 在排程裡會無限期卡住。
    #[test]
    fn rclone_log_file_is_rejected() {
        profile(PROFILE).check_rclone_log_file().unwrap();
        let with_log = PROFILE.replace(
            "[global.env]\n",
            "[global.env]\nRCLONE_LOG_FILE = 'C:/logs/rclone.log'\n",
        );
        assert!(profile(&with_log).check_rclone_log_file().is_err());
    }

    #[test]
    fn password_file_comparison_ignores_separator_and_case() {
        let p = profile(PROFILE);
        p.check_password_file(Path::new(
            r"C:\rustic\jobs\d-drive\secrets\repo-password.txt",
        ))
        .unwrap();
        p.check_password_file(Path::new(
            r"c:\RUSTIC\jobs\d-drive\secrets\repo-password.txt",
        ))
        .unwrap();
        assert!(p
            .check_password_file(Path::new(r"D:\elsewhere.txt"))
            .is_err());
    }

    /// `C:/rustic/repo` 會被 rustic 判成 scheme "C"。
    #[test]
    fn local_repository_with_forward_slashes_is_rejected() {
        assert!(check_repository_for("E:/backups/usb", Os::Windows).is_err());
        check_repository_for(r"E:\backups\usb", Os::Windows).unwrap();
        check_repository_for(r"\\nas\backup\usb", Os::Windows).unwrap();
    }

    /// 相對路徑的 repo 會建在啟動行程的當前目錄下 —— 位置由「誰啟動它」決定。
    #[test]
    fn local_repository_must_be_absolute() {
        let err = check_repository_for(r"rustic\usb", Os::Windows)
            .unwrap_err()
            .to_string();
        assert!(err.contains("絕對路徑"), "{err}");
    }

    #[test]
    fn remote_repositories_pass() {
        for r in [
            "rclone:gdrive:rustic/x",
            "rest:http://h:8000/",
            "opendal:s3",
            r"local:E:\x",
        ] {
            check_repository_for(r, Os::Windows).unwrap_or_else(|e| panic!("{r}: {e:#}"));
        }
    }

    /// 失敗代表 macOS 上合法的本機 repo 被擋下，或含 `:`、相對路徑、`~` 開頭的被放行
    /// （rustic 會把冒號前當 scheme，`~` 不會展開）。
    #[test]
    fn macos_local_repository_rules() {
        check_repository_for("/Volumes/Backup/rustic/x", Os::Macos).unwrap();
        for bad in ["/Volumes/a:b", "rustic/x", "~/rustic/x", r"E:\rustic\x"] {
            assert!(check_repository_for(bad, Os::Macos).is_err(), "{bad}");
        }
        check_repository_for("rclone:gdrive:rustic/x", Os::Macos).unwrap();
        let err = check_repository_for("rustic/x", Os::Macos)
            .unwrap_err()
            .to_string();
        assert!(err.contains("/Volumes/Backup/rustic/"), "{err}");
    }

    #[test]
    fn absolute_windows_paths_are_recognised_on_any_host() {
        assert!(is_absolute_windows_path(r"C:\rustic\repo"));
        assert!(is_absolute_windows_path(r"\\nas\backup\repo"));
        assert!(!is_absolute_windows_path(r"rustic\usb"));
        assert!(!is_absolute_windows_path("C:"));
        assert!(!is_absolute_windows_path(""));
    }

    /// 一行不帶 '!' 就會讓整份清單翻轉成白名單。
    #[test]
    fn iglobs_validation_rejects_a_line_without_bang() {
        let err = validate_iglobs("!**/node_modules\n**/target\n", "測試").unwrap_err();
        assert!(err.to_string().contains("第 2 行"), "{err}");
    }

    #[test]
    fn iglobs_validation_accepts_comments_and_blank_lines() {
        validate_iglobs("# 註解\n\n!**/node_modules\n", "測試").unwrap();
    }

    /// 縮排的 '#' 不會被 ignore crate 當成註解，會變成一個 pattern。
    #[test]
    fn iglobs_validation_rejects_indented_comments() {
        assert!(validate_iglobs("  # 縮排註解\n!**/x\n", "測試").is_err());
    }

    /// `\!` 會被解成字面的 '!' 開頭，且不是 whitelist —— 一樣會翻轉整份清單。
    #[test]
    fn iglobs_validation_rejects_escaped_bang() {
        assert!(validate_iglobs(r"\!literal-bang", "測試").is_err());
    }
}
