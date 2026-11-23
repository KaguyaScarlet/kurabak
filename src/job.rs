//! `helper.toml`：rustic 不管、但本工具需要的設定 —— 排程時間、init 與 prune 參數（DESIGN.md §6）。
//!
//! 其餘設定都在 rustic 自己的 profile 裡，由 [`crate::profile`] 讀取。

use std::fmt;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use jiff::civil::{Date, DateTime};
use jiff::Span;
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
        check_max_unused(&self.prune.max_unused).context("[prune].max-unused 不合法")?;
        Ok(())
    }
}

/// rustic prune 的 max-unused 寫法：整數百分比、`unlimited` 或大小。
///
/// 規則照 rustic_core 0.13.0 `src/commands/prune.rs` 的 `LimitOption::from_str`：
/// 最後一個字元是 `%` 就去掉後解析成 u64；字面 `unlimited`；其餘交給 `bytesize::ByteSize`。
pub fn check_max_unused(s: &str) -> Result<()> {
    let ok = match s.strip_suffix('%') {
        Some(n) => n.parse::<u64>().is_ok(),
        None => s == "unlimited" || s.parse::<bytesize::ByteSize>().is_ok(),
    };
    if !ok {
        bail!("max-unused = {s:?} 看不懂，可寫 '20%'、'100GiB' 或 'unlimited'");
    }
    Ok(())
}

/// 要寫回 `helper.toml` 的欄位；`None` 表示不動。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct JobEdit {
    pub backup: Option<Schedule>,
    pub maintain: Option<Schedule>,
    pub max_unused: Option<String>,
    /// 換掉 `[init]` 的值：欄位為 `None` 的 key 會從檔案移除，交給 rustic 用預設。
    pub init: Option<InitParams>,
}

impl Job {
    /// 把 `edit` 套到 `text` 上，回傳新的檔案內容。
    ///
    /// 只改值和原本不同的 key，其餘原文（註解、空行、順序、引號）一字不動；
    /// 結果再跑一次 [`Job::parse`]，寫出去的檔案和手寫的走同一道檢查。
    pub fn apply_edit(text: &str, name: &str, edit: &JobEdit) -> Result<String> {
        let old = Self::parse(text, name)?;
        let mut doc: toml_edit::DocumentMut = text.parse().context("解析 helper.toml 失敗")?;
        let root = doc.as_table_mut();

        for (key, new, old) in [
            ("backup", &edit.backup, &old.backup),
            ("maintain", &edit.maintain, &old.maintain),
        ] {
            if let Some(new) = new.as_ref().filter(|s| *s != old) {
                set(root, key, Some(string_value(&new.to_string())));
            }
        }

        if let Some(m) = edit
            .max_unused
            .as_ref()
            .filter(|m| **m != old.prune.max_unused)
        {
            set(table(root, "prune")?, "max-unused", Some(string_value(m)));
        }

        if let Some(new) = edit.init.as_ref().filter(|i| **i != old.init) {
            let t = table(root, "init")?;
            let str_value = |s: &Option<String>| s.as_deref().map(string_value);
            if new.chunk_size != old.init.chunk_size {
                set(t, "chunk-size", str_value(&new.chunk_size));
            }
            if new.pack_size != old.init.pack_size {
                set(t, "pack-size", str_value(&new.pack_size));
            }
            if new.pack_growfactor != old.init.pack_growfactor {
                set(
                    t,
                    "pack-growfactor",
                    new.pack_growfactor.map(|n| i64::from(n).into()),
                );
            }
            if new.compression != old.init.compression {
                set(
                    t,
                    "compression",
                    new.compression.map(|n| i64::from(n).into()),
                );
            }
        }

        let out = doc.to_string();
        Self::parse(&out, name).context("修改後的 helper.toml 沒通過檢查")?;
        Ok(out)
    }
}

/// 取得 `key` 這個 table，沒有就在檔尾新增 `[key]`。
fn table<'a>(
    root: &'a mut toml_edit::Table,
    key: &str,
) -> Result<&'a mut dyn toml_edit::TableLike> {
    root.entry(key)
        .or_insert_with(|| toml_edit::Item::Table(toml_edit::Table::new()))
        .as_table_like_mut()
        .ok_or_else(|| anyhow!("helper.toml 的 {key} 不是 table"))
}

