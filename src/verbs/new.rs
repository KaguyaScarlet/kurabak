//! `new`：互動 wizard（DESIGN.md §8）。
//!
//! 只問「每個 job 都不一樣」的值：名稱、來源、目的地、排程。其餘（保留策略、
//! 排除清單、後端調校、init 參數）由模板給預設，寫在帶註解的檔案裡讓使用者直接改。

use anyhow::{Context, Result, bail};

use inquire::validator::Validation;

use crate::job::{Every, Job, Schedule, TimeOfDay};
use crate::paths::{Layout, write_text};
use crate::profile::{Profile, check_repository};
use crate::template::{self, TEMPLATES, Template, Vars};

pub fn new(layout: &Layout, name_arg: Option<&str>, template_arg: Option<&str>) -> Result<()> {
    let template = match template_arg {
        Some(n) => Template::find(n)?,
        None => pick_template()?,
    };
    let name = pick_name(layout, name_arg)?;
    let sources = pick_sources()?;
    let remote = if template.needs_remote() {
        pick_remote()?
    } else {
        String::new()
    };

    let local = !template.needs_remote();
    let repo_path = inquire::Text::new("repo 路徑：")
        .with_default(&if local {
            format!(r"E:\rustic\{name}")
        } else {
            format!("rustic/{name}")
        })
        .with_help_message("目的地上的位置。沿用既有 repo 的話，這裡要填既有的值。")
        .prompt()?;
    let repo_path = repo_path.trim().to_string();
    if local {
        check_repository(&repo_path)?;
    }

    let backup = pick_backup_schedule(layout)?;
    let maintain = pick_schedule(
        "維護（forget + prune + check）",
        &Schedule {
            every: Every::Weekdays(vec![0]),
            at: TimeOfDay::parse("04:00")?,
        },
    )?;

    let vars = Vars {
        name: name.clone(),
        sources,
        remote,
        repo_path,
        backup: backup.to_string(),
        maintain: maintain.to_string(),
        layout: layout.clone(),
    };
    let profile_path = layout.rustic_profile(&name);
    let paths = layout.job(&name);

    let profile_text = vars.render(template.rustic)?;
    Profile::parse(&profile_path, &profile_text)
        .context("wizard 收到的值組不成一份合法的 rustic profile")?;
    let helper_text = vars.render(template.helper)?;
    Job::parse(&helper_text, &name).context("wizard 收到的值組不成一份合法的 helper.toml")?;

    for p in [&profile_path, &paths.helper_file()] {
        if p.exists() {
            bail!("{} 已存在，不覆寫", p.display());
        }
    }
    paths.create_dirs()?;
    template::install_excludes(&layout.excludes_dir())?;
    if let Some(parent) = profile_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    write_text(&profile_path, &profile_text)?;
    write_text(&paths.helper_file(), &helper_text)?;

    println!("\n✔ 已建立");
    println!("  {}   ← rustic profile：來源、排除、保留策略、後端參數", profile_path.display());
    println!("  {}   ← 排程時間與 init 參數", paths.helper_file().display());
    println!("  {}\\   ← 排除清單庫（已存在的檔案不會被覆寫）", layout.excludes_dir().display());
    println!("\n這一步沒有動到遠端。兩個檔案都帶註解，init 之前請先看過一遍：");
    println!("[init] 的參數只能在 init 時決定，之後改不了。");
    println!("\n接下來：");
    println!("  1. rustic-helper doctor --job {name}");
    println!("  2. rustic-helper init   --job {name}     # 建立 repository（沿用既有 repo 就跳過）");
    println!("  3. rustic-helper seed   --job {name}     # 首次全量上傳");
    println!("  4. rustic-helper schedule --job {name}   # 註冊排程");
    println!("  5. rustic-helper export   --job {name} --to <離線位置>");
    Ok(())
}

fn pick_template() -> Result<&'static Template> {
    let labels: Vec<String> = TEMPLATES
        .iter()
        .map(|t| format!("{} —— {}", t.name, t.description()))
        .collect();
    let chosen = inquire::Select::new("用哪份模板？", labels).prompt()?;
    Template::find(chosen.split(" —— ").next().unwrap_or(&chosen))
}

fn pick_name(layout: &Layout, arg: Option<&str>) -> Result<String> {
    let existing = layout.job_names()?;
    loop {
        let name = match arg {
            Some(n) => n.to_string(),
            None => inquire::Text::new("job 名稱：")
                .with_help_message("同時是 rustic profile 名、快照 label、job 目錄與排程工作名。")
                .prompt()?,
        };
        if existing.contains(&name) {
            if arg.is_some() {
                bail!("job {name:?} 已經存在");
            }
            println!("  job {name:?} 已經存在，換一個。");
            continue;
        }
        match crate::job::validate_name(&name) {
            Ok(()) => return Ok(name),
            Err(e) if arg.is_some() => return Err(e),
            Err(e) => println!("  {e:#}"),
        }
    }
}

