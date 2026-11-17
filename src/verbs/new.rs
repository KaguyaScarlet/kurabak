//! `new`：互動 wizard（DESIGN.md §8）。
//!
//! 只問「每個 job 都不一樣」的值：名稱、來源、目的地、排程。其餘（保留策略、
//! 排除清單、後端調校、init 參數）由模板給預設，寫在帶註解的檔案裡讓使用者直接改。

use std::path::PathBuf;

use anyhow::{Context, Result, bail};

use inquire::validator::Validation;

use crate::job::{Every, InitParams, Job, JobEdit, Schedule, TimeOfDay};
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

    let repo_path = inquire::Text::new("repo 路徑：")
        .with_default(&default_repo_path(template, &name))
        .with_help_message("目的地上的位置。沿用既有 repo 的話，這裡要填既有的值。")
        .prompt()?;
    let repo_path = repo_path.trim().to_string();
    if !template.needs_remote() {
        check_repository(&repo_path)?;
    }

    let backup = pick_backup_schedule(layout)?;
    let maintain = pick_schedule("維護（forget + prune + check）", &default_maintain())?;

    let (init, max_unused) = template.helper_defaults();
    let created = create_job(
        layout,
        &NewJob {
            template,
            name: name.clone(),
            sources,
            remote,
            repo_path,
            backup,
            maintain,
            init,
            max_unused,
        },
    )?;
    let profile_path = created.profile;
    let helper_path = created.helper;

    println!("\n✔ 已建立");
    println!("  {}   ← rustic profile：來源、排除、保留策略、後端參數", profile_path.display());
    println!("  {}   ← 排程時間與 init 參數", helper_path.display());
    println!("  {}\\   ← 排除清單庫（已存在的檔案不會被覆寫）", layout.excludes_dir().display());
    println!("\n這一步沒有動到遠端。兩個檔案都帶註解，init 之前請先看過一遍：");
    println!("[init] 的參數只能在 init 時決定，之後改不了。");
    println!("\n接下來：");
    println!("  1. rustic-helper doctor --job {name}");
    println!("  2. rustic-helper init   --job {name}     # 建立 repository（沿用既有 repo 就跳過，改放入原本的密碼檔）");
    println!("  3. rustic-helper export --job {name} --to <離線位置>");
    println!("完成 init 後，開著 rustic-helper GUI 就會依 helper.toml 的時間自動備份；也可以在 GUI 按「立即備份」。");
    Ok(())
}

/// `create_job` 的輸入。`remote` 對不需要 remote 的模板傳空字串。
pub struct NewJob {
    pub template: &'static Template,
    pub name: String,
    pub sources: Vec<String>,
    pub remote: String,
    pub repo_path: String,
    pub backup: Schedule,
    pub maintain: Schedule,
    pub init: InitParams,
    pub max_unused: String,
}

pub struct Created {
    pub profile: PathBuf,
    pub helper: PathBuf,
}

