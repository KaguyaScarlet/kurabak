//! `helper.toml`：rustic 不管、但本工具需要的設定 —— 排程時間、init 與 prune 參數（DESIGN.md §6）。
//!
//! 其餘設定都在 rustic 自己的 profile 裡，由 [`crate::profile`] 讀取。

use std::fmt;
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use jiff::Span;
use jiff::civil::{Date, DateTime};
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

    pub backup: Schedule,
    pub maintain: Schedule,

    // ⚠ 以下都是 TOML table。新增頂層欄位要加在這一行之上。
    #[serde(default)]
    pub init: InitParams,
    #[serde(default)]
    pub prune: PruneParams,
}

/// 維護時傳給 `rustic prune` 的參數。rustic 的 profile 沒有 prune 區段，只能從命令列傳。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct PruneParams {
    #[serde(default = "default_max_unused")]
    pub max_unused: String,
}

impl Default for PruneParams {
    fn default() -> Self {
        Self {
            max_unused: default_max_unused(),
        }
    }
}

/// rustic 的預設 5% 在雲端 repo 上常為了回收少量空間重傳大量 pack。
fn default_max_unused() -> String {
    "20%".to_string()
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

/// 回傳 0 = Sunday .. 6 = Saturday。全名或前三個字母都接受。
pub fn parse_weekday(s: &str) -> Result<u8> {
    WEEKDAYS
        .iter()
        .position(|d| d.eq_ignore_ascii_case(s) || d[..3].eq_ignore_ascii_case(s))
        .map(|i| i as u8)
        .ok_or_else(|| anyhow!("{s:?} 不是星期名稱，可用：sun、mon、tue、wed、thu、fri、sat"))
}

/// 排程的頻率與時刻。`helper.toml` 裡寫成一行字串，格式見 [`Schedule::parse`]。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub struct Schedule {
    pub every: Every,
    pub at: TimeOfDay,
}

/// 排程頻率的三種形式：每 n 天、每週指定星期幾、每月指定幾號。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Every {
    /// 每 n 天，1 即每天。範圍 1–365（[`Every::check`] 檢查）。
    Days(u16),
    /// 星期幾，0 = Sunday，已排序去重。
    Weekdays(Vec<u8>),
    /// 每月幾號。只到 28：29–31 號不是每個月都有。
    MonthDay(u8),
}

impl Every {
    pub fn check(&self) -> Result<()> {
        match self {
            Self::Days(n) if !(1..=365).contains(n) => bail!("每 {n} 天超出範圍（1–365）"),
            Self::Weekdays(d) if d.is_empty() => bail!("每週至少要選一天"),
            Self::MonthDay(d) if !(1..=28).contains(d) => bail!("每月 {d} 號超出範圍（1–28）"),
            _ => Ok(()),
        }
    }
}

impl Schedule {
    /// `daily 02:00`、`every 3 days 02:00`、`weekly mon,thu 02:00`、`monthly 1 02:00`。
    pub fn parse(s: &str) -> Result<Self> {
        let lower = s.to_ascii_lowercase();
        let words: Vec<&str> = lower.split_whitespace().collect();
        let usage = || {
            anyhow!(
                "看不懂排程 {s:?}。可用：'daily 02:00'、'every 3 days 02:00'、\
                 'weekly mon,thu 02:00'、'monthly 1 02:00'"
            )
        };
        let (at, head) = words.split_last().ok_or_else(usage)?;
        let at = TimeOfDay::parse(at)?;
        let every = match head {
            ["daily"] => Every::Days(1),
            ["every", n, "days"] => Every::Days(n.parse().map_err(|_| usage())?),
            ["weekly", days] => {
                let mut d = days
                    .split(',')
                    .map(parse_weekday)
                    .collect::<Result<Vec<_>>>()?;
                d.sort_unstable();
                d.dedup();
                Every::Weekdays(d)
            }
            ["monthly", d] => Every::MonthDay(d.parse().map_err(|_| usage())?),
            _ => return Err(usage()),
        };
        every.check()?;
        Ok(Self { every, at })
    }
}

/// 逾期寬限：下一次排程時刻過了這麼多小時還沒有新紀錄，才算逾期。
pub const OVERDUE_GRACE_HOURS: i64 = 2;

/// 上次紀錄 `last` 之後應該跑的那一次，已經過了寬限還沒有新紀錄。
pub fn is_overdue(s: &Schedule, last: DateTime, now: DateTime) -> bool {
    let due = s.next_after(last);
    match due.checked_add(Span::new().hours(OVERDUE_GRACE_HOURS)) {
        Ok(deadline) => now > deadline,
        Err(_) => false,
    }
}

