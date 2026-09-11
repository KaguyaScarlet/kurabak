//! 描述檔 `job.toml`：schema、驗證、識別字推導（DESIGN.md §5、§6）。
//!
//! 這個檔案是整個工具的單一真實來源。rustic 的設定檔由它產生，不反向讀取。

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};

/// `job.toml` 的內容。
///
/// `deny_unknown_fields` 讓打錯的 key 直接報錯而非靜默沿用預設值 —— 這是選 TOML
/// 而非 `.psd1` / `.json` 的實質收益（DESIGN.md 決策 8）。
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Job {
    // ── 身分 ──
    pub name: String,
    #[serde(default)]
    pub description: String,

    // ── 來源 ──
    pub sources: Vec<String>,

    // ── 目的地 ──
    /// 模板名稱，決定後端種類、後端專屬環境變數、init 參數與預設排除清單（DESIGN.md §7）。
    pub backend: String,
    /// rclone remote 名稱。`rclone` 種類的模板必填，其餘模板不得填。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
    /// repo 路徑尾段，省略時由 `name` 推導。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_path: Option<String>,

    // ── 排除（順序即優先序）──
    /// 省略時沿用模板的預設清單；寫成 `excludes = []` 表示一份都不繼承。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub excludes: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_iglobs: Option<String>,

    // ── init 參數（init 後不可改）──
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_size: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chunk_size: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compression: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_size: Option<String>,

    // ── 排程 ──
    pub backup_at: String,

    // ── 頻寬 ──
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bw_limit: Option<String>,

    // ── 保留策略 ──
    /// 帶這些 tag 的快照永久保留。預設不設快照 tags（DESIGN.md §5）。
    #[serde(default)]
    pub keep_tags: Vec<String>,

    // ⚠ 以下都是 TOML table。新增頂層欄位要加在這一行之上。
    pub keep: Keep,
    pub maintain_at: MaintainAt,
    /// 寫進 rustic 的 `[repository.options]`。opendal 後端的服務參數（bucket、
    /// endpoint、憑證來源…）都走這裡（DESIGN.md §3.5）。
    #[serde(default)]
    pub repo_options: BTreeMap<String, String>,
    /// 逃生口：任意環境變數覆寫，會蓋掉模板的同名值。
    #[serde(default)]
    pub extra_env: BTreeMap<String, String>,
}

/// 保留策略。值 `-1` 表示不限數量（沿用 rustic 的語意）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, Default)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Keep {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weekly: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monthly: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub yearly: Option<i32>,
}

impl Keep {
    fn entries(&self) -> [(&'static str, Option<i32>); 5] {
        [
            ("last", self.last),
            ("daily", self.daily),
            ("weekly", self.weekly),
            ("monthly", self.monthly),
            ("yearly", self.yearly),
        ]
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct MaintainAt {
    pub day: String,
    pub time: String,
}

/// 一天之中的時刻，已驗證過。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct TimeOfDay {
    pub hour: u8,
    pub minute: u8,
}

impl TimeOfDay {
    pub fn parse(s: &str) -> Result<Self> {
        let (h, m) = s
            .split_once(':')
            .ok_or_else(|| anyhow!("時刻必須是 HH:MM 格式，收到 {s:?}"))?;
        if h.len() != 2 || m.len() != 2 {
            bail!("時刻必須是 HH:MM 格式（兩位數時與分），收到 {s:?}");
        }
        let hour: u8 = h
            .parse()
            .with_context(|| format!("時刻 {s:?} 的小時不是數字"))?;
        let minute: u8 = m
            .parse()
            .with_context(|| format!("時刻 {s:?} 的分鐘不是數字"))?;
        if hour > 23 || minute > 59 {
            bail!("時刻 {s:?} 超出範圍");
        }
        Ok(Self { hour, minute })
    }

    /// 往後推 `hours` 小時，跨日則回捲。用於排程自動錯開（DESIGN.md §12）。
    pub fn plus_hours(self, hours: u8) -> Self {
        Self {
            hour: (self.hour + hours) % 24,
            minute: self.minute,
        }
    }
}

impl fmt::Display for TimeOfDay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02}:{:02}", self.hour, self.minute)
    }
}

