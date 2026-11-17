pub mod actions;
pub mod checks;
pub mod error_panel;
pub mod export;
pub mod grid;
pub mod import;
pub mod job;
pub mod log_view;
pub mod ops;
pub mod overview;
pub mod restore;
pub mod schedule_editor;
pub mod scheduler;
pub mod settings;
pub mod tasks;
pub mod wizard;

use std::path::Path;

/// Shell 目前顯示的畫面。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Screen {
    Overview,
    Job(String),
    Tasks {
        job: Option<String>,
        select: Option<String>,
        back: Back,
    },
    Restore(String),
    /// 離線保存（建立備份包）。從新增 job 精靈開啟時返回精靈，否則返回 job 頁
    Export(String),
    Settings,
    /// 新增 job 精靈
    NewJob,
    /// 從備份包匯入 job
    Import,
}

/// 返回鍵回到的畫面。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Back {
    Overview,
    Job(String),
}

impl Back {
    pub fn screen(&self) -> Screen {
        match self {
            Back::Overview => Screen::Overview,
            Back::Job(j) => Screen::Job(j.clone()),
        }
    }
}

/// 各畫面 emit，由 Shell 切換畫面。
#[derive(Debug, Clone, PartialEq)]
pub enum NavEvent {
    Go(Screen),
}

/// 用系統檔案管理員打開資料夾或檔案。
pub fn open_path(path: &Path) -> std::io::Result<()> {
    let opener = if cfg!(windows) { "explorer" } else { "open" };
    let mut child = rustic_helper::process::command(opener).arg(path).spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}