impl Schedule {
    /// 嚴格晚於 `after` 的下一次排程時刻。`Every::Days(n)` 的錨點日不可知，
    /// 取「`after` 之後第一個 `at`，再加 n-1 天」——不得早於真正的下一次。
    pub fn next_after(&self, after: DateTime) -> DateTime {
        let at = |d: Date| d.at(self.at.hour as i8, self.at.minute as i8, 0, 0);
        let mut day = after.date();
        for _ in 0..=366 {
            let cand = at(day);
            let matches = match &self.every {
                Every::Days(_) => true,
                Every::Weekdays(days) => {
                    days.contains(&(day.weekday().to_sunday_zero_offset() as u8))
                }
                Every::MonthDay(d) => day.day() as u8 == *d,
            };
            if matches && cand > after {
                return match &self.every {
                    Every::Days(n) => at(day.saturating_add(Span::new().days(i64::from(*n) - 1))),
                    _ => cand,
                };
            }
            day = day.saturating_add(Span::new().days(1));
        }
        at(day)
    }
}

impl TryFrom<String> for Schedule {
    type Error = String;

    fn try_from(s: String) -> Result<Self, String> {
        Self::parse(&s).map_err(|e| format!("{e:#}"))
    }
}

/// 輸出的格式就是 [`Schedule::parse`] 的輸入格式。
impl fmt::Display for Schedule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.every {
            Every::Days(1) => write!(f, "daily")?,
            Every::Days(n) => write!(f, "every {n} days")?,
            Every::Weekdays(days) => {
                let names: Vec<String> = days
                    .iter()
                    .map(|&d| WEEKDAYS[d as usize][..3].to_ascii_lowercase())
                    .collect();
                write!(f, "weekly {}", names.join(","))?
            }
            Every::MonthDay(d) => write!(f, "monthly {d}")?,
        }
        write!(f, " {}", self.at)
    }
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
        if let Ok(table) = text.parse::<toml::Table>() {
            if table.contains_key("backup-at") || table.contains_key("maintain-at") {
                bail!(
                    "backup-at 與 [maintain-at] 已改為 backup = '…' 與 maintain = '…'，\
                     例如 backup = 'daily 02:00'、maintain = 'weekly sun 04:00'"
                );
            }
        }
        let mut job: Self = toml::from_str(text).map_err(|e| enrich_toml_error(text, &e))?;
        job.name = name.to_string();
        job.validate()?;
        Ok(job)
    }

    fn validate(&self) -> Result<()> {
        if let Some(c) = self.init.compression {
            // rustic 允許 1..=22 與 -1..=-7，0 表示不壓縮。
            if !(-7..=22).contains(&c) {
                bail!("[init].compression = {c} 超出 rustic 允許的範圍（-7..=22）");
            }
        }
        // 大小（例如 '100GiB'）的寫法交給 rustic 解析；百分比寫錯在這裡就擋下，
        // 免得要等到排程維護的 prune 才失敗。
        let m = &self.prune.max_unused;
        if let Some(n) = m.strip_suffix('%') {
            if n.parse::<u64>().is_err() {
                bail!("[prune].max-unused = {m:?} 不是合法的百分比，例如 '20%'");
            }
        }
        Ok(())
    }
}

/// job 名稱同時是目錄名、檔名、快照 label，字元集必須各處都安全。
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
/// 手改時把新的頂層 key 加在 `[init]` 之後，該 key 會被解成 `init` 的欄位。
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
backup = "daily 02:00"
maintain = "weekly sun 04:00"