pub const WEEKDAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

/// 回傳 0 = Sunday .. 6 = Saturday。
pub fn parse_weekday(s: &str) -> Result<u8> {
    WEEKDAYS
        .iter()
        .position(|d| d.eq_ignore_ascii_case(s))
        .map(|i| i as u8)
        .ok_or_else(|| anyhow!("{s:?} 不是星期名稱，可用：{}", WEEKDAYS.join("、")))
}

impl Job {
    /// 讀取並驗證描述檔。
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("讀取描述檔 {} 失敗", path.display()))?;
        let job = Self::parse(&text)
            .with_context(|| format!("描述檔 {} 有問題", path.display()))?;
        Ok(job)
    }

    pub fn parse(text: &str) -> Result<Self> {
        let job: Self = toml::from_str(text).map_err(|e| enrich_toml_error(text, &e))?;
        job.validate()?;
        Ok(job)
    }

    /// 語法與一致性驗證。不碰檔案系統 —— 來源路徑是否存在由
    /// [`Job::validate_sources_exist`] 在真的要備份時才檢查。
    pub fn validate(&self) -> Result<()> {
        validate_name(&self.name)?;

        if self.sources.is_empty() {
            bail!("sources 不可為空");
        }
        for s in &self.sources {
            if s.trim().is_empty() {
                bail!("sources 含空字串");
            }
        }

        if self.backend.trim().is_empty() {
            bail!("backend 不可為空");
        }

        for name in self.excludes.iter().flatten() {
            validate_name(name).with_context(|| format!("excludes 項目 {name:?} 不合法"))?;
        }
        if let Some(custom) = &self.custom_iglobs {
            if Path::new(custom).is_absolute() || custom.contains("..") {
                bail!("custom-iglobs 必須是 job 目錄下的相對檔名，收到 {custom:?}");
            }
        }

        TimeOfDay::parse(&self.backup_at).context("backup-at 不合法")?;
        TimeOfDay::parse(&self.maintain_at.time).context("maintain-at.time 不合法")?;
        parse_weekday(&self.maintain_at.day).context("maintain-at.day 不合法")?;

        if self.keep.entries().iter().all(|(_, v)| v.is_none()) {
            bail!("[keep] 至少要有一項，否則 forget 會刪掉所有快照");
        }
        for (field, value) in self.keep.entries() {
            if let Some(v) = value {
                if v < -1 {
                    bail!("[keep].{field} = {v} 不合法（-1 表示不限，其餘須 >= 0）");
                }
            }
        }

        if let Some(c) = self.compression {
            // rustic 允許 1..=22 與 -1..=-7，0 表示不壓縮。
            if !(-7..=22).contains(&c) {
                bail!("compression = {c} 超出 rustic 允許的範圍（-7..=22）");
            }
        }

        Ok(())
    }

    /// 備份前檢查來源路徑真的存在（DESIGN.md §13 防護 8）。
    ///
    /// 打錯一個字母的來源路徑在 rustic 那邊只是一則 warning，快照照樣建立但少了整顆碟。
    pub fn validate_sources_exist(&self) -> Result<()> {
        let missing: Vec<&String> = self
            .sources
            .iter()
            .filter(|s| !Path::new(s).exists())
            .collect();
        if !missing.is_empty() {
            bail!(
                "以下來源路徑不存在：{}",
                missing
                    .iter()
                    .map(|s| format!("{s:?}"))
                    .collect::<Vec<_>>()
                    .join("、")
            );
        }
        Ok(())
    }

    // ── 識別字推導（DESIGN.md §5）──

    /// rustic profile 名，也是設定檔名。不可覆寫。
    pub fn profile(&self) -> &str {
        &self.name
    }

    /// 快照 label。不可覆寫 —— `[forget].filter-labels` 靠它認出自己的快照。
    pub fn label(&self) -> &str {
        &self.name
    }

    /// repo 路徑尾段。
    pub fn repo_path(&self) -> String {
        self.repo_path
            .clone()
            .unwrap_or_else(|| derived_repo_path(&self.name))
    }

    pub fn backup_task_name(&self) -> String {
        format!("rustic-{}-backup", self.name)
    }

    pub fn maintain_task_name(&self) -> String {
        format!("rustic-{}-maintain", self.name)
    }

    pub fn backup_time(&self) -> TimeOfDay {
        TimeOfDay::parse(&self.backup_at).expect("validate 已檢查過")
    }

    pub fn maintain_time(&self) -> TimeOfDay {
        TimeOfDay::parse(&self.maintain_at.time).expect("validate 已檢查過")
    }

    /// 保留策略轉成 rustic `[forget]` 的欄位名與值。
    pub fn keep_fields(&self) -> Vec<(String, i32)> {
        self.keep
            .entries()
            .into_iter()
            .filter_map(|(k, v)| v.map(|v| (format!("keep-{k}"), v)))
            .collect()
    }
}

