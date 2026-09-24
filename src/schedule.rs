//! Windows 工作排程（DESIGN.md 決策 18、§3.7）。
//!
//! 不支援 VSS 之後排程不需要管理員權限，所以這裡一律以登入使用者身分註冊，
//! 而且從不接受密碼。
//!
//! 工作定義的 XML 產生是跨平台的純函式，註冊才需要 Windows —— 排程 XML 寫錯
//! （時間格式、星期名稱、旗標拼字）是這個模組最容易出的錯，不該只能在 Windows 上驗。

use anyhow::Result;

use jiff::civil::Date;

use crate::job::{Every, Job, Schedule};

/// 工作以什麼身分登入（DESIGN.md §3.7）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogonType {
    /// 免密碼，但使用者未登入時不會跑。
    InteractiveToken,
    /// 免密碼且未登入時也會跑，但拿不到使用者的網路憑證。
    ///
    /// rclone 走的是 rclone.conf 裡的 OAuth token 而不是使用者的網路憑證，所以這項
    /// 限制**應該**無妨 —— 但 DESIGN.md §3.7 把它列為尚待實測，別當成已知可行。
    S4U,
}

impl LogonType {
    fn xml(self) -> &'static str {
        match self {
            Self::InteractiveToken => "InteractiveToken",
            Self::S4U => "S4U",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s.to_ascii_lowercase().as_str() {
            "interactive" | "interactivetoken" => Ok(Self::InteractiveToken),
            "s4u" => Ok(Self::S4U),
            other => anyhow::bail!("不認得的登入類型 {other:?}，可用：interactive、s4u"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct TaskSpec {
    pub name: String,
    pub description: String,
    pub command: String,
    pub arguments: String,
    pub trigger: Schedule,
    /// 「每 N 天」從這一天起算；其他頻率只用來表示「不早於這一天」。
    pub start: Date,
    pub logon: LogonType,
    /// `DOMAIN\user` 形式。空字串表示交給工作排程填目前使用者。
    pub user: String,
}

/// 這個 job 要註冊的兩個排程工作。
pub fn specs_for(job: &Job, exe: &str, logon: LogonType, user: &str, start: Date) -> Vec<TaskSpec> {
    vec![
        TaskSpec {
            name: job.backup_task_name(),
            description: format!("rustic-helper：{} 的增量備份", job.name),
            command: exe.to_string(),
            arguments: format!("backup --job {}", job.name),
            trigger: job.backup.clone(),
            start,
            logon,
            user: user.to_string(),
        },
        TaskSpec {
            name: job.maintain_task_name(),
            description: format!("rustic-helper：{} 的 forget + prune + check", job.name),
            command: exe.to_string(),
            arguments: format!("maintain --job {}", job.name),
            trigger: job.maintain.clone(),
            start,
            logon,
            user: user.to_string(),
        },
    ]
}

const ALL_MONTHS: &str = "          <January />\n          <February />\n          <March />\n          <April />\n          <May />\n          <June />\n          <July />\n          <August />\n          <September />\n          <October />\n          <November />\n          <December />\n";

/// 產生工作排程的 XML 定義。
pub fn task_xml(spec: &TaskSpec) -> String {
    let schedule = match &spec.trigger.every {
        Every::Days(n) => format!(
            "      <ScheduleByDay>\n        <DaysInterval>{n}</DaysInterval>\n      </ScheduleByDay>"
        ),
        Every::Weekdays(days) => {
            // 工作排程的 DaysOfWeek 元素名稱與 WEEKDAYS 的內容相同，而
            // parse_weekday 回傳的就是 WEEKDAYS 的索引 —— 不得在這裡放第二份
            // 星期表，兩份的順序一旦分歧，備份會被排到錯的那一天而且不會報錯。
            let days: String = days
                .iter()
                .map(|&d| format!("          <{} />\n", crate::job::WEEKDAYS[d as usize]))
                .collect();
            format!(
                "      <ScheduleByWeek>\n        <DaysOfWeek>\n{days}        </DaysOfWeek>\n        <WeeksInterval>1</WeeksInterval>\n      </ScheduleByWeek>"
            )
        }
        Every::MonthDay(d) => format!(
            "      <ScheduleByMonth>\n        <DaysOfMonth>\n          <Day>{d}</Day>\n        </DaysOfMonth>\n        <Months>\n{ALL_MONTHS}        </Months>\n      </ScheduleByMonth>"
        ),
    };

    let start_boundary = format!("{}T{}:00", spec.start, spec.trigger.at);

    let principal = if spec.user.is_empty() {
        format!(
            "      <LogonType>{}</LogonType>\n      <RunLevel>LeastPrivilege</RunLevel>",
            spec.logon.xml()
        )
    } else {
        format!(
            "      <UserId>{}</UserId>\n      <LogonType>{}</LogonType>\n      <RunLevel>LeastPrivilege</RunLevel>",
            xml_escape(&spec.user),
            spec.logon.xml()
        )
    };

    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.4" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>{description}</Description>
    <URI>\{name}</URI>
  </RegistrationInfo>
  <Triggers>
    <CalendarTrigger>
      <StartBoundary>{start_boundary}</StartBoundary>
      <Enabled>true</Enabled>
{schedule}
    </CalendarTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
{principal}
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>true</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>true</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>true</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <RunOnlyIfIdle>false</RunOnlyIfIdle>
    <WakeToRun>false</WakeToRun>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>7</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{command}</Command>
      <Arguments>{arguments}</Arguments>
    </Exec>
  </Actions>
</Task>
"#,
        description = xml_escape(&spec.description),
        name = xml_escape(&spec.name),
        command = xml_escape(&spec.command),
        arguments = xml_escape(&spec.arguments),
    )
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

/// 目前使用者的 `DOMAIN\user`。
pub fn current_user() -> String {
    match (
        std::env::var("USERDOMAIN").ok(),
        std::env::var("USERNAME").ok(),
    ) {
        (Some(d), Some(u)) if !d.is_empty() && !u.is_empty() => format!("{d}\\{u}"),
        (_, Some(u)) => u,
        _ => String::new(),
    }
}

#[cfg(windows)]
mod imp {
    use super::TaskSpec;
    use anyhow::{Context, Result};
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
    };
    use windows::Win32::System::TaskScheduler::{
        ITaskFolder, ITaskService, TASK_CREATE_OR_UPDATE, TASK_LOGON_INTERACTIVE_TOKEN,
        TASK_LOGON_S4U, TaskScheduler,
    };
    use windows::Win32::System::Variant::VARIANT;
    use windows::core::BSTR;

    fn root_folder() -> Result<ITaskFolder> {
        unsafe {
            // 已經初始化過會回傳 RPC_E_CHANGED_MODE，那不是錯誤。
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let service: ITaskService =
                CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)
                    .context("建立 ITaskService 失敗")?;
            service
                .Connect(
                    &VARIANT::default(),
                    &VARIANT::default(),
                    &VARIANT::default(),
                    &VARIANT::default(),
                )
                .context("連線到工作排程服務失敗")?;
            service
                .GetFolder(&BSTR::from("\\"))
                .context("取得工作排程根目錄失敗")
        }
    }

    pub fn register(spec: &TaskSpec) -> Result<()> {
        let xml = super::task_xml(spec);
        let logon = match spec.logon {
            super::LogonType::InteractiveToken => TASK_LOGON_INTERACTIVE_TOKEN,
            super::LogonType::S4U => TASK_LOGON_S4U,
        };
        let folder = root_folder()?;
        unsafe {
            folder
                .RegisterTask(
                    &BSTR::from(spec.name.as_str()),
                    &BSTR::from(xml.as_str()),
                    TASK_CREATE_OR_UPDATE.0,
                    &VARIANT::default(),
                    &VARIANT::default(),
                    logon,
                    &VARIANT::default(),
                )
                .with_context(|| format!("註冊排程工作 {} 失敗", spec.name))?;
        }
        Ok(())
    }

    pub fn unregister(name: &str) -> Result<()> {
        let folder = root_folder()?;
        unsafe {
            folder
                .DeleteTask(&BSTR::from(name), 0)
                .with_context(|| format!("移除排程工作 {name} 失敗"))?;
        }
        Ok(())
    }

    pub fn exists(name: &str) -> bool {
        let Ok(folder) = root_folder() else {
            return false;
        };
        unsafe { folder.GetTask(&BSTR::from(name)).is_ok() }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::TaskSpec;
    use anyhow::{Result, bail};

    pub fn register(_spec: &TaskSpec) -> Result<()> {
        bail!("排程只在 Windows 上可用")
    }

    pub fn unregister(_name: &str) -> Result<()> {
        bail!("排程只在 Windows 上可用")
    }

    pub fn exists(_name: &str) -> bool {
        false
    }
}

pub use imp::{exists, register, unregister};

#[cfg(test)]
mod tests {
    use super::*;

    fn xml(schedule: &str) -> String {
        task_xml(&TaskSpec {
            name: "rustic-d-drive-backup".to_string(),
            description: "測試 & 驗證".to_string(),
            command: r"C:\rustic\bin\rustic-helper.exe".to_string(),
            arguments: "backup --job d-drive".to_string(),
            trigger: Schedule::parse(schedule).unwrap(),
            start: jiff::civil::date(2026, 9, 24),
            logon: LogonType::InteractiveToken,
            user: r"HOST\frank".to_string(),
        })
    }

    #[test]
    fn daily_trigger_xml_carries_the_time() {
        let xml = xml("daily 02:00");
        assert!(xml.contains("<StartBoundary>2026-09-24T02:00:00</StartBoundary>"), "{xml}");
        assert!(xml.contains("<DaysInterval>1</DaysInterval>"));
        assert!(!xml.contains("<ScheduleByWeek>"));
    }

    #[test]
    fn every_n_days_sets_the_day_interval() {
        let xml = xml("every 3 days 02:00");
        assert!(xml.contains("<DaysInterval>3</DaysInterval>"), "{xml}");
    }

    /// 星期名稱寫錯，工作排程會拒絕整份 XML。
    #[test]
    fn weekly_trigger_xml_lists_every_chosen_day() {
        let xml = xml("weekly sun,wed 04:00");
        assert!(xml.contains("<Sunday />"), "{xml}");
        assert!(xml.contains("<Wednesday />"), "{xml}");
        assert!(!xml.contains("<Monday />"));
        assert!(xml.contains("<WeeksInterval>1</WeeksInterval>"));
        assert!(xml.contains("T04:00:00"));
    }

    /// 少了 Months，ScheduleByMonth 不會在任何一個月觸發。
    #[test]
    fn monthly_trigger_covers_all_twelve_months() {
        let xml = xml("monthly 15 04:00");
        assert!(xml.contains("<Day>15</Day>"), "{xml}");
        for m in [
            "January", "February", "March", "April", "May", "June", "July", "August",
            "September", "October", "November", "December",
        ] {
            assert!(xml.contains(&format!("<{m} />")), "缺少 {m}：{xml}");
        }
    }

    /// 描述或參數含 `&` 會讓 XML 變成非良構文件，RegisterTask 直接失敗。
    #[test]
    fn xml_special_characters_are_escaped() {
        let xml = xml("daily 02:00");
        assert!(xml.contains("測試 &amp; 驗證"), "{xml}");
        assert!(!xml.contains("測試 & 驗證"));
    }

    /// 不支援 VSS 就不需要管理員權限（DESIGN.md 決策 11、18）。
    #[test]
    fn tasks_never_request_elevation_and_never_store_a_password() {
        let xml = xml("daily 02:00");
        assert!(xml.contains("<RunLevel>LeastPrivilege</RunLevel>"));
        assert!(!xml.contains("HighestAvailable"));
        assert!(!xml.to_lowercase().contains("password"));
    }

    /// 有人把 ExecutionTimeLimit 改成有限值就會失敗。工作排程逾時會直接終止行程，
    /// 而種子備份跑上十幾個小時是常態。
    #[test]
    fn backup_task_has_no_execution_time_limit() {
        let xml = xml("daily 02:00");
        assert!(xml.contains("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>"));
    }

    #[test]
    fn two_tasks_per_job_with_derived_names() {
        let job = crate::job::Job::parse(
            r#"
backup = "every 2 days 02:00"
maintain = "weekly sun 04:00"
"#,
            "d-drive",
        )
        .unwrap();
        let specs = specs_for(
            &job,
            "rustic-helper.exe",
            LogonType::InteractiveToken,
            "",
            jiff::civil::date(2026, 9, 24),
        );
        assert_eq!(specs.len(), 2);
        assert_eq!(specs[0].name, "rustic-d-drive-backup");
        assert_eq!(specs[1].name, "rustic-d-drive-maintain");
        assert_eq!(specs[0].trigger.every, Every::Days(2));
        assert_eq!(specs[1].trigger.every, Every::Weekdays(vec![0]));
    }
}
