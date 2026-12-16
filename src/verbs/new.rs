//! 建立 job：GUI 新增 job 精靈的後端（DESIGN.md §8）。
//!
//! 只問「每個 job 都不一樣」的值：名稱、來源、目的地、排程。其餘（保留策略、
//! 排除清單、後端調校、init 參數）由模板給預設，寫在帶註解的檔案裡讓使用者直接改。

use std::path::PathBuf;

use anyhow::{bail, Context, Result};

use crate::job::{Every, InitParams, Job, JobEdit, Schedule, TimeOfDay};
use crate::os::Os;
use crate::paths::{write_text, Layout};
use crate::profile::{example_local_repo, Profile};
use crate::template::{self, Template, Vars};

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

/// 渲染模板並寫出 rustic profile 與 kurabak.toml。不碰遠端，不覆寫既有檔案。
///
/// kurabak.toml 寫入失敗時會刪掉剛寫的 profile，不留下只有一半的 job。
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
    .context("wizard 收到的值組不成一份合法的 kurabak.toml")?;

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

/// 預設 repo 路徑：本機模板取執行平台的範例路徑（[`example_local_repo`]），其餘 `rustic/<name>`。
pub fn default_repo_path(template: &Template, name: &str) -> String {
    if template.needs_remote() {
        format!("rustic/{name}")
    } else {
        example_local_repo(Os::HOST, name)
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
            remote: if template.needs_remote() {
                "r".into()
            } else {
                String::new()
            },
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
        job.init = InitParams {
            chunk_size: Some("4MiB".into()),
            ..Default::default()
        };
        job.max_unused = "10%".into();
        let created = create_job(&layout, &job).unwrap();
        let text = std::fs::read_to_string(&created.helper).unwrap();
        let parsed = Job::parse(&text, "d").unwrap();
        assert_eq!(parsed.init, job.init);
        assert_eq!(parsed.prune.max_unused, "10%");
        assert!(
            text.contains("# rustic 的預設值。"),
            "模板註解不見了：{text}"
        );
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

    /// 失敗代表只有 kurabak.toml 已存在時被蓋掉，或仍寫出 profile。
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

    /// 失敗代表 kurabak.toml 寫入失敗時留下只有 profile 的半套 job。
    ///
    /// kurabak.toml 位置放一個指向不存在目錄的懸空 symlink：`exists()` 為 false，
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
