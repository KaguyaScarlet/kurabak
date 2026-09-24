//! 動詞分派（DESIGN.md §8）。

use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};

use rustic_helper::paths::Layout;
use rustic_helper::schedule::LogonType;
use rustic_helper::verbs::{self, doctor, manage, new, portable, run};

#[derive(Parser)]
#[command(
    name = "rustic-helper",
    version,
    about = "圍繞 rustic 自己的 profile 運作的備份工作管理工具",
    long_about = "每個 job 是一份 rustic profile（直接編輯）加一份 helper.toml（排程與 init 參數）。\n\
                  查詢快照等操作直接用 rustic -P <job>。設計決策記在 DESIGN.md。"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// 互動 wizard：從模板建立 rustic profile 與 helper.toml（不動遠端）
    New {
        #[arg(long)]
        job: Option<String>,
        /// 模板名稱（gdrive-media、gdrive-general、local、default），省略則在 wizard 裡選
        #[arg(long)]
        template: Option<String>,
    },
    /// 建立 repository（chunk／pack／compression 只能在這一步決定）
    Init {
        #[arg(long)]
        job: Option<String>,
    },
    /// 首次全量上傳，帶重試迴圈
    Seed {
        #[arg(long)]
        job: Option<String>,
        /// 重試上限
        #[arg(long, default_value_t = 20)]
        max_attempts: u32,
    },
    /// 增量備份（排程用）
    Backup {
        #[arg(long)]
        job: Option<String>,
        /// 只列出會做什麼，不真的備份
        #[arg(long)]
        dry_run: bool,
    },
    /// forget + prune + check
    Maintain {
        #[arg(long)]
        job: Option<String>,
    },
    /// 還原演練：取回幾個檔案並逐檔比對 SHA256
    Verify {
        #[arg(long)]
        job: Option<String>,
        /// 要比對幾個檔案
        #[arg(long, default_value_t = 5)]
        files: usize,
    },
    /// 註冊排程
    Schedule {
        #[arg(long)]
        job: Option<String>,
        /// 工作以什麼身分登入：interactive（預設）或 s4u
        #[arg(long, default_value = "interactive")]
        logon: String,
    },
    /// 移除排程
    Unschedule {
        #[arg(long)]
        job: Option<String>,
    },
    /// 列出所有 job 及其最近狀態
    List,
    /// 檢查所有 job：label、密碼檔、repository、排除清單、來源、remote、rustic 是否接受 profile
    Doctor {
        /// 省略時檢查所有 job
        #[arg(long)]
        job: Option<String>,
    },
    /// 加密打包離線保存必要的檔案
    Export {
        #[arg(long)]
        job: Option<String>,
        /// 寫到哪個目錄。不可以是這個 job 備份的目的地本身。
        #[arg(long)]
        to: PathBuf,
    },
    /// 從加密備份包還原一個 job
    Import {
        #[arg(long)]
        from: PathBuf,
    },
    /// 移除 job（含設定檔與排程，不動遠端資料）
    Remove {
        #[arg(long)]
        job: Option<String>,
        #[arg(long)]
        yes: bool,
    },
    /// 鎖定 jobs 目錄的 ACL（裡面有 repo 密碼）
    LockAcl,
}

fn main() {
    if let Err(e) = real_main() {
        eprintln!("\n✘ {e:#}");
        std::process::exit(1);
    }
}

fn real_main() -> Result<()> {
    let cli = Cli::parse();
    let layout = Layout::discover()?;

    match cli.command {
        Command::New { job, template } => new::new(&layout, job.as_deref(), template.as_deref()),
        Command::Init { job } => {
            let name = verbs::resolve_name(&layout, job.as_deref())?;
            run::init(&layout, &name)
        }
        Command::Seed { job, max_attempts } => {
            let name = verbs::resolve_name(&layout, job.as_deref())?;
            run::seed(&layout, &name, max_attempts)
        }
        Command::Backup { job, dry_run } => {
            let name = verbs::resolve_name(&layout, job.as_deref())?;
            run::backup(&layout, &name, dry_run)
        }
        Command::Maintain { job } => {
            let name = verbs::resolve_name(&layout, job.as_deref())?;
            run::maintain(&layout, &name)
        }
        Command::Verify { job, files } => {
            let name = verbs::resolve_name(&layout, job.as_deref())?;
            run::verify(&layout, &name, files)
        }
        Command::Schedule { job, logon } => {
            let name = verbs::resolve_name(&layout, job.as_deref())?;
            manage::schedule_job(&layout, &name, LogonType::parse(&logon)?)
        }
        Command::Unschedule { job } => {
            let name = verbs::resolve_name(&layout, job.as_deref())?;
            manage::unschedule_job(&layout, &name)
        }
        Command::List => manage::list(&layout),
        Command::Doctor { job } => doctor::doctor(&layout, job.as_deref()),
        Command::Export { job, to } => {
            let name = verbs::resolve_name(&layout, job.as_deref())?;
            portable::export(&layout, &name, &to)
        }
        Command::Import { from } => portable::import(&layout, &from),
        Command::Remove { job, yes } => {
            let name = verbs::resolve_name(&layout, job.as_deref())?;
            run::remove(&layout, &name, yes)
        }
        Command::LockAcl => manage::lock_acl(&layout),
    }
}