/// 渲染模板並寫出 rustic profile 與 helper.toml。不碰遠端，不覆寫既有檔案。
///
/// helper.toml 寫入失敗時會刪掉剛寫的 profile，不留下只有一半的 job。
pub fn create_job(layout: &Layout, job: &NewJob) -> Result<Created> {
    let name = &job.name;
    let vars = Vars {
        name: name.clone(),
        sources: job.sources.clone(),
        remote: job.remote.clone(),
        repo_path: job.repo_path.clone(),
        backup: job.backup.to_string(),
        maintain: job.maintain.to_string(),
        layout: layout.clone(),
    };
    let profile_path = layout.rustic_profile(name);
    let paths = layout.job(name);
    let helper_path = paths.helper_file();

    let profile_text = vars.render(job.template.rustic)?;
    Profile::parse(&profile_path, &profile_text)
        .context("wizard 收到的值組不成一份合法的 rustic profile")?;
    let helper_text = Job::apply_edit(
        &vars.render(job.template.helper)?,
        name,
        &JobEdit {
            init: Some(job.init.clone()),
            max_unused: Some(job.max_unused.clone()),
            ..Default::default()
        },
    )
    .context("wizard 收到的值組不成一份合法的 helper.toml")?;

    for p in [&profile_path, &helper_path] {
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
    if let Err(e) = write_text(&helper_path, &helper_text) {
        return Err(match std::fs::remove_file(&profile_path) {
            Ok(()) => e,
            Err(rm) => e.context(format!(
                "profile {} 已寫出但無法刪除（{rm}），請手動刪除",
                profile_path.display()
            )),
        });
    }
    Ok(Created {
        profile: profile_path,
        helper: helper_path,
    })
}

/// 預設 repo 路徑：本機模板 `E:\rustic\<name>`，其餘 `rustic/<name>`。
pub fn default_repo_path(template: &Template, name: &str) -> String {
    if template.needs_remote() {
        format!("rustic/{name}")
    } else {
        format!(r"E:\rustic\{name}")
    }
}

/// 每週日 04:00。
pub fn default_maintain() -> Schedule {
    Schedule {
        every: Every::Weekdays(vec![0]),
        at: TimeOfDay::parse("04:00").expect("常數時間"),
    }
}

/// 建議的備份時間：從 02:00 起，撞到既有 job 就加一小時（最多 24 次）。
///
/// 不上鎖的代價是三個 job 同時起跑會互搶上行頻寬，而真正會發生的狀況就是
/// 「連建三個 job、每次都接受預設的 02:00」（DESIGN.md §12）。
/// 第二個值是被跳過的時間與占用它的 job。
pub fn suggest_backup_time(layout: &Layout) -> (TimeOfDay, Vec<(TimeOfDay, String)>) {
    let taken = existing_backup_times(layout);
    let mut suggested = TimeOfDay::parse("02:00").expect("常數時間");
    let mut skipped = Vec::new();
    for _ in 0..24 {
        match taken.iter().find(|(t, _)| *t == suggested) {
            Some((_, who)) => {
                skipped.push((suggested, who.clone()));
                suggested = suggested.plus_hours(1);
            }
            None => break,
        }
    }
    (suggested, skipped)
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
                .with_help_message("同時是 rustic profile 名、快照 label 與 job 目錄名。")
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

/// 備份時間的預設值見 `suggest_backup_time`，被跳過的時間照舊印出來。
fn pick_backup_schedule(layout: &Layout) -> Result<Schedule> {
    let (suggested, skipped) = suggest_backup_time(layout);
    for (taken_at, who) in &skipped {
        println!(
            "  偵測到 {who} 已排在 {taken_at}，本 job 改排 {}（可自行修改）",
            taken_at.plus_hours(1)
        );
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

#[cfg(test)]
mod tests {
    use super::*;

    fn layout() -> (tempfile::TempDir, Layout) {
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout::new(dir.path(), dir.path().join("cfg"));
        (dir, layout)
    }

    fn new_job(template: &str, name: &str, sources: Vec<String>) -> NewJob {
        let template = Template::find(template).unwrap();
        let (init, max_unused) = template.helper_defaults();
        NewJob {
            template,
            name: name.into(),
            sources,
            remote: if template.needs_remote() { "r".into() } else { String::new() },
            repo_path: default_repo_path(template, name),
            backup: Schedule::parse("daily 02:00").unwrap(),
            maintain: default_maintain(),
            init,
            max_unused,
        }
    }

    /// 失敗代表精靈產出的檔案讀不回來，或反斜線結尾、含單引號的來源路徑被寫壞。
    #[test]
    fn create_job_writes_files_the_tool_accepts() {
        let (_d, layout) = layout();
        let job = new_job("local", "d-drive", vec![r"D:\".into(), r"E:\it's".into()]);
        let c = create_job(&layout, &job).unwrap();
        let p = Profile::load(&c.profile).unwrap();
        assert_eq!(p.sources(), job.sources);
        Job::load(&c.helper, "d-drive").unwrap();
    }

    /// 失敗代表同名 job 已存在時仍寫出檔案（會蓋掉或留下半套設定）。
    #[test]
    fn create_job_refuses_existing_and_writes_nothing() {
        let (d, layout) = layout();
        let job = new_job("local", "d-drive", vec![d.path().display().to_string()]);
        std::fs::create_dir_all(layout.rustic_config_dir()).unwrap();
        std::fs::write(layout.rustic_profile("d-drive"), "# 原本的\n").unwrap();
        assert!(create_job(&layout, &job).is_err());
        assert_eq!(
            std::fs::read_to_string(layout.rustic_profile("d-drive")).unwrap(),
            "# 原本的\n"
        );
        assert!(!layout.job("d-drive").helper_file().exists());
    }

    /// 失敗代表精靈填的 [init]／max-unused 沒寫進檔案，或寫的時候把模板的說明註解弄丟。
    #[test]
    fn create_job_writes_init_and_max_unused() {
        let (d, layout) = layout();
        let mut job = new_job("local", "d", vec![d.path().display().to_string()]);
        job.init = InitParams { chunk_size: Some("4MiB".into()), ..Default::default() };
        job.max_unused = "10%".into();
        let created = create_job(&layout, &job).unwrap();
        let text = std::fs::read_to_string(&created.helper).unwrap();
        let parsed = Job::parse(&text, "d").unwrap();
        assert_eq!(parsed.init, job.init);
        assert_eq!(parsed.prune.max_unused, "10%");
        assert!(text.contains("# rustic 的預設值。"), "模板註解不見了：{text}");
    }

    /// 失敗代表不合法的 init 值會留下半套 job。
    #[test]
    fn create_job_rejects_bad_init_without_writing() {
        let (d, layout) = layout();
        let mut job = new_job("local", "d", vec![d.path().display().to_string()]);
        job.init.compression = Some(30);
        assert!(create_job(&layout, &job).is_err());
        assert!(!layout.rustic_profile("d").exists());
        assert!(!layout.job("d").helper_file().exists());
    }

    /// 失敗代表只有 helper.toml 已存在時被蓋掉，或仍寫出 profile。
    #[test]
    fn create_job_refuses_existing_helper_and_writes_nothing() {
        let (d, layout) = layout();
        let job = new_job("local", "d-drive", vec![d.path().display().to_string()]);
        let helper = layout.job("d-drive").helper_file();
        std::fs::create_dir_all(helper.parent().unwrap()).unwrap();
        std::fs::write(&helper, "# 原本的\n").unwrap();
        assert!(create_job(&layout, &job).is_err());
        assert_eq!(std::fs::read_to_string(&helper).unwrap(), "# 原本的\n");
        assert!(!layout.rustic_profile("d-drive").exists());
    }

    /// 失敗代表 helper.toml 寫入失敗時留下只有 profile 的半套 job。
    ///
    /// helper.toml 位置放一個指向不存在目錄的懸空 symlink：`exists()` 為 false，
    /// 通過覆寫檢查，但 `fs::write` 會失敗，所以一定走到第二次寫入。
    #[cfg(unix)]
    #[test]
    fn create_job_cleans_up_when_second_write_fails() {
        let (d, layout) = layout();
        let job = new_job("local", "d-drive", vec![d.path().display().to_string()]);
        let helper = layout.job("d-drive").helper_file();
        std::fs::create_dir_all(helper.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(d.path().join("missing").join("x"), &helper).unwrap();
        assert!(!helper.exists());
        assert!(create_job(&layout, &job).is_err());
        assert!(!layout.rustic_profile("d-drive").exists());
    }

    /// 失敗代表新 job 的建議備份時間和既有 job 相同。
    #[test]
    fn suggested_backup_time_skips_taken_hours() {
        let (d, layout) = layout();
        for (name, at) in [("a", "daily 02:00"), ("b", "daily 03:00")] {
            let mut job = new_job("local", name, vec![d.path().display().to_string()]);
            job.backup = Schedule::parse(at).unwrap();
            create_job(&layout, &job).unwrap();
        }
        let (t, skipped) = suggest_backup_time(&layout);
        assert_eq!(t.to_string(), "04:00");
        assert_eq!(skipped.len(), 2);
    }
}
