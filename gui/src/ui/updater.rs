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
    /// 已替換 exe 或已終止作業，但無法啟動新的行程；只能由使用者重新啟動。
    RestartRequired(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FooterAction {
    Update,
    Retry,
}

/// 誰發起最近一次檢查：決定結果顯示在頁腳還是設定頁，以及是否一律浮出卡片。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Trigger {
    /// 啟動時與定時檢查
    Auto,
    /// 頁腳「重試」
    Retry,
    /// 設定頁「檢查更新」
    Settings,
}

pub struct Updater {
    pub status: Status,
    /// 右下角卡片是否顯示；只在 [`Status::Available`] 時有效。
    pub card: bool,
    pub trigger: Trigger,
    _loop: Task<()>,
}

impl Updater {
    /// 立即檢查一次，之後每 [`CHECK_EVERY`] 一次。
    pub fn new(cx: &mut Context<Self>) -> Self {
        let r#loop = cx.spawn(async move |this, cx| {
            loop {
                if this.update(cx, |t, cx| t.check(Trigger::Auto, cx)).is_err() {
                    break;
                }
                cx.background_executor().timer(CHECK_EVERY).await;
            }
        });
        Self {
            status: Status::Idle,
            card: false,
            trigger: Trigger::Auto,
            _loop: r#loop,
        }
    }

    /// 檢查中或下載中時不重複檢查。手動檢查（設定頁、頁腳「重試」）發現新版一律浮出卡片。
    pub fn check(&mut self, trigger: Trigger, cx: &mut Context<Self>) {
        if matches!(
            self.status,
            Status::Checking | Status::Downloading { .. } | Status::RestartRequired(_)
        ) {
            return;
        }
        let manual = trigger != Trigger::Auto;
        self.trigger = trigger;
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

    /// 頁腳「更新」與卡片「立即更新」：下載並驗證新版，有作業或還原時詢問，終止後替換 exe 並重新啟動。
    /// 詢問放在驗證完成之後：還原不經 `OpsState`，凍結擋不住下載期間才開始的還原。
    pub fn start_update(&mut self, cx: &mut Context<Self>) {
        let release = match &self.status {
            Status::Available(r) | Status::UpdateFailed { release: r, .. } => r.clone(),
            _ => return,
        };
        self.card = false;
        if cfg!(not(windows)) {
            self.status = Status::UpdateFailed {
                release,
                reason: "此平台不支援自動更新".into(),
            };
            cx.notify();
            return;
        }
        let exe = match std::env::current_exe() {
            Ok(p) => p,
            Err(e) => return self.fail(release, format!("無法取得執行檔路徑：{e}"), None, cx),
        };
        let tmp = exe.with_file_name(format!("{}.download", update::EXE_ASSET));
        applog::line(&format!("更新：開始下載 v{}", release.version));
        set_frozen(true, cx);
        self.status = Status::Downloading {
            version: release.version.clone(),
            percent: None,
        };
        cx.notify();

        let (tx, rx) = smol::channel::unbounded::<u8>();
        cx.spawn(async move |this, cx| {
            while let Ok(p) = rx.recv().await {
                let res = this.update(cx, |t, cx| {
                    if let Status::Downloading { percent, .. } = &mut t.status {
                        *percent = Some(p);
                        cx.notify();
                    }
                });
                if res.is_err() {
                    break;
                }
            }
        })
        .detach();

        // 不綁在視窗上：使用者可能在下載期間關掉主視窗，綁在視窗上的 task 之後無法結束程式。
        cx.spawn(async move |this, cx| {
            let (exe_url, sha_url, dest) = (
                release.exe_url.clone(),
                release.sha256_url.clone(),
                tmp.clone(),
            );
            let fetched = cx
                .background_spawn(async move {
                    let sha = update::fetch_text(&sha_url)?;
                    let mut last = None;
                    update::download(&exe_url, &dest, |done, total| {
                        if let Some(t) = total.filter(|t| *t > 0) {
                            let p = (done.saturating_mul(100) / t).min(100) as u8;
                            if last != Some(p) {
                                last = Some(p);
                                tx.try_send(p).ok();
                            }
                        }
                    })?;
                    update::verify_sha256(&dest, &sha)
                })
                .await;
            if let Err(e) = fetched {
                this.update(cx, |t, cx| {
                    t.fail(release, format!("{e:#}"), Some(&tmp), cx)
                })
                .ok();
                return;
            }

            let message = this
                .update(cx, |_, cx| {
                    let running = cx.global::<AppState>().ops.read(cx).running_list();
                    confirm_message(&running, app::restoring(cx))
                })
                .ok()
                .flatten();
            let mut killed = false;
            if let Some(message) = message {
                applog::line("更新：有作業正在執行，詢問是否終止");
                let answer =
                    cx.update(|cx| app::confirm_in_main(&message, &["終止並更新", "取消"], cx));
                let confirmed = match answer {
                    Some(a) => a.await,
                    None => {
                        applog::line("更新：無法開啟主視窗詢問，不更新");
                        false
                    }
                };
                if !confirmed {
                    applog::line("更新：使用者取消");
                    std::fs::remove_file(&tmp).ok();
                    this.update(cx, |t, cx| {
                        set_frozen(false, cx);
                        t.status = Status::Available(release);
                        cx.notify();
                    })
                    .ok();
                    return;
                }
                applog::line("更新：使用者確認，中止所有 rustic 子行程");
                kurabak_core::process::kill_all();
                killed = true;
                let step = Duration::from_millis(100);
                let mut waited = Duration::ZERO;
                while waited < app::ABORT_WAIT && cx.update(|cx| app::busy(cx)) {
                    cx.background_executor().timer(step).await;
                    waited += step;
                }
            }

            let (src, dst) = (tmp.clone(), exe.clone());
            let (replaced, kept) = cx
                .background_spawn(async move {
                    let replaced = self_replace::self_replace(&src);
                    (replaced, update::ensure_exe(&dst, &src))
                })
                .await;
            if let Err(e) = &kept {
                applog::line(&format!("更新：替換後整理執行檔失敗：{e}"));
            }
            let replace_error = replaced.err().map(|e| format!("無法替換執行檔：{e}"));
            if let Some(e) = &replace_error {
                applog::line(&format!("更新：{e}"));
            }
            if !update::must_restart(replace_error.is_none(), killed) {
                let reason = replace_error.unwrap_or_default();
                this.update(cx, |t, cx| t.fail(release, reason, None, cx))
                    .ok();
                return;
            }
            // 替換失敗但已終止作業時也要重新啟動：kill_all 後本行程無法再啟動 rustic。
            match std::process::Command::new(&exe)
                .arg(crate::UPDATED_ARG)
                .spawn()
            {
                Ok(_) => {
                    applog::line(&match &replace_error {
                        None => format!("更新：已替換為 v{}，重新啟動", release.version),
                        Some(_) => "更新：替換失敗，但作業已終止，重新啟動".to_string(),
                    });
                    cx.update(|cx| cx.quit());
                }
                Err(e) => {
                    applog::line(&format!("更新：無法重新啟動：{e}"));
                    this.update(cx, |t, cx| {
                        // 已終止作業時維持凍結：本行程已無法啟動 rustic，作業只會失敗且不發通知。
                        if !killed {
                            set_frozen(false, cx);
                        }
                        t.status = Status::RestartRequired(format!("無法啟動新的程式：{e}"));
                        cx.notify();
                    })
                    .ok();
                }
            }
        })
        .detach();
    }

    /// 更新失敗：保留舊版繼續執行，解除凍結，暫存檔刪除。已終止的作業不重跑，由排程補上。
    fn fail(
        &mut self,
        release: Release,
        reason: String,
        tmp: Option<&std::path::Path>,
        cx: &mut Context<Self>,
    ) {
        if let Some(tmp) = tmp {
            std::fs::remove_file(tmp).ok();
        }
        applog::line(&format!("更新失敗：{reason}"));
        set_frozen(false, cx);
        self.status = Status::UpdateFailed { release, reason };
        cx.notify();
    }
}

