//! 新增 job 精靈（phase 2 §4.1）的表單資料與檢查。

use rustic_helper::job::{Every, InitParams, Schedule, TimeOfDay, validate_name};
use rustic_helper::profile::check_repository;
use rustic_helper::template::Template;
use rustic_helper::verbs::new::NewJob;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Template,
    Basics,
    Schedule,
    Confirm,
    Repository,
    Offline,
}

impl Step {
    pub const ALL: [Step; 6] = [
        Step::Template,
        Step::Basics,
        Step::Schedule,
        Step::Confirm,
        Step::Repository,
        Step::Offline,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Step::Template => "選模板",
            Step::Basics => "基本資料",
            Step::Schedule => "排程",
            Step::Confirm => "確認並建立檔案",
            Step::Repository => "repository",
            Step::Offline => "離線保存",
        }
    }

    /// 從 1 起算的步驟編號。
    pub fn number(self) -> usize {
        Step::ALL
            .iter()
            .position(|s| *s == self)
            .unwrap_or_default()
            + 1
    }

    pub fn next(self) -> Option<Step> {
        Step::ALL.get(self.number()).copied()
    }

    /// 返回鍵回到的步驟；`None` 是回總覽。`created`：job 的檔案已寫出，
    /// 從那時起只能回總覽（之後的步驟由 job 頁接手，spec §4.1）。
    pub fn back(self, created: bool) -> Option<Step> {
        if created {
            return None;
        }
        match self {
            Step::Template => None,
            s => Step::ALL.get(s.number() - 2).copied(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Freq {
    Daily,
    EveryNDays,
    Weekly,
    Monthly,
}

impl Freq {
    pub const ALL: [Freq; 4] = [Freq::Daily, Freq::EveryNDays, Freq::Weekly, Freq::Monthly];

    pub fn label(self) -> &'static str {
        match self {
            Freq::Daily => "每天",
            Freq::EveryNDays => "每 N 天",
            Freq::Weekly => "每週",
            Freq::Monthly => "每月",
        }
    }
}

/// 一組排程的表單值。沒選到的頻率的欄位保留預設值，切換頻率時直接沿用。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleForm {
    pub freq: Freq,
    pub n_days: String,
    /// 0 = 週日
    pub weekdays: [bool; 7],
    pub month_day: String,
    pub time: String,
}

impl ScheduleForm {
    /// 各欄的預設值：每 N 天預設 3、每週預設週日、每月預設 1 號。
    pub fn from_schedule(s: &Schedule) -> Self {
        let mut form = Self {
            freq: Freq::Daily,
            n_days: "3".into(),
            weekdays: [true, false, false, false, false, false, false],
            month_day: "1".into(),
            time: s.at.to_string(),
        };
        match &s.every {
            Every::Days(1) => {}
            Every::Days(n) => {
                form.freq = Freq::EveryNDays;
                form.n_days = n.to_string();
            }
            Every::Weekdays(days) => {
                form.freq = Freq::Weekly;
                form.weekdays = [false; 7];
                for &d in days {
                    if let Some(w) = form.weekdays.get_mut(d as usize) {
                        *w = true;
                    }
                }
            }
            Every::MonthDay(d) => {
                form.freq = Freq::Monthly;
                form.month_day = d.to_string();
            }
        }
        form
    }

    /// 錯誤字句沿用 `Every::check`、`TimeOfDay::parse` 的訊息；每週沒勾任何一天 → "請至少選擇一天"。
    pub fn to_schedule(&self) -> Result<Schedule, String> {
        let every = match self.freq {
            Freq::Daily => Every::Days(1),
            Freq::EveryNDays => Every::Days(
                self.n_days
                    .trim()
                    .parse()
                    .map_err(|_| "每幾天必須是 1–365 的數字".to_string())?,
            ),
            Freq::Weekly => {
                let days: Vec<u8> = (0..7u8).filter(|&d| self.weekdays[d as usize]).collect();
                if days.is_empty() {
                    return Err("請至少選擇一天".into());
                }
                Every::Weekdays(days)
            }
            Freq::Monthly => Every::MonthDay(
                self.month_day
                    .trim()
                    .parse()
                    .map_err(|_| "每月幾號必須是 1–28 的數字".to_string())?,
            ),
        };
        every.check().map_err(|e| e.to_string())?;
        let at = TimeOfDay::parse(self.time.trim()).map_err(|e| e.to_string())?;
        Ok(Schedule { every, at })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepoChoice {
    New,
    Existing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Basics {
    pub name: String,
    /// 畫面上的每一列，可能有空白列
    pub sources: Vec<String>,
    pub remote: String,
    pub repo_path: String,
    pub repo: RepoChoice,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Name,
    Sources,
    Remote,
    RepoPath,
}

/// remote 欄位的值，去掉前後空白與結尾的 `:`。
fn remote_name(raw: &str) -> &str {
    raw.trim().trim_end_matches(':')
}

/// 非空白的來源列，去掉前後空白。
pub fn source_list(rows: &[String]) -> Vec<String> {
    rows.iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect()
}

/// 每一欄的錯誤，空的代表可以下一步。`existing`：現有 job 名稱。來源不存在只是警告，不在這裡。
/// `needs_remote`：模板要 rclone remote；`local`：repo 是本機路徑，跑 `check_repository`。
pub fn validate_basics(
    b: &Basics,
    needs_remote: bool,
    local: bool,
    existing: &[String],
) -> Vec<(Field, String)> {
    let mut errors = Vec::new();
    if existing.contains(&b.name) {
        errors.push((Field::Name, format!("job {:?} 已存在", b.name)));
    } else if let Err(e) = validate_name(&b.name) {
        errors.push((Field::Name, format!("{e:#}")));
    }
    if source_list(&b.sources).is_empty() {
        errors.push((Field::Sources, "請至少設定一個來源".into()));
    }
    if needs_remote {
        let remote = remote_name(&b.remote);
        if remote.is_empty() {
            errors.push((Field::Remote, "請選擇 rclone remote".into()));
        } else if remote.contains(':') {
            errors.push((Field::Remote, format!("remote 名稱 {remote:?} 不合法")));
        }
    }
    let repo = b.repo_path.trim();
    if repo.is_empty() {
        errors.push((Field::RepoPath, "repo 路徑不可為空".into()));
    } else if local && let Err(e) = check_repository(repo) {
        errors.push((Field::RepoPath, format!("{e:#}")));
    }
    errors
}

/// 交給 `create_job` 的值。`b` 應已通過 [`validate_basics`]；`init`、`max_unused` 取自
/// 「進階」區的 `AdvancedForm::to_params`。
pub fn new_job(
    template: &'static Template,
    b: &Basics,
    backup: Schedule,
    maintain: Schedule,
    init: InitParams,
    max_unused: String,
) -> NewJob {
    NewJob {
        template,
        name: b.name.clone(),
        sources: source_list(&b.sources),
        remote: if template.needs_remote() {
            remote_name(&b.remote).to_string()
        } else {
            String::new()
        },
        repo_path: b.repo_path.trim().to_string(),
        backup,
        maintain,
        init,
        max_unused,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustic_helper::job::Schedule;
    use rustic_helper::verbs::new::default_maintain;

    /// 失敗代表精靈產出的排程跟原排程不同，或錯誤輸入被接受。
    #[test]
    fn schedule_form_round_trip_and_errors() {
        let s = Schedule::parse("weekly sun 04:00").unwrap();
        assert_eq!(
            ScheduleForm::from_schedule(&s)
                .to_schedule()
                .unwrap()
                .to_string(),
            s.to_string()
        );
        let mut f = ScheduleForm::from_schedule(&s);
        f.weekdays = [false; 7];
        assert_eq!(f.to_schedule().unwrap_err(), "請至少選擇一天");
        f.freq = Freq::EveryNDays;
        f.n_days = "0".into();
        assert!(f.to_schedule().is_err());
        f.freq = Freq::Daily;
        f.time = "25:00".into();
        assert!(f.to_schedule().is_err());
    }

    /// 失敗代表重名、空名稱、沒有來源、雲端模板沒選 remote 時仍能下一步。
    #[test]
    fn basics_validation() {
        let b = Basics {
            name: "a".into(),
            sources: vec![],
            remote: "".into(),
            repo_path: "rustic/a".into(),
            repo: RepoChoice::New,
        };
        let fields: Vec<Field> = validate_basics(&b, true, false, &["a".into()])
            .into_iter()
            .map(|e| e.0)
            .collect();
        assert!(fields.contains(&Field::Name));
        assert!(fields.contains(&Field::Sources));
        assert!(fields.contains(&Field::Remote));
    }

    /// 失敗代表各頻率的表單值轉不回同一個排程、錯誤訊息不是函式庫的字句，
    /// 或表單的預設值不是每 N 天 3、每週週日、每月 1 號。
    #[test]
    fn schedule_form_every_frequency() {
        for raw in [
            "daily 02:00",
            "every 3 days 02:00",
            "weekly mon,thu 23:30",
            "monthly 28 00:05",
        ] {
            let s = Schedule::parse(raw).unwrap();
            assert_eq!(
                ScheduleForm::from_schedule(&s).to_schedule().unwrap(),
                s,
                "{raw}"
            );
        }
        let daily = ScheduleForm::from_schedule(&Schedule::parse("daily 03:00").unwrap());
        assert_eq!(
            (daily.n_days.as_str(), daily.month_day.as_str()),
            ("3", "1")
        );
        assert_eq!(
            daily.weekdays,
            [true, false, false, false, false, false, false]
        );
        assert_eq!(
            ScheduleForm::from_schedule(&default_maintain())
                .to_schedule()
                .unwrap(),
            default_maintain()
        );

        let mut f = daily.clone();
        f.freq = Freq::EveryNDays;
        f.n_days = "366".into();
        assert_eq!(f.to_schedule().unwrap_err(), "每 366 天超出範圍（1–365）");
        f.n_days = "x".into();
        assert!(f.to_schedule().is_err());
        f.freq = Freq::Monthly;
        f.month_day = "29".into();
        assert_eq!(f.to_schedule().unwrap_err(), "每月 29 號超出範圍（1–28）");
        f.freq = Freq::Daily;
        f.time = "3:00".into();
        assert_eq!(
            f.to_schedule().unwrap_err(),
            "時刻必須是 HH:MM 格式（兩位數時與分），收到 \"3:00\""
        );
        f.time = " 03:00 ".into();
        assert_eq!(f.to_schedule().unwrap().to_string(), "daily 03:00");
    }

    /// 失敗代表合法的輸入被擋下、本機 repo 路徑沒跑 `check_repository`（相對路徑或 init 會拒絕的
    /// POSIX 路徑被接受），
    /// 不合法的 job 名稱被接受，或交給 `create_job` 的值留著空白列、空白與 remote 結尾的 `:`，
    /// 或沒帶上進階區給的 init 與 max-unused。
    #[test]
    fn basics_ok_and_repo_path_checks() {
        let mut b = Basics {
            name: "d-drive".into(),
            sources: vec![" D:\\ ".into(), "".into()],
            remote: "gdrive:".into(),
            repo_path: r"E:\rustic\d-drive".into(),
            repo: RepoChoice::New,
        };
        assert_eq!(validate_basics(&b, false, true, &["other".into()]), vec![]);
        assert_eq!(validate_basics(&b, true, false, &[]), vec![]);

        b.repo_path = r"rustic\d-drive".into();
        let errs = validate_basics(&b, false, true, &[]);
        assert_eq!(
            errs.iter().map(|e| e.0).collect::<Vec<_>>(),
            vec![Field::RepoPath]
        );
        b.repo_path = "/mnt/backup/d-drive".into();
        assert_eq!(validate_basics(&b, false, true, &[])[0].0, Field::RepoPath);
        assert_eq!(validate_basics(&b, true, false, &[]), vec![]);
        b.repo_path = "  ".into();
        assert_eq!(validate_basics(&b, true, false, &[])[0].0, Field::RepoPath);

        b.name = "bad name".into();
        b.repo_path = "rustic/x".into();
        assert_eq!(validate_basics(&b, true, false, &[])[0].0, Field::Name);
        b.name = String::new();
        assert_eq!(
            validate_basics(&b, true, false, &[])[0],
            (Field::Name, "名稱不可為空".into())
        );

        b.name = "d-drive".into();
        let template = Template::find("gdrive-general").unwrap();
        let init = InitParams {
            chunk_size: Some("4MiB".into()),
            ..Default::default()
        };
        let (m, m2) = (default_maintain(), default_maintain());
        let job = new_job(template, &b, m, m2, init.clone(), "30%".into());
        assert_eq!(job.sources, vec![r"D:\".to_string()]);
        assert_eq!(job.remote, "gdrive");
        assert_eq!(job.repo_path, "rustic/x");
        assert_eq!((job.init, job.max_unused.as_str()), (init, "30%"));
        let (m, m2) = (default_maintain(), default_maintain());
        let local = Template::find("local").unwrap();
        let local = new_job(local, &b, m, m2, InitParams::default(), "20%".into());
        assert_eq!(local.remote, "");
    }

    /// 失敗代表建立檔案之後還能回到前面的步驟（會再建立一次），或建立之前的返回跳過了步驟。
    #[test]
    fn back_goes_to_overview_once_created() {
        assert_eq!(Step::Template.back(false), None);
        assert_eq!(Step::Basics.back(false), Some(Step::Template));
        assert_eq!(Step::Confirm.back(false), Some(Step::Schedule));
        for s in Step::ALL {
            assert_eq!(s.back(true), None, "{s:?}");
        }
        assert_eq!(Step::Template.next(), Some(Step::Basics));
        assert_eq!(Step::Repository.next(), Some(Step::Offline));
        assert_eq!(Step::Offline.next(), None);
    }
}