/// 設定或移除（`None`）一個 key。既有 key 原地換值並保留值兩側的空白與行尾註解。
///
/// 不得改用 `TableLike::insert` 取代既有 key：它會重設 key 的格式（toml_edit 0.25
/// `Table::insert` 裡的 `entry.key_mut().fmt()`），寫在 key 上一行的註解就跟著消失。
fn set(t: &mut dyn toml_edit::TableLike, key: &str, value: Option<toml_edit::Value>) {
    let Some(mut value) = value else {
        t.remove(key);
        return;
    };
    match t.get_mut(key).and_then(toml_edit::Item::as_value_mut) {
        Some(old) => {
            *value.decor_mut() = old.decor().clone();
            *old = value;
        }
        None => {
            t.insert(key, toml_edit::Item::Value(value));
        }
    }
}

/// 模板一律用單引號的 literal string；值裡有單引號或換行寫不成 literal 時才用雙引號。
fn string_value(s: &str) -> toml_edit::Value {
    if !s.contains(['\'', '\n', '\r']) {
        if let Ok(mut v) = format!("'{s}'").parse::<toml_edit::Value>() {
            v.decor_mut().clear();
            return v;
        }
    }
    s.into()
}

/// 讀進來的 `helper.toml` 連同原文。存檔時拿原文比對，判斷檔案在這之間是否被別人改過。
#[derive(Debug, Clone)]
pub struct JobFile {
    pub job: Job,
    path: PathBuf,
    text: String,
}

/// [`JobFile::save`] 發現檔案在讀取之後被改過（例如使用者同時用編輯器改了它）。
/// 呼叫端可用 `err.downcast_ref::<ChangedOnDisk>()` 辨認，提示重新載入。
#[derive(Debug)]
pub struct ChangedOnDisk(pub PathBuf);

impl fmt::Display for ChangedOnDisk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} 在讀取之後被改過，請重新載入再修改", self.0.display())
    }
}

impl std::error::Error for ChangedOnDisk {}