fn set_frozen(frozen: bool, cx: &mut App) {
    let ops = cx.global::<AppState>().ops.clone();
    ops.update(cx, |o, cx| o.set_frozen(frozen, cx));
}

/// 更新前的詢問內容；沒有作業也沒有還原時不必詢問。
pub fn confirm_message(running: &[(String, &str)], restoring: bool) -> Option<String> {
    if running.is_empty() && !restoring {
        return None;
    }
    let mut lines: Vec<String> = running
        .iter()
        .map(|(job, kind)| format!("「{job}」正在{kind}。"))
        .collect();
    if restoring {
        lines.push("還原正在進行。".into());
    }
    lines.push("更新需要重新啟動，將中止上述任務的執行。".into());
    Some(lines.join("\n"))
}

/// 頁腳右側的文字與按鈕；None 表示不顯示。已是最新版本時不顯示；
/// 設定頁發起的檢查，其檢查中與失敗的結果顯示在設定頁（[`settings_text`]），不顯示在頁腳。
pub fn footer_text(status: &Status, trigger: Trigger) -> Option<(String, Option<FooterAction>)> {
    let from_settings = trigger == Trigger::Settings;
    Some(match status {
        Status::Idle | Status::UpToDate => return None,
        Status::Checking if from_settings => return None,
        Status::CheckFailed(_) if from_settings => return None,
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
        Status::RestartRequired(reason) => (format!("請重新啟動 Kurabak：{reason}"), None),
    })
}