/// 省略 `repo-path` 時的推導結果。
///
/// wizard 與產生器都要用同一份推導，否則「使用者輸入的值剛好等於推導值」這個判斷
/// 會在推導規則改動後靜默失效。
pub fn derived_repo_path(name: &str) -> String {
    format!("rustic/{name}")
}

/// job 名稱同時是目錄名、檔名與排程工作名，字元集必須三邊都安全。
pub fn validate_name(name: &str) -> Result<()> {
    if name.is_empty() {
        bail!("名稱不可為空");
    }
    if name.len() > 64 {
        bail!("名稱過長（上限 64 字元）");
    }
    if name.starts_with('.') || name.starts_with('-') {
        bail!("名稱 {name:?} 不可以 '.' 或 '-' 開頭");
    }
    if let Some(bad) = name
        .chars()
        .find(|c| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')))
    {
        bail!("名稱 {name:?} 含不合法字元 {bad:?}，只接受 ASCII 英數與 - _ .");
    }
    Ok(())
}

/// 把 serde 的 unknown field 錯誤補上「它目前屬於哪個 table」（DESIGN.md §13 防護 9）。
///
/// 手改 `job.toml` 時把新的頂層 key 加在 `[keep]` 之後，該 key 會被解成 `keep` 的欄位。
/// serde 只會說 unknown field，看不出是位置問題。
fn enrich_toml_error(src: &str, err: &toml::de::Error) -> anyhow::Error {
    let Some(span) = err.span() else {
        return anyhow!("{err}");
    };
    let Some(table) = enclosing_table(src, span.start) else {
        return anyhow!("{err}");
    };
    anyhow!(
        "{err}\n\
         提示：這一行位於 [{table}] 之後，因此它被當成 [{table}] 的欄位。\
         若它應該是頂層設定，請把它移到第一個 table 標頭之前。"
    )
}

/// 找出位元組位置 `offset` 之前最後一個 table 標頭的名稱。
fn enclosing_table(src: &str, offset: usize) -> Option<String> {
    let head = src.get(..offset.min(src.len()))?;
    head.lines().rev().find_map(|line| {
        let line = line.trim();
        let inner = line.strip_prefix('[')?.strip_suffix(']')?;
        let inner = inner.trim_start_matches('[').trim_end_matches(']');
        (!inner.is_empty()).then(|| inner.to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINIMAL: &str = r#"
name = "d-drive"
sources = ['D:\']
backend = "gdrive-media"
remote = "gdrive"
backup-at = "02:00"

[keep]
last = 3
daily = 14

[maintain-at]
day = "Sunday"
time = "04:00"
"#;

    #[test]
    fn parses_a_minimal_descriptor() {
        let job = Job::parse(MINIMAL).unwrap();
        assert_eq!(job.name, "d-drive");
        assert_eq!(job.sources, vec![r"D:\"]);
        assert_eq!(job.keep.last, Some(3));
    }

    /// 少了這道檢查，打錯的 key 會被靜默忽略，該設定沿用預設值而沒有任何提示。
    #[test]
    fn rejects_unknown_field() {
        let text = MINIMAL.replace("backup-at", "backup-att");
        let err = Job::parse(&text).unwrap_err().to_string();
        assert!(err.contains("backup-att"), "錯誤訊息沒指出打錯的 key：{err}");
    }

    /// 手改時最容易犯的錯：新的頂層 key 加在 table 標頭之後。
    #[test]
    fn unknown_field_after_a_table_header_says_which_table() {
        let text = format!("{MINIMAL}\nbw-limit = \"8M\"\n");
        let err = Job::parse(&text).unwrap_err().to_string();
        assert!(
            err.contains("maintain-at"),
            "錯誤訊息沒指出這個 key 落在哪個 table：{err}"
        );
    }

    #[test]
    fn rejects_empty_keep() {
        let text = MINIMAL.replace("last = 3\ndaily = 14", "");
        let err = Job::parse(&text).unwrap_err().to_string();
        assert!(err.contains("[keep]"), "{err}");
    }

    #[test]
    fn rejects_name_that_would_escape_the_jobs_dir() {
        for bad in ["../evil", "d/drive", "", ".hidden"] {
            let text = MINIMAL.replace(r#"name = "d-drive""#, &format!("name = {bad:?}"));
            assert!(Job::parse(&text).is_err(), "名稱 {bad:?} 應該被拒絕");
        }
    }

    #[test]
    fn rejects_bad_times() {
        for bad in ["2:00", "24:00", "02:60", "0200", "02:0a"] {
            assert!(TimeOfDay::parse(bad).is_err(), "{bad:?} 應該被拒絕");
        }
        assert_eq!(
            TimeOfDay::parse("02:00").unwrap(),
            TimeOfDay {
                hour: 2,
                minute: 0
            }
        );
    }

    #[test]
    fn derives_identifiers_from_name() {
        let job = Job::parse(MINIMAL).unwrap();
        assert_eq!(job.profile(), "d-drive");
        assert_eq!(job.label(), "d-drive");
        assert_eq!(job.repo_path(), "rustic/d-drive");
        assert_eq!(job.backup_task_name(), "rustic-d-drive-backup");
        assert_eq!(job.maintain_task_name(), "rustic-d-drive-maintain");
    }

    #[test]
    fn repo_path_can_be_overridden() {
        let text = format!("{MINIMAL}\n");
        let text = text.replace(
            r#"backend = "gdrive-media""#,
            "backend = \"gdrive-media\"\nrepo-path = \"backups/legacy\"",
        );
        assert_eq!(Job::parse(&text).unwrap().repo_path(), "backups/legacy");
    }

    #[test]
    fn keep_fields_use_rustic_field_names() {
        let job = Job::parse(MINIMAL).unwrap();
        assert_eq!(
            job.keep_fields(),
            vec![("keep-last".to_string(), 3), ("keep-daily".to_string(), 14)]
        );
    }

    #[test]
    fn time_wraps_around_midnight() {
        assert_eq!(
            TimeOfDay::parse("23:30").unwrap().plus_hours(2).to_string(),
            "01:30"
        );
    }

    #[test]
    fn weekday_parsing_is_case_insensitive() {
        assert_eq!(parse_weekday("sunday").unwrap(), 0);
        assert_eq!(parse_weekday("Saturday").unwrap(), 6);
        assert!(parse_weekday("週日").is_err());
    }
}
