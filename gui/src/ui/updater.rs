//! 檢查更新與執行更新的狀態；頁腳與右下角卡片（設計 2026-11-30-self-update §5–§7）。

use std::time::Duration;

use gpui_kit::component::button::*;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::app::{self, AppState};
use crate::applog;
use crate::update::{self, Release};

pub const CHECK_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    /// 啟動後尚未檢查完成。
    Idle,
    Checking,
    UpToDate,
    Available(Release),
    Downloading {
        version: semver::Version,
        percent: Option<u8>,
    },
    CheckFailed(String),
    /// 下載、驗證或替換失敗；仍可再按「更新」重試。
    UpdateFailed {
        release: Release,
        reason: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FooterAction {
    Update,
    Retry,
}

pub struct Updater {
    pub status: Status,
    /// 右下角卡片是否顯示；只在 [`Status::Available`] 時有效。
    pub card: bool,
    _loop: Task<()>,
}

impl Updater {
    /// 立即檢查一次，之後每 [`CHECK_EVERY`] 一次。
    pub fn new(cx: &mut Context<Self>) -> Self {
        let r#loop = cx.spawn(async move |this, cx| {
            loop {
                if this.update(cx, |t, cx| t.check(false, cx)).is_err() {
                    break;
                }
                cx.background_executor().timer(CHECK_EVERY).await;
            }
        });
        Self {
            status: Status::Idle,
            card: false,
            _loop: r#loop,
        }
    }

    /// 檢查中或下載中時不重複檢查。`manual`：設定頁或頁腳「重試」，發現新版一律浮出卡片。
    pub fn check(&mut self, manual: bool, cx: &mut Context<Self>) {
        if matches!(self.status, Status::Checking | Status::Downloading { .. }) {
            return;
        }
        self.status = Status::Checking;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_spawn(async { update::fetch_latest(update::API) })
                .await;
            this.update(cx, |t, cx| t.apply_check(res, manual, cx)).ok();
        })
        .detach();
    }

    fn apply_check(&mut self, res: anyhow::Result<Release>, manual: bool, cx: &mut Context<Self>) {
        match res {
            Ok(r) if update::is_newer(&update::current(), &r) => {
                let dismissed = cx
                    .try_global::<AppState>()
                    .and_then(|s| s.settings.dismissed_update.clone());
                self.card = update::should_pop(&r.version, dismissed.as_deref(), manual);
                applog::line(&format!("檢查更新：有新版本 v{}", r.version));
                self.status = Status::Available(r);
            }
            Ok(_) => {
                self.card = false;
                self.status = Status::UpToDate;
            }
            Err(e) => {
                let msg = format!("{e:#}");
                applog::line(&format!("檢查更新失敗：{msg}"));
                self.card = false;
                self.status = Status::CheckFailed(msg);
            }
        }
        cx.notify();
    }

    /// 卡片「稍後」：同一版之後的定時檢查不再浮出卡片，頁腳仍提示。
    pub fn dismiss(&mut self, cx: &mut Context<Self>) {
        self.card = false;
        if let Status::Available(r) = &self.status {
            app::set_dismissed_update(r.version.to_string(), cx);
        }
        cx.notify();
    }

    pub fn start_update(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        applog::line("尚未實作更新");
    }
}

pub fn footer_text(status: &Status) -> (String, Option<FooterAction>) {
    match status {
        Status::Idle | Status::UpToDate => ("已是最新版本".into(), None),
        Status::Checking => ("正在檢查更新…".into(), None),
        Status::Available(r) => (
            format!("有新版本 v{}", r.version),
            Some(FooterAction::Update),
        ),
        Status::Downloading { version, percent } => (
            match percent {
                Some(p) => format!("正在下載 v{version}… {p}%"),
                None => format!("正在下載 v{version}…"),
            },
            None,
        ),
        Status::CheckFailed(e) => (format!("無法檢查更新：{e}"), Some(FooterAction::Retry)),
        Status::UpdateFailed { reason, .. } => {
            (format!("更新失敗：{reason}"), Some(FooterAction::Update))
        }
    }
}

/// 頁腳高度；卡片疊在它上方。
const FOOTER_HEIGHT: f32 = 2.;