fn pick_sources() -> Result<Vec<String>> {
    println!("\n來源路徑，一行一個，空白行結束。整顆碟請寫 D:\\");
    let mut sources = Vec::new();
    loop {
        let prompt = if sources.is_empty() {
            "來源："
        } else {
            "再一個（空白結束）："
        };
        let v = inquire::Text::new(prompt).with_default("").prompt()?;
        let v = v.trim().to_string();
        if v.is_empty() {
            if sources.is_empty() {
                println!("  至少要有一個來源。");
                continue;
            }
            return Ok(sources);
        }
        if !std::path::Path::new(&v).exists() {
            println!("  ⚠ {v} 現在不存在。備份時會直接失敗，確定要留著嗎？");
            if !inquire::Confirm::new("保留這個路徑？")
                .with_default(false)
                .prompt()?
            {
                continue;
            }
        }
        sources.push(v);
    }
}

fn pick_remote() -> Result<String> {
    // wizard 階段查不到 remote 不是錯誤 —— 使用者可能還沒跑過 `rclone config`。
    let remotes = super::rclone_remotes(None).unwrap_or_default();
    let name = if remotes.is_empty() {
        inquire::Text::new("rclone remote 名稱：")
            .with_help_message("查不到現有的 remote，請直接輸入。`rclone config` 可以建立。")
            .prompt()?
    } else {
        inquire::Select::new("用哪個 rclone remote？", remotes).prompt()?
    };
    let name = name.trim().trim_end_matches(':').to_string();
    if name.is_empty() || name.contains(':') {
        bail!("remote 名稱 {name:?} 不合法");
    }
    Ok(name)
}

/// 撞到既有 job 的備份時間就自動往後推一小時（DESIGN.md §12）。
///
/// 不上鎖的代價是三個 job 同時起跑會互搶上行頻寬，而真正會發生的狀況就是
/// 「連建三個 job、每次都接受預設的 02:00」。
fn pick_backup_schedule(layout: &Layout) -> Result<Schedule> {
    let taken = existing_backup_times(layout);
    let mut suggested = TimeOfDay::parse("02:00")?;
    for _ in 0..24 {
        match taken.iter().find(|(t, _)| *t == suggested) {
            Some((_, who)) => {
                let next = suggested.plus_hours(1);
                println!("  偵測到 {who} 已排在 {suggested}，本 job 改排 {next}（可自行修改）");
                suggested = next;
            }
            None => break,
        }
    }
    pick_schedule(
        "備份",
        &Schedule {
            every: Every::Days(1),
            at: suggested,
        },
    )
}

fn existing_backup_times(layout: &Layout) -> Vec<(TimeOfDay, String)> {
    layout
        .job_names()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|name| {
            let job = super::load_job(layout, &name).ok()?;
            Some((job.backup.at, name))
        })
        .collect()
}

const FREQUENCIES: [&str; 4] = ["每天", "每 N 天", "每週", "每月"];
const WEEKDAY_LABELS: [&str; 7] = ["週日", "週一", "週二", "週三", "週四", "週五", "週六"];

/// 依序問頻率、細節、時間。`default` 決定每一題的預設值，全部按 Enter 就得到它。
fn pick_schedule(what: &str, default: &Schedule) -> Result<Schedule> {
    let cursor = match default.every {
        Every::Days(1) => 0,
        Every::Days(_) => 1,
        Every::Weekdays(_) => 2,
        Every::MonthDay(_) => 3,
    };
    let kind = inquire::Select::new(&format!("{what}頻率："), FREQUENCIES.to_vec())
        .with_starting_cursor(cursor)
        .prompt()?;

    let every = match kind {
        "每天" => Every::Days(1),
        "每 N 天" => Every::Days(
            inquire::CustomType::<u16>::new("每幾天（1-365）：")
                .with_default(match default.every {
                    Every::Days(n) if n > 1 => n,
                    _ => 3,
                })
                .with_validator(|n: &u16| Ok(range_check(Every::Days(*n))))
                .prompt()?,
        ),
        "每週" => {
            let preset: Vec<usize> = match &default.every {
                Every::Weekdays(d) => d.iter().map(|&i| i as usize).collect(),
                _ => vec![0],
            };
            let chosen = inquire::MultiSelect::new("星期幾（空白鍵勾選）：", WEEKDAY_LABELS.to_vec())
                .with_default(&preset)
                .with_validator(|a: &[inquire::list_option::ListOption<&&str>]| {
                    Ok(if a.is_empty() {
                        Validation::Invalid("至少要選一天".into())
                    } else {
                        Validation::Valid
                    })
                })
                .raw_prompt()?;
            Every::Weekdays(chosen.iter().map(|o| o.index as u8).collect())
        }
        _ => Every::MonthDay(
            inquire::CustomType::<u8>::new("每月幾號（1-28）：")
                .with_default(match default.every {
                    Every::MonthDay(d) => d,
                    _ => 1,
                })
                .with_validator(|d: &u8| Ok(range_check(Every::MonthDay(*d))))
                .prompt()?,
        ),
    };

    let at = inquire::Text::new(&format!("{what}時間（HH:MM）："))
        .with_default(&default.at.to_string())
        .with_validator(|s: &str| {
            Ok(match TimeOfDay::parse(s.trim()) {
                Ok(_) => Validation::Valid,
                Err(e) => Validation::Invalid(e.to_string().into()),
            })
        })
        .prompt()?;
    Ok(Schedule {
        every,
        at: TimeOfDay::parse(at.trim())?,
    })
}

fn range_check(every: Every) -> Validation {
    match every.check() {
        Ok(()) => Validation::Valid,
        Err(e) => Validation::Invalid(e.to_string().into()),
    }
}
