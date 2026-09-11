//! `new`：互動 wizard（DESIGN.md §8）。
//!
//! chunk size、compression、pack size 只能在 init 時決定且事後不可改，所以 wizard
//! 在問到它們的當下會把模板記的選值理由印出來。產生的 `job.toml` 一定留在磁碟上
//! 可讀可改。

use std::collections::BTreeMap;

use anyhow::{Context, Result, bail};

use crate::generate::render_job_toml;
use crate::job::{Job, Keep, MaintainAt, TimeOfDay, WEEKDAYS};
use crate::paths::Layout;
use crate::template::{BackendKind, Template, available_exclude_names, available_template_names};

pub fn new(layout: &Layout, name_arg: Option<&str>, template_arg: Option<&str>) -> Result<()> {
    let template = pick_template(layout, template_arg)?;
    let name = pick_name(layout, name_arg)?;

    let description = inquire::Text::new("一句話說明這個 job：")
        .with_default(&format!("{name} 備份"))
        .prompt()?;

    let sources = pick_sources()?;
    let remote = pick_remote(&template)?;

    let derived_repo_path = crate::job::derived_repo_path(&name);
    let repo_path = inquire::Text::new("repo 路徑：")
        .with_default(&default_repo_path(&name, &template))
        .with_help_message("遠端上的位置。沿用既有 repo 的話，這裡要填既有的值。")
        .prompt()?;
    // 與推導結果相同就不寫進描述檔，讓它繼續跟著 name 走。
    let repo_path = (repo_path.trim() != derived_repo_path).then(|| repo_path.trim().to_string());

    let existing_repo = inquire::Confirm::new("這是一個已經 init 過的 repository 嗎？")
        .with_default(false)
        .with_help_message("是的話就跳過 init 參數 —— 那些值已經定了，不能也不會重設。")
        .prompt()?;

    // 已 init 過的 repo，這些值已經定了，問了也不能重設（DESIGN.md §15 階段 2）。
    let init = if existing_repo {
        InitAnswers::default()
    } else {
        pick_init_params(&template)?
    };

    let excludes = pick_excludes(layout, &template)?;
    let backup_at = pick_backup_time(layout)?;
    let maintain_at = pick_maintain_time()?;
    let keep = pick_keep()?;

    let bw_limit = {
        let v = inquire::Text::new("上行頻寬上限（留空表示不限）：")
            .with_default("")
            .with_help_message("例如 8M。這是 per-job 的，不是帳號級共享。")
            .prompt()?;
        (!v.trim().is_empty()).then(|| v.trim().to_string())
    };

    let job = Job {
        name: name.clone(),
        description,
        sources,
        backend: template.name.clone(),
        remote,
        repo_path,
        excludes: Some(excludes),
        custom_iglobs: None,
        estimated_size: init.estimated_size,
        chunk_size: init.chunk_size,
        compression: init.compression,
        pack_size: init.pack_size,
        backup_at: backup_at.to_string(),
        bw_limit,
        keep_tags: vec!["keep".to_string(), "archive".to_string()],
        keep,
        maintain_at,
        // 後端專屬參數不在 wizard 裡問：只有 opendal 用得到，需要的人自己加。
        repo_options: BTreeMap::new(),
        extra_env: BTreeMap::new(),
    };
    job.validate().context("wizard 收到的值組不成一份合法的描述檔")?;

    let paths = layout.job(&name);
    paths.create_dirs()?;
    let descriptor = paths.descriptor();
    if descriptor.exists() {
        bail!("{} 已存在，不覆寫", descriptor.display());
    }
    crate::generate::write_text(&descriptor, &render_job_toml(&job, &template))?;

    println!("\n✔ 已建立 {}", descriptor.display());
    println!("\n這一步沒有動到遠端。接下來：");
    println!("  1. rustic-helper apply --job {name}      # 產生 rustic 設定檔");
    if !existing_repo {
        println!("  2. rustic-helper init  --job {name}      # 建立 repository");
        println!("  3. rustic-helper seed  --job {name}      # 首次全量上傳");
    } else {
        println!("  2. rustic -P {name} snapshots            # 確認看得到既有快照");
        println!("  3. rustic-helper backup --job {name}     # 增量備份");
    }
    println!("  4. rustic-helper schedule --job {name}   # 註冊排程");
    println!("  5. rustic-helper export   --job {name} --to <離線位置>");
    Ok(())
}