/// 設定頁「檢查更新」旁的結果文字與是否為警告；只有設定頁發起的檢查才顯示。
pub fn settings_text(status: &Status, trigger: Trigger) -> Option<(String, bool)> {
    if trigger != Trigger::Settings {
        return None;
    }
    match status {
        Status::Checking => Some(("正在檢查更新…".into(), false)),
        Status::UpToDate => Some(("已是最新版本".into(), false)),
        Status::CheckFailed(e) => Some((format!("無法檢查更新：{e}"), true)),
        Status::Available(r) => Some((format!("有新版本 v{}", r.version), false)),
        _ => None,
    }
}

/// 頁腳狀態標籤的色調。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tone {
    /// 有新版本
    New,
    /// 檢查中、下載中
    Progress,
    /// 檢查失敗：程式照常運作，稍後可重試
    Warning,
    /// 更新失敗、需要重新啟動
    Danger,
}

/// 頁腳狀態標籤的色調與圖示。
pub fn tone(status: &Status) -> (Tone, &'static str) {
    match status {
        Status::Available(_) => (Tone::New, "●"),
        Status::CheckFailed(_) => (Tone::Warning, "!"),
        Status::UpdateFailed { .. } | Status::RestartRequired(_) => (Tone::Danger, "⚠"),
        Status::Idle | Status::UpToDate | Status::Checking | Status::Downloading { .. } => {
            (Tone::Progress, "⟳")
        }
    }
}

/// 實心按鈕。不用 gpui-component 的 `Button`：它的自訂樣式只用兩成的顏色當底色
/// （gpui-component 0.11.0 `src/button/button.rs` 的 `bg_color`），而 `primary` 在預設主題是黑色。
fn solid_button(
    id: &'static str,
    label: &'static str,
    color: Hsla,
    radius: Pixels,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex_shrink_0()
        .rounded(radius)
        .bg(color)
        .text_color(gpui_kit::white())
        .cursor_pointer()
        .hover(move |s| s.bg(color.opacity(0.85)))
        .active(move |s| s.bg(color.opacity(0.7)))
        .child(label)
}

/// 頁腳高度；卡片疊在它上方。
const FOOTER_HEIGHT: f32 = 2.;