[init]
chunk-size = "2MiB"
"#;

    #[test]
    fn parses_a_minimal_helper_file() {
        let job = Job::parse(MINIMAL, "d-drive").unwrap();
        assert_eq!(job.name, "d-drive");
        assert_eq!(job.init.chunk_size.as_deref(), Some("2MiB"));
    }

    /// 失敗代表沒寫 [prune] 的既有 helper.toml 維護時退回 rustic 的 5%，
    /// 雲端 repo 會為了回收少量空間重傳大量 pack。
    #[test]
    fn max_unused_defaults_to_20_percent_and_can_be_overridden() {
        assert_eq!(Job::parse(MINIMAL, "d").unwrap().prune.max_unused, "20%");
        let text = format!("{MINIMAL}\n[prune]\nmax-unused = 'unlimited'\n");
        assert_eq!(Job::parse(&text, "d").unwrap().prune.max_unused, "unlimited");
    }

    /// 失敗代表百分比寫錯要等到排程維護的 prune 才失敗。
    #[test]
    fn rejects_bad_max_unused_percentage() {
        let text = format!("{MINIMAL}\n[prune]\nmax-unused = '20.5%'\n");
        let err = format!("{:#}", Job::parse(&text, "d").unwrap_err());
        assert!(err.contains("max-unused"), "{err}");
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
        let text = MINIMAL.replace("[init]\n", "[init]\nlog-level = \"info\"\n");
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
        assert_eq!(parse_weekday("THU").unwrap(), 4);
    }

    /// wizard 用 Display 寫出 helper.toml，再由 parse 讀回來；兩邊格式一旦分歧，
    /// `new` 產生的檔案自己就讀不回來。
    #[test]
    fn schedule_display_round_trips_through_parse() {
        for s in [
            "daily 02:00",
            "every 3 days 02:00",
            "weekly mon,thu 23:30",
            "monthly 28 04:00",
        ] {
            assert_eq!(Schedule::parse(s).unwrap().to_string(), s);
        }
    }

    #[test]
    fn schedule_parse_normalizes_case_and_weekday_order() {
        let s = Schedule::parse("Weekly Thu,monday,thu 02:00").unwrap();
        assert_eq!(s.every, Every::Weekdays(vec![1, 4]));
        assert_eq!(s.to_string(), "weekly mon,thu 02:00");
    }

    #[test]
    fn schedule_rejects_out_of_range_and_garbage() {
        for bad in [
            "every 0 days 02:00",
            "every 366 days 02:00",
            "monthly 29 02:00",
            "monthly 0 02:00",
            "weekly 02:00",
            "weekly mon,funday 02:00",
            "daily 2:00",
            "hourly 02:00",
            "",
        ] {
            assert!(Schedule::parse(bad).is_err(), "{bad:?} 應該被拒絕");
        }
    }

    /// 少了這道檢查，舊格式的 helper.toml 只會得到 unknown field，看不出要怎麼改。
    #[test]
    fn old_schedule_keys_get_a_migration_hint() {
        let old = "backup-at = '02:00'\n[maintain-at]\nday = 'Sunday'\ntime = '04:00'\n";
        let err = Job::parse(old, "d-drive").unwrap_err().to_string();
        assert!(err.contains("backup = 'daily 02:00'"), "{err}");
    }

    /// 排程字串寫錯時，錯誤要指出是哪個值、該怎麼寫，而不是 serde 的泛用訊息。
    #[test]
    fn bad_schedule_in_file_explains_the_format() {
        let text = MINIMAL.replace("daily 02:00", "every day 02:00");
        let err = format!("{:#}", Job::parse(&text, "d-drive").unwrap_err());
        assert!(err.contains("every 3 days"), "{err}");
    }

    /// 失敗代表排程正常時被判為逾期，或真的沒跑時不判為逾期。
    #[test]
    fn next_after_and_overdue() {
        use jiff::civil::date;
        let daily = Schedule::parse("daily 03:00").unwrap();
        assert_eq!(
            daily.next_after(date(2026, 11, 6).at(3, 20, 0, 0)),
            date(2026, 11, 7).at(3, 0, 0, 0)
        );
        assert_eq!(
            daily.next_after(date(2026, 11, 6).at(2, 0, 0, 0)),
            date(2026, 11, 6).at(3, 0, 0, 0)
        );
        let weekly = Schedule::parse("weekly mon,thu 02:00").unwrap(); // 2026-11-06 是星期五
        assert_eq!(
            weekly.next_after(date(2026, 11, 6).at(12, 0, 0, 0)),
            date(2026, 11, 9).at(2, 0, 0, 0)
        );
        let monthly = Schedule::parse("monthly 1 04:00").unwrap();
        assert_eq!(
            monthly.next_after(date(2026, 11, 6).at(0, 0, 0, 0)),
            date(2026, 12, 1).at(4, 0, 0, 0)
        );
        let every3 = Schedule::parse("every 3 days 02:00").unwrap();
        assert_eq!(
            every3.next_after(date(2026, 11, 6).at(2, 10, 0, 0)),
            date(2026, 11, 9).at(2, 0, 0, 0)
        );
        let last = date(2026, 11, 6).at(3, 20, 0, 0);
        assert!(!is_overdue(&daily, last, date(2026, 11, 7).at(4, 59, 0, 0)));
        assert!(is_overdue(&daily, last, date(2026, 11, 7).at(5, 1, 0, 0)));
    }
}