/// 所有畫面底部的頁腳：左側版本號，右側更新狀態。
pub fn render_footer(cx: &mut App) -> AnyElement {
    let updater = cx.global::<AppState>().updater.clone();
    let (text, action) = footer_text(&updater.read(cx).status);
    let failed = matches!(
        updater.read(cx).status,
        Status::CheckFailed(_) | Status::UpdateFailed { .. }
    );
    let has_new = matches!(updater.read(cx).status, Status::Available(_));
    h_flex()
        .flex_shrink_0()
        .h(rems(FOOTER_HEIGHT))
        .px_3()
        .gap_2()
        .items_center()
        .border_t_1()
        .border_color(cx.theme().border)
        .bg(cx.theme().background)
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(format!("Kurabak v{}", update::current()))
        .child(div().flex_1())
        .when(has_new, |el| {
            el.child(div().size(px(7.)).rounded_full().bg(cx.theme().primary))
        })
        .child(
            div()
                .when(failed, |d| d.text_color(cx.theme().warning))
                .truncate()
                .child(text),
        )
        .when_some(action, |el, action| {
            let updater = updater.clone();
            el.child(match action {
                FooterAction::Update => Button::new("footer-update")
                    .xsmall()
                    .primary()
                    .label("更新")
                    .on_click(move |_, window, cx| {
                        updater.update(cx, |u, cx| u.start_update(window, cx))
                    }),
                FooterAction::Retry => Button::new("footer-retry")
                    .xsmall()
                    .label("重試")
                    .on_click(move |_, _, cx| updater.update(cx, |u, cx| u.check(true, cx))),
            })
        })
        .into_any_element()
}

/// 右下角卡片：有新版且未按「稍後」時顯示。
pub fn render_card(cx: &mut App) -> Option<AnyElement> {
    let updater = cx.global::<AppState>().updater.clone();
    let u = updater.read(cx);
    let Status::Available(release) = &u.status else {
        return None;
    };
    if !u.card {
        return None;
    }
    let release = release.clone();
    let (later, now) = (updater.clone(), updater.clone());
    let html_url = release.html_url.clone();
    let card = v_flex()
        .absolute()
        .right_3()
        .bottom(rems(FOOTER_HEIGHT + 0.75))
        .w(rems(20.))
        .p_3()
        .gap_2()
        .rounded(cx.theme().radius)
        .border_1()
        .border_color(cx.theme().border)
        .bg(cx.theme().popover)
        .shadow_lg()
        .text_sm()
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child(format!("發現新版本 v{}", release.version)),
        )
        .child(div().text_color(cx.theme().muted_foreground).child(format!(
            "目前版本 v{}。更新後將自動重新啟動。",
            update::current()
        )))
        .child(
            h_flex()
                .gap_2()
                .justify_end()
                .child(
                    Button::new("card-notes")
                        .small()
                        .label("版本說明")
                        .on_click(move |_, _, cx| cx.open_url(&html_url)),
                )
                .child(
                    Button::new("card-later")
                        .small()
                        .label("稍後")
                        .on_click(move |_, _, cx| later.update(cx, |u, cx| u.dismiss(cx))),
                )
                .child(
                    Button::new("card-update")
                        .small()
                        .primary()
                        .label("立即更新")
                        .on_click(move |_, window, cx| {
                            now.update(cx, |u, cx| u.start_update(window, cx))
                        }),
                ),
        )
        .with_animation(
            "update-card",
            Animation::new(Duration::from_millis(200)),
            |el, t| el.opacity(t),
        );
    Some(card.into_any_element())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rel(v: &str) -> Release {
        Release {
            version: v.parse().unwrap(),
            html_url: String::new(),
            exe_url: String::new(),
            sha256_url: String::new(),
        }
    }

    /// 失敗代表頁腳文字與設計不符，或該出現「更新」「重試」按鈕的狀態沒有按鈕。
    #[::core::prelude::v1::test]
    fn footer_text_for_each_status() {
        let t = |s: Status| footer_text(&s);
        assert_eq!(t(Status::Idle), ("已是最新版本".to_string(), None));
        assert_eq!(t(Status::UpToDate), ("已是最新版本".to_string(), None));
        assert_eq!(t(Status::Checking), ("正在檢查更新…".to_string(), None));
        assert_eq!(
            t(Status::Available(rel("0.3.0"))),
            ("有新版本 v0.3.0".to_string(), Some(FooterAction::Update))
        );
        assert_eq!(
            t(Status::Downloading {
                version: "0.3.0".parse().unwrap(),
                percent: Some(42)
            }),
            ("正在下載 v0.3.0… 42%".to_string(), None)
        );
        assert_eq!(
            t(Status::Downloading {
                version: "0.3.0".parse().unwrap(),
                percent: None
            }),
            ("正在下載 v0.3.0…".to_string(), None)
        );
        assert_eq!(
            t(Status::CheckFailed("連線逾時".into())),
            (
                "無法檢查更新：連線逾時".to_string(),
                Some(FooterAction::Retry)
            )
        );
        assert_eq!(
            t(Status::UpdateFailed {
                release: rel("0.3.0"),
                reason: "檔案驗證不符".into()
            }),
            (
                "更新失敗：檔案驗證不符".to_string(),
                Some(FooterAction::Update)
            )
        );
    }
}