/// 所有畫面底部的頁腳：左側版本號，右側以帶色標籤顯示更新狀態。
pub fn render_footer(cx: &mut App) -> AnyElement {
    let updater = cx.global::<AppState>().updater.clone();
    let status = updater.read(cx).status.clone();
    let shown = footer_text(&status, updater.read(cx).trigger);
    let (kind, icon) = tone(&status);
    // 預設主題的 primary 是黑色，不夠顯眼，改用色相欄位。
    let color = match kind {
        Tone::New => cx.theme().blue,
        Tone::Progress => cx.theme().cyan,
        Tone::Warning => cx.theme().yellow,
        Tone::Danger => cx.theme().red,
    };
    let theme = cx.theme();
    let radius = theme.radius;
    let solid =
        move |id: &'static str, label: &'static str| solid_button(id, label, color, radius).px_2();
    let badge = shown.map(|(text, action)| {
        h_flex()
            .min_w_0()
            .gap_1p5()
            .items_center()
            .pl_2()
            .when(action.is_some(), |el| el.pr(px(2.)))
            .when(action.is_none(), |el| el.pr_2())
            .py(px(2.))
            .rounded(theme.radius)
            .border_1()
            .border_color(color.opacity(0.5))
            .bg(color.opacity(0.15))
            .text_color(color)
            .font_weight(FontWeight::MEDIUM)
            .child(div().flex_shrink_0().child(icon))
            .child(div().truncate().child(text))
            .when_some(action, |el, action| {
                let updater = updater.clone();
                el.child(match action {
                    FooterAction::Update => solid("footer-update", "更新")
                        .on_click(move |_, _, cx| updater.update(cx, |u, cx| u.start_update(cx))),
                    FooterAction::Retry => {
                        solid("footer-retry", "重試").on_click(move |_, _, cx| {
                            updater.update(cx, |u, cx| u.check(Trigger::Retry, cx))
                        })
                    }
                })
            })
    });
    h_flex()
        .flex_shrink_0()
        .h(rems(FOOTER_HEIGHT))
        .px_3()
        .gap_2()
        .items_center()
        .border_t_1()
        .border_color(theme.border)
        .bg(theme.background)
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(
            div()
                .flex_shrink_0()
                .child(format!("Kurabak v{}", update::current())),
        )
        .child(div().flex_1())
        .children(badge)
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
    // 與頁腳「有新版本」標籤同色
    let accent = cx.theme().blue;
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
                    solid_button("card-update", "立即更新", accent, cx.theme().radius)
                        .h_6()
                        .px_3()
                        .flex()
                        .items_center()
                        .on_click(move |_, _, cx| now.update(cx, |u, cx| u.start_update(cx))),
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

    /// 失敗代表更新會在未詢問的情況下終止作業或還原，或詢問時看不出哪些作業將被終止。
    #[::core::prelude::v1::test]
    fn confirm_message_lists_ops_and_restore() {
        assert_eq!(confirm_message(&[], false), None);
        let m = confirm_message(&[("d-drive".into(), "備份")], false).unwrap();
        assert!(m.contains("「d-drive」正在備份。"), "{m}");
        assert!(
            m.contains("更新需要重新啟動，將中止上述任務的執行。"),
            "{m}"
        );
        let m = confirm_message(&[], true).unwrap();
        assert!(m.contains("還原正在進行。"), "{m}");
    }

    /// 失敗代表頁腳文字與設計不符、該出現「更新」「重試」按鈕的狀態沒有按鈕，
    /// 或平常（已是最新版本）頁腳右側仍持續顯示文字。
    #[::core::prelude::v1::test]
    fn footer_text_for_each_status() {
        let t = |s: Status| footer_text(&s, Trigger::Auto);
        let some = |s: &str, a| Some((s.to_string(), a));
        assert_eq!(t(Status::Idle), None);
        assert_eq!(t(Status::UpToDate), None);
        assert_eq!(t(Status::Checking), some("正在檢查更新…", None));
        assert_eq!(
            t(Status::Available(rel("0.3.0"))),
            some("有新版本 v0.3.0", Some(FooterAction::Update))
        );
        assert_eq!(
            t(Status::Downloading {
                version: "0.3.0".parse().unwrap(),
                percent: Some(42)
            }),
            some("正在下載 v0.3.0… 42%", None)
        );
        assert_eq!(
            t(Status::Downloading {
                version: "0.3.0".parse().unwrap(),
                percent: None
            }),
            some("正在下載 v0.3.0…", None)
        );
        assert_eq!(
            t(Status::CheckFailed("連線逾時".into())),
            some("無法檢查更新：連線逾時", Some(FooterAction::Retry))
        );
        assert_eq!(
            t(Status::UpdateFailed {
                release: rel("0.3.0"),
                reason: "檔案驗證不符".into()
            }),
            some("更新失敗：檔案驗證不符", Some(FooterAction::Update))
        );
        // 已替換或已終止作業後無法重新啟動：不得再給「更新」按鈕（會再下載、再替換一次）
        assert_eq!(
            t(Status::RestartRequired("無法啟動新版".into())),
            some("請重新啟動 Kurabak：無法啟動新版", None)
        );
    }

    /// 失敗代表頁腳各狀態不易區分：有新版、進行中、檢查失敗、更新失敗用了同一種顏色或圖示。
    #[::core::prelude::v1::test]
    fn footer_tone_differs_per_kind() {
        let downloading = Status::Downloading {
            version: "0.3.0".parse().unwrap(),
            percent: None,
        };
        let failed = Status::UpdateFailed {
            release: rel("0.3.0"),
            reason: String::new(),
        };
        assert_eq!(tone(&Status::Available(rel("0.3.0"))), (Tone::New, "●"));
        assert_eq!(tone(&Status::Checking), (Tone::Progress, "⟳"));
        assert_eq!(tone(&downloading), (Tone::Progress, "⟳"));
        assert_eq!(
            tone(&Status::CheckFailed(String::new())),
            (Tone::Warning, "!")
        );
        assert_eq!(tone(&failed), (Tone::Danger, "⚠"));
        assert_eq!(
            tone(&Status::RestartRequired(String::new())),
            (Tone::Danger, "⚠")
        );
    }

    /// 失敗代表設定頁按「檢查更新」時，檢查中、已是最新版本或失敗的結果跑到頁腳，
    /// 而不是顯示在按鈕旁；或發現新版時頁腳沒有「更新」按鈕。
    #[::core::prelude::v1::test]
    fn settings_check_reports_beside_button_not_footer() {
        let s = Trigger::Settings;
        assert_eq!(footer_text(&Status::Checking, s), None);
        assert_eq!(footer_text(&Status::UpToDate, s), None);
        assert_eq!(footer_text(&Status::CheckFailed("逾時".into()), s), None);
        assert_eq!(
            footer_text(&Status::Available(rel("0.3.0")), s),
            Some(("有新版本 v0.3.0".to_string(), Some(FooterAction::Update)))
        );

        assert_eq!(
            settings_text(&Status::Checking, s),
            Some(("正在檢查更新…".to_string(), false))
        );
        assert_eq!(
            settings_text(&Status::UpToDate, s),
            Some(("已是最新版本".to_string(), false))
        );
        assert_eq!(
            settings_text(&Status::CheckFailed("逾時".into()), s),
            Some(("無法檢查更新：逾時".to_string(), true))
        );
        assert_eq!(
            settings_text(&Status::Available(rel("0.3.0")), s),
            Some(("有新版本 v0.3.0".to_string(), false))
        );
        // 自動檢查或頁腳「重試」的結果不顯示在設定頁
        assert_eq!(settings_text(&Status::UpToDate, Trigger::Auto), None);
        assert_eq!(settings_text(&Status::UpToDate, Trigger::Retry), None);
    }
}