impl JobFile {
    pub fn load(path: &Path, name: &str) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("讀取 {} 失敗", path.display()))?;
        let job = Job::parse(&text, name).with_context(|| format!("{} 有問題", path.display()))?;
        Ok(Self {
            job,
            path: path.to_path_buf(),
            text,
        })
    }

    /// 套用 `edit` 並寫回檔案，回傳寫入後的狀態。檔案內容和 `load` 時不同就拒絕寫入，
    /// 錯誤可 downcast 成 [`ChangedOnDisk`]。
    pub fn save(&self, edit: &JobEdit) -> Result<Self> {
        let current = std::fs::read_to_string(&self.path)
            .with_context(|| format!("讀取 {} 失敗", self.path.display()))?;
        if current != self.text {
            return Err(ChangedOnDisk(self.path.clone()).into());
        }
        let text = Job::apply_edit(&current, &self.job.name, edit)
            .with_context(|| format!("{} 有問題", self.path.display()))?;
        // toml_edit 0.25 輸出一律用 LF（見 edit_works_on_crlf_text），CRLF 的檔案沒改值時也要視為沒變
        if text != current.replace("\r\n", "\n") {
            // 排程器隨時會重讀這個檔：先寫暫存檔再 rename，讀的一方只會看到完整的舊檔或新檔。
            let tmp = self.path.with_extension("toml.tmp");
            crate::paths::write_text(&tmp, &text)?;
            std::fs::rename(&tmp, &self.path)
                .with_context(|| format!("寫入 {} 失敗", self.path.display()))?;
        }
        Self::load(&self.path, &self.job.name)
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
        assert_eq!(
            Job::parse(&text, "d").unwrap().prune.max_unused,
            "unlimited"
        );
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
        assert!(
            err.contains("chunck-size"),
            "錯誤訊息沒指出打錯的 key：{err}"
        );
    }

    /// 手改時最容易犯的錯：新的頂層 key 加在 table 標頭之後。
    #[test]
    fn unknown_field_after_a_table_header_says_which_table() {
        let text = MINIMAL.replace("[init]\n", "[init]\nlog-level = \"info\"\n");
        let err = Job::parse(&text, "d-drive").unwrap_err().to_string();
        assert!(
            err.contains("[init]"),
            "錯誤訊息沒指出這個 key 落在哪個 table：{err}"
        );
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
            TimeOfDay { hour: 2, minute: 0 }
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

    /// `new` 產生的 helper.toml：寫回要面對的就是這份滿是註解的檔案。
    fn template_helper() -> String {
        include_str!("../templates/default/helper.toml")
            .replace("{{profile}}", "d.toml")
            .replace("{{backup}}", "daily 02:00")
            .replace("{{maintain}}", "weekly sun 04:00")
    }

    fn schedule(s: &str) -> Option<Schedule> {
        Some(Schedule::parse(s).unwrap())
    }

    /// 失敗代表寫回時動到了沒改的部分：模板的註解、空行或引號被重排或刪掉。
    #[test]
    fn edit_changes_only_the_edited_value() {
        let text = template_helper();
        let edit = JobEdit {
            backup: schedule("weekly mon,thu 03:30"),
            ..Default::default()
        };
        let out = Job::apply_edit(&text, "d", &edit).unwrap();
        assert_eq!(
            out,
            text.replace("backup = 'daily 02:00'", "backup = 'weekly mon,thu 03:30'")
        );
    }

    /// 失敗代表值沒變也改寫檔案，使用者手寫的格式（大小寫、星期順序）被正規化掉。
    #[test]
    fn edit_with_equivalent_values_leaves_text_untouched() {
        let text = template_helper().replace("weekly sun 04:00", "Weekly Sunday 04:00");
        let edit = JobEdit {
            backup: schedule("daily 02:00"),
            maintain: schedule("weekly sun 04:00"),
            max_unused: Some("20%".into()),
            init: Some(InitParams::default()),
        };
        assert_eq!(Job::apply_edit(&text, "d", &edit).unwrap(), text);
    }

    /// 失敗代表換值時把 key 上一行的註解或行尾註解弄丟。
    #[test]
    fn edit_keeps_comments_attached_to_the_key() {
        let text = format!("{MINIMAL}\n[prune]\n# 說明\nmax-unused = '20%' # 行尾\n");
        let edit = JobEdit {
            max_unused: Some("unlimited".into()),
            ..Default::default()
        };
        let out = Job::apply_edit(&text, "d", &edit).unwrap();
        assert!(
            out.contains("# 說明\nmax-unused = 'unlimited' # 行尾\n"),
            "{out}"
        );
    }

    /// 失敗代表沒有 [prune] 的舊檔改不了 max-unused，或新增的 table 讀不回來。
    #[test]
    fn edit_adds_missing_table() {
        let edit = JobEdit {
            max_unused: Some("10%".into()),
            ..Default::default()
        };
        let out = Job::apply_edit(MINIMAL, "d", &edit).unwrap();
        assert!(out.starts_with(MINIMAL), "{out}");
        assert_eq!(Job::parse(&out, "d").unwrap().prune.max_unused, "10%");
    }

    /// 失敗代表 [init] 的 None 沒有移除 key（rustic 拿不到自己的預設），
    /// 或新增的 key 落在 table 之外。
    #[test]
    fn edit_sets_and_removes_init_keys() {
        let text = template_helper();
        let set = InitParams {
            chunk_size: Some("4MiB".into()),
            compression: Some(5),
            ..Default::default()
        };
        let edit = JobEdit {
            init: Some(set.clone()),
            ..Default::default()
        };
        let out = Job::apply_edit(&text, "d", &edit).unwrap();
        assert_eq!(Job::parse(&out, "d").unwrap().init, set);
        assert!(
            out.contains("chunk-size = '4MiB'\ncompression = 5\n"),
            "{out}"
        );

        let cleared = JobEdit {
            init: Some(InitParams::default()),
            ..Default::default()
        };
        let back = Job::apply_edit(&out, "d", &cleared).unwrap();
        assert_eq!(back, text);
    }

    /// 手改時也可能寫成 inline table 或 dotted key，寫回不能因此失敗或改變寫法。
    #[test]
    fn edit_handles_inline_and_dotted_tables() {
        for text in [
            "backup = 'daily 02:00'\nmaintain = 'weekly sun 04:00'\nprune = { max-unused = '20%' }\n",
            "backup = 'daily 02:00'\nmaintain = 'weekly sun 04:00'\nprune.max-unused = '20%'\n",
        ] {
            let edit = JobEdit {
                max_unused: Some("30%".into()),
                ..Default::default()
            };
            let out = Job::apply_edit(text, "d", &edit).unwrap();
            assert_eq!(out, text.replace("20%", "30%"));
        }
    }

    /// 失敗代表不合法的值會被寫進檔案，等到排程時才發現 helper.toml 讀不進來。
    #[test]
    fn edit_rejects_values_that_fail_validation() {
        let edit = JobEdit {
            max_unused: Some("abc%".into()),
            ..Default::default()
        };
        assert!(Job::apply_edit(MINIMAL, "d", &edit).is_err());
        let edit = JobEdit {
            init: Some(InitParams {
                compression: Some(30),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(Job::apply_edit(MINIMAL, "d", &edit).is_err());
    }

    /// 失敗代表 GUI 存檔會蓋掉使用者在編輯器裡同時做的修改。
    #[test]
    fn save_refuses_when_file_changed_since_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("helper.toml");
        std::fs::write(&path, MINIMAL).unwrap();
        let file = JobFile::load(&path, "d").unwrap();
        std::fs::write(&path, MINIMAL.replace("02:00", "05:00")).unwrap();

        let edit = JobEdit {
            maintain: schedule("daily 06:00"),
            ..Default::default()
        };
        let err = file.save(&edit).unwrap_err();
        assert!(err.downcast_ref::<ChangedOnDisk>().is_some(), "{err:#}");
        assert!(std::fs::read_to_string(&path).unwrap().contains("05:00"));
    }

    /// 失敗代表存檔沒寫進檔案、留下暫存檔，或回傳的狀態不是剛寫入的內容
    /// （下一次存檔會誤判成檔案被別人改過）。
    #[test]
    fn save_writes_and_returns_the_new_state() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("helper.toml");
        std::fs::write(&path, MINIMAL).unwrap();
        let file = JobFile::load(&path, "d").unwrap();

        let first = JobEdit {
            backup: schedule("daily 03:00"),
            ..Default::default()
        };
        let file = file.save(&first).unwrap();
        assert_eq!(file.job.backup, Schedule::parse("daily 03:00").unwrap());
        let second = JobEdit {
            maintain: schedule("monthly 1 04:00"),
            ..Default::default()
        };
        let file = file.save(&second).unwrap();

        assert_eq!(Job::load(&path, "d").unwrap(), file.job);
        let names: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(names.len(), 1, "留下了暫存檔");
    }

    /// 失敗代表 helper 接受了 rustic 不接受的寫法（要等排程維護 prune 才失敗），或反過來擋掉合法寫法。
    #[test]
    fn max_unused_check_agrees_with_rustic() {
        use std::str::FromStr;
        for s in [
            "20%",
            "0%",
            "unlimited",
            "100GiB",
            "100GB",
            "5 MiB",
            "1024",
            "20.5%",
            "abc",
            "100GX",
            "",
            "%",
            "unlimitedd",
            "-5%",
        ] {
            let ours = check_max_unused(s).is_ok();
            let rustic = rustic_core::LimitOption::from_str(s).is_ok();
            assert_eq!(ours, rustic, "{s:?}：helper {ours}、rustic {rustic}");
        }
    }

    /// 失敗代表大小寫錯的 max-unused 會被寫進檔案。
    #[test]
    fn rejects_bad_max_unused_size() {
        let text = format!("{MINIMAL}\n[prune]\nmax-unused = 'abc'\n");
        let err = format!("{:#}", Job::parse(&text, "d").unwrap_err());
        assert!(err.contains("100GiB"), "錯誤訊息沒給寫法範例：{err}");
    }

    /// 失敗代表 CRLF 的檔案改不了，或改完註解不見。
    #[test]
    fn edit_works_on_crlf_text() {
        let text = template_helper().replace('\n', "\r\n");
        let edit = JobEdit {
            max_unused: Some("30%".into()),
            ..Default::default()
        };
        let out = Job::apply_edit(&text, "d", &edit).unwrap();
        let expected = template_helper().replace("max-unused = '20%'", "max-unused = '30%'");
        assert_eq!(out, expected);
    }

    /// 失敗代表 CRLF 的檔案沒改任何值也被改寫成 LF，修改時間被推後而延後排程。
    #[test]
    fn save_leaves_crlf_file_alone_when_nothing_changed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("helper.toml");
        let text = template_helper().replace('\n', "\r\n");
        std::fs::write(&path, &text).unwrap();
        let file = JobFile::load(&path, "d").unwrap();
        let edit = JobEdit {
            max_unused: Some("20%".into()),
            ..Default::default()
        };
        file.save(&edit).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    }

    /// 失敗代表 job 被移除後，GUI 存檔會重新建出 helper.toml。
    #[test]
    fn save_fails_when_file_was_removed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("helper.toml");
        std::fs::write(&path, MINIMAL).unwrap();
        let file = JobFile::load(&path, "d").unwrap();
        std::fs::remove_file(&path).unwrap();
        let edit = JobEdit {
            max_unused: Some("30%".into()),
            ..Default::default()
        };
        assert!(file.save(&edit).is_err());
        assert!(!path.exists());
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
