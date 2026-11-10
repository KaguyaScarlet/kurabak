pub mod actions;
pub mod error_panel;
pub mod home;
pub mod ops;
pub mod restore;

use std::path::Path;

/// Shell 目前顯示的畫面。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Screen {
    Overview,
    Job(String),
    #[expect(dead_code, reason = "任務頁尚未接上；接上後此屬性會報錯，應一併移除")]
    Tasks {
        job: Option<String>,
        select: Option<String>,
        back: Back,
    },
    Restore(String),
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
