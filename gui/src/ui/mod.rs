pub mod actions;
pub mod checks;
#[cfg(target_os = "macos")]
pub mod disk_access;
pub mod error_panel;
pub mod export;
pub mod grid;
pub mod import;
pub mod job;
pub mod log_view;
#[cfg(target_os = "macos")]
pub mod notify_permission;
pub mod ops;
pub mod overview;
pub mod restore;
pub mod roof;
pub mod rustic_check;
pub mod schedule_editor;
pub mod scheduler;
pub mod seal;
pub mod settings;
pub mod tasks;
pub mod tool_paths;
pub mod updater;
pub mod wizard;

use std::path::Path;
use std::time::Duration;

use gpui_kit::*;

/// 淡入並由下往上微移。動畫以 `id` 記錄：同一個 `id` 只播一次，換了 `id` 才重播。
pub fn fade_in(id: impl Into<ElementId>, child: impl IntoElement) -> impl IntoElement {
    div().size_full().relative().child(child).with_animation(
        id,
        Animation::new(FADE_IN).with_easing(|t| 1. - (1. - t) * (1. - t)),
        |el, t| el.opacity(t).top(rems(FADE_RISE * (1. - t))),
    )
}

/// 以同一 `key` 呼叫 [`hover_fade`] 的元件目前是否被滑鼠移入。
pub fn hovered(key: &SharedString, window: &mut Window, cx: &mut App) -> bool {
    *hover_state(key, window, cx).read(cx)
}

fn hover_state(key: &SharedString, window: &mut Window, cx: &mut App) -> Entity<bool> {
    let id = ElementId::Name(format!("{key}-hovered").into());
    window.use_keyed_state(id, cx, |_, _| false)
}

/// 滑鼠移入時底色淡入成 `color`，移出時淡出。`key` 在同一個 view 內不得重複。
/// 必須在 render 期間呼叫（用到 `use_keyed_state`）。
pub fn hover_fade(
    el: Stateful<Div>,
    key: impl Into<SharedString>,
    color: Hsla,
    window: &mut Window,
    cx: &mut App,
) -> Stateful<Div> {
    let key: SharedString = key.into();
    let hovered = hover_state(&key, window, cx);
    let target = if *hovered.read(cx) {
        color
    } else {
        color.opacity(0.)
    };
    let bg = gpui_kit::base::transition(
        ElementId::Name(format!("{key}-bg").into()),
        target,
        gpui_kit::base::Transition::new(HOVER_FADE),
        window,
        cx,
    );
    el.bg(bg).on_hover(move |h, _, cx| {
        hovered.update(cx, |v, cx| {
            *v = *h;
            cx.notify();
        })
    })
}

const HOVER_FADE: Duration = Duration::from_millis(150);
const FADE_IN: Duration = Duration::from_millis(300);
/// 起始位置往下偏移的距離（rem）
const FADE_RISE: f32 = 1.5;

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
    let mut child = kurabak_core::process::command(opener).arg(path).spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}