fn pick_template(layout: &Layout, arg: Option<&str>) -> Result<Template> {
    if let Some(name) = arg {
        return Template::load(name, layout);
    }
    let names = available_template_names(layout);
    let labels: Vec<String> = names
        .iter()
        .map(|n| match Template::load(n, layout) {
            Ok(t) => format!("{n} —— {}", t.description),
            Err(_) => n.clone(),
        })
        .collect();
    let chosen = inquire::Select::new("用哪份模板？", labels).prompt()?;
    let name = chosen.split(" —— ").next().unwrap_or(&chosen).to_string();
    Template::load(&name, layout)
}

fn pick_name(layout: &Layout, arg: Option<&str>) -> Result<String> {
    let existing = layout.job_names()?;
    loop {
        let name = match arg {
            Some(n) => n.to_string(),
            None => inquire::Text::new("job 名稱：")
                .with_help_message(
                    "這一個名字會推導設定檔名、快照 label、job 目錄與排程工作名。",
                )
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

fn pick_remote(template: &Template) -> Result<Option<String>> {
    if template.kind != BackendKind::Rclone {
        return Ok(None);
    }
    let remotes = rclone_remotes();
    let name = if remotes.is_empty() {
        inquire::Text::new("rclone remote 名稱：")
            .with_help_message("查不到現有的 remote，請直接輸入。`rclone config` 可以建立。")
            .prompt()?
    } else {
        inquire::Select::new("用哪個 rclone remote？", remotes).prompt()?
    };
    Ok(Some(name.trim().trim_end_matches(':').to_string()))
}

fn default_repo_path(name: &str, template: &Template) -> String {
    match template.kind {
        BackendKind::Local => format!(r"E:\rustic\{name}"),
        _ => format!("rustic/{name}"),
    }
}

/// wizard 問到的 init 參數。`None` 表示沿用模板的值。
#[derive(Default)]
struct InitAnswers {
    chunk_size: Option<String>,
    compression: Option<i32>,
    pack_size: Option<String>,
    estimated_size: Option<String>,
}

/// 這幾個值只在 init 時生效，事後改只影響新資料 —— 舊 pack 要全量 repack，
/// 等於重傳整個 repo。所以這裡把模板的選值理由攤開來問。
fn pick_init_params(template: &Template) -> Result<InitAnswers> {
    println!("\n── init 參數（建立 repository 時決定，之後改不了）──");
    for (label, why) in [
        ("chunk-size", template.init.chunk_size.as_ref().and_then(|d| d.why.as_ref())),
        ("compression", template.init.compression.as_ref().and_then(|d| d.why.as_ref())),
        ("pack-size", template.init.pack_size.as_ref().and_then(|d| d.why.as_ref())),
    ] {
        if let Some(w) = why {
            println!("\n{label}：");
            for line in w.trim().lines() {
                println!("  {line}");
            }
        }
    }

    let estimated_size = {
        let v = inquire::Text::new("\n這批資料大概多大？（例如 10TB，留空跳過）")
            .with_default("")
            .with_help_message("只寫進描述檔當備忘，不影響 init 參數。")
            .prompt()?;
        (!v.trim().is_empty()).then(|| v.trim().to_string())
    };

    if !inquire::Confirm::new("要調整模板給的 init 參數嗎？")
        .with_default(false)
        .prompt()?
    {
        return Ok(InitAnswers {
            estimated_size,
            ..InitAnswers::default()
        });
    }

    let chunk_size = ask_override(
        "chunk-size",
        template.init.chunk_size.as_ref().map(|d| d.value.clone()),
    )?;
    let pack_size = ask_override(
        "pack-size",
        template.init.pack_size.as_ref().map(|d| d.value.clone()),
    )?;
    let compression = {
        let default = template
            .init
            .compression
            .as_ref()
            .map(|d| d.value.to_string())
            .unwrap_or_default();
        let v = inquire::Text::new("compression（zstd 等級，留空沿用模板）：")
            .with_default(&default)
            .prompt()?;
        match v.trim() {
            "" => None,
            s => Some(s.parse::<i32>().context("compression 必須是整數")?),
        }
    };
    Ok(InitAnswers {
        chunk_size,
        compression,
        pack_size,
        estimated_size,
    })
}

fn ask_override(label: &str, default: Option<String>) -> Result<Option<String>> {
    let d = default.unwrap_or_default();
    let v = inquire::Text::new(&format!("{label}（留空沿用模板）："))
        .with_default(&d)
        .prompt()?;
    Ok((!v.trim().is_empty()).then(|| v.trim().to_string()))
}

fn pick_excludes(layout: &Layout, template: &Template) -> Result<Vec<String>> {
    let available = available_exclude_names(layout);
    let defaults: Vec<usize> = available
        .iter()
        .enumerate()
        .filter(|(_, n)| template.default_excludes.contains(n))
        .map(|(i, _)| i)
        .collect();
    let chosen = inquire::MultiSelect::new("要繼承哪幾份排除清單？", available)
        .with_default(&defaults)
        .with_help_message("空白鍵勾選，Enter 確定。之後可以在 job.toml 改。")
        .prompt()?;
    Ok(chosen)
}

/// 撞到既有 job 的備份時間就自動往後推一小時（DESIGN.md §12）。
///
/// 不上鎖的代價是三個 job 同時起跑會互搶上行頻寬，而真正會發生的狀況就是
/// 「連建三個 job、每次都接受預設的 02:00」。
fn pick_backup_time(layout: &Layout) -> Result<TimeOfDay> {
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
    let v = inquire::Text::new("每日備份時間（HH:MM）：")
        .with_default(&suggested.to_string())
        .prompt()?;
    TimeOfDay::parse(v.trim())
}

fn existing_backup_times(layout: &Layout) -> Vec<(TimeOfDay, String)> {
    layout
        .job_names()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|name| {
            let job = Job::load(&layout.job(&name).descriptor()).ok()?;
            Some((job.backup_time(), name))
        })
        .collect()
}

fn pick_maintain_time() -> Result<MaintainAt> {
    let day = inquire::Select::new("每週維護日（forget + prune + check）：", WEEKDAYS.to_vec())
        .prompt()?;
    let time = inquire::Text::new("維護時間（HH:MM）：")
        .with_default("04:00")
        .prompt()?;
    let time = TimeOfDay::parse(time.trim())?;
    Ok(MaintainAt {
        day: day.to_string(),
        time: time.to_string(),
    })
}

fn pick_keep() -> Result<Keep> {
    println!("\n── 保留策略（留空表示不設這一項）──");
    Ok(Keep {
        last: ask_keep("最近幾個快照一律保留", "3")?,
        daily: ask_keep("保留幾天的每日快照", "14")?,
        weekly: ask_keep("保留幾週的每週快照", "8")?,
        monthly: ask_keep("保留幾個月的每月快照", "12")?,
        yearly: ask_keep("保留幾年的每年快照", "5")?,
    })
}

fn ask_keep(label: &str, default: &str) -> Result<Option<i32>> {
    let v = inquire::Text::new(&format!("{label}："))
        .with_default(default)
        .prompt()?;
    match v.trim() {
        "" => Ok(None),
        s => Ok(Some(s.parse::<i32>().context("必須是整數")?)),
    }
}

/// wizard 階段查不到 remote 不是錯誤 —— 使用者可能還沒跑過 `rclone config`。
fn rclone_remotes() -> Vec<String> {
    super::rclone_remotes(None).unwrap_or_default()
}
