//! `helper.toml`：rustic 不管、但本工具需要的設定 —— 排程時間與 init 參數（DESIGN.md §6）。
//!
//! 其餘設定都在 rustic 自己的 profile 裡，由 [`crate::profile`] 讀取。

use std::fmt;
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;

/// `helper.toml` 的內容。
///
/// `deny_unknown_fields` 讓打錯的 key 直接報錯而非靜默沿用預設值（DESIGN.md 決策 8）。
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Job {
    /// 由 job 目錄名決定，不寫在檔案裡。
    #[serde(skip)]
    pub name: String,

    pub backup_at: String,

    // ⚠ 以下都是 TOML table。新增頂層欄位要加在這一行之上。
    pub maintain_at: MaintainAt,
    #[serde(default)]
    pub init: InitParams,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct MaintainAt {
    pub day: String,
    pub time: String,
}

/// init 時才能決定、之後不可改的參數。省略的項目交給 rustic 用自己的預設。
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct InitParams {
    #[serde(default)]
    pub chunk_size: Option<String>,
    #[serde(default)]
    pub pack_size: Option<String>,
    #[serde(default)]
    pub pack_growfactor: Option<u32>,
    #[serde(default)]
    pub compression: Option<i32>,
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
    /// 讀取並驗證 `helper.toml`。`name` 是 job 目錄名。
    pub fn load(path: &Path, name: &str) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("讀取 {} 失敗", path.display()))?;
        Self::parse(&text, name).with_context(|| format!("{} 有問題", path.display()))
    }

    pub fn parse(text: &str, name: &str) -> Result<Self> {
        validate_name(name)?;
        let mut job: Self = toml::from_str(text).map_err(|e| enrich_toml_error(text, &e))?;
        job.name = name.to_string();
        job.validate()?;
        Ok(job)
    }

    fn validate(&self) -> Result<()> {
        TimeOfDay::parse(&self.backup_at).context("backup-at 不合法")?;
        TimeOfDay::parse(&self.maintain_at.time).context("maintain-at.time 不合法")?;
        parse_weekday(&self.maintain_at.day).context("maintain-at.day 不合法")?;
        if let Some(c) = self.init.compression {
            // rustic 允許 1..=22 與 -1..=-7，0 表示不壓縮。
            if !(-7..=22).contains(&c) {
                bail!("[init].compression = {c} 超出 rustic 允許的範圍（-7..=22）");
            }
        }
        Ok(())
    }

    // ── 識別字推導（DESIGN.md §5）──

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
}

/// job 名稱同時是目錄名、檔名、快照 label 與排程工作名，字元集必須各處都安全。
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
/// 手改時把新的頂層 key 加在 `[maintain-at]` 之後，該 key 會被解成 `maintain-at` 的欄位。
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
backup-at = "02:00"

[maintain-at]
day = "Sunday"
time = "04:00"

[init]
chunk-size = "2MiB"
"#;

    #[test]
    fn parses_a_minimal_helper_file() {
        let job = Job::parse(MINIMAL, "d-drive").unwrap();
        assert_eq!(job.name, "d-drive");
        assert_eq!(job.init.chunk_size.as_deref(), Some("2MiB"));
    }

    /// 少了這道檢查，打錯的 key 會被靜默忽略，該設定沿用預設值而沒有任何提示。
    #[test]
    fn rejects_unknown_field() {
        let text = MINIMAL.replace("chunk-size", "chunck-size");
        let err = Job::parse(&text, "d-drive").unwrap_err().to_string();
        assert!(err.contains("chunck-size"), "錯誤訊息沒指出打錯的 key：{err}");
    }

    /// 手改時最容易犯的錯：新的頂層 key 加在 table 標頭之後。
    #[test]
    fn unknown_field_after_a_table_header_says_which_table() {
        let text = MINIMAL.replace("[init]\n", "[init]\nbackup-at = \"03:00\"\n");
        let err = Job::parse(&text, "d-drive").unwrap_err().to_string();
        assert!(err.contains("[init]"), "錯誤訊息沒指出這個 key 落在哪個 table：{err}");
    }

    #[test]
    fn rejects_name_that_would_escape_the_jobs_dir() {
        for bad in ["../evil", "d/drive", "", ".hidden"] {
            assert!(Job::parse(MINIMAL, bad).is_err(), "名稱 {bad:?} 應該被拒絕");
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
    fn derives_task_names_from_name() {
        let job = Job::parse(MINIMAL, "d-drive").unwrap();
        assert_eq!(job.backup_task_name(), "rustic-d-drive-backup");
        assert_eq!(job.maintain_task_name(), "rustic-d-drive-maintain");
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
