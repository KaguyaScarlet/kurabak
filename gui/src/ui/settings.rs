//! 設定畫面：登入時啟動、深色模式、Telegram 通知、檢查更新、rustic 版本。

use gpui_kit::component::button::*;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::app::{self, AppState};
#[cfg(target_os = "macos")]
use crate::notify::permission::{self, Permission};
use crate::notify::telegram;
use crate::settings::Telegram;
use crate::ui::rustic_check::{home_warning, installed_text, latest_text};
use crate::ui::tool_paths::ToolPathsView;
use crate::ui::updater::{
    SETTINGS_UPDATE_LABEL, Status, Trigger, UPDATE_HINT, settings_text, solid_button,
};
use crate::ui::{NavEvent, Screen};
use crate::update;

impl EventEmitter<NavEvent> for SettingsView {}

pub struct SettingsView {
    /// 這次切換開關失敗的原因
    error: Option<String>,
    tg_token: Entity<InputState>,
    tg_chat: Entity<InputState>,
    /// 最近一次儲存或測試的結果：Ok 為成功訊息，Err 為失敗原因
    tg_status: Option<Result<String, String>>,
    tg_testing: bool,
    tool_paths: Entity<ToolPathsView>,
    /// 更新狀態改變時重繪「檢查更新」按鈕
    _updater: Subscription,
    /// rustic 偵測結果改變時重繪「rustic」區塊
    _rustic: Subscription,
    /// 開啟設定頁時偵測一次的完整磁碟取用權限
    #[cfg(target_os = "macos")]
    disk_access: Option<bool>,
    /// 通知權限；`None` 為查詢中
    #[cfg(target_os = "macos")]
    notify_permission: Option<Permission>,
    /// 從系統設定切回來時重新查詢通知權限
    #[cfg(target_os = "macos")]
    _activation: Subscription,
}

impl SettingsView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let tg = cx.global::<AppState>().settings.telegram.clone();
        let tg_token = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .default_value(tg.bot_token)
        });
        let tg_chat = cx.new(|cx| InputState::new(window, cx).default_value(tg.chat_id));
        let updater = cx.global::<AppState>().updater.clone();
        let rustic = cx.global::<AppState>().rustic.clone();
        let tool_paths = cx.new(|cx| ToolPathsView::new(window, cx));
        #[cfg(target_os = "macos")]
        Self::refresh_notify_permission(cx);
        Self {
            error: None,
            tg_token,
            tg_chat,
            tg_status: None,
            tg_testing: false,
            tool_paths,
            _updater: cx.observe(&updater, |_, _, cx| cx.notify()),
            _rustic: cx.observe(&rustic, |_, _, cx| cx.notify()),
            #[cfg(target_os = "macos")]
            disk_access: crate::disk_access::granted(),
            #[cfg(target_os = "macos")]
            notify_permission: None,
            #[cfg(target_os = "macos")]
            _activation: cx.observe_window_activation(window, |_, window, cx| {
                if window.is_window_active() {
                    Self::refresh_notify_permission(cx);
                }
            }),
        }
    }

    #[cfg(target_os = "macos")]
    fn refresh_notify_permission(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let p = cx.background_spawn(async { permission::status() }).await;
            this.update(cx, |this, cx| {
                this.notify_permission = Some(p);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// 尚未決定時同時再次請求，讓使用者可以直接在詢問中允許。
    #[cfg(target_os = "macos")]
    fn open_notify_settings(&mut self, cx: &mut Context<Self>) {
        cx.open_url(&permission::settings_url());
        if self.notify_permission != Some(Permission::Undecided) {
            return;
        }
        let (tx, rx) = smol::channel::bounded(1);
        std::thread::spawn(move || tx.try_send(permission::request()).ok());
        cx.spawn(async move |this, cx| {
            if let Ok(p) = rx.recv().await {
                this.update(cx, |this, cx| {
                    this.notify_permission = Some(p);
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    fn telegram_input(&self, cx: &App) -> Telegram {
        Telegram {
            bot_token: self.tg_token.read(cx).value().trim().to_string(),
            chat_id: self.tg_chat.read(cx).value().trim().to_string(),
        }
    }

    fn save_telegram(&mut self, cx: &mut Context<Self>) {
        let tg = self.telegram_input(cx);
        let saved = if tg.enabled() {
            "已儲存，備份或維護失敗時將傳送 Telegram 訊息"
        } else {
            "已儲存，Bot Token 或 Chat ID 未填寫，將不傳送 Telegram 訊息"
        };
        self.tg_status = Some(app::set_telegram(tg, cx).map(|()| saved.to_string()));
        cx.notify();
    }

    /// 以輸入框目前的值傳送，不需先儲存。
    fn test_telegram(&mut self, cx: &mut Context<Self>) {
        let tg = self.telegram_input(cx);
        if !tg.enabled() {
            self.tg_status = Some(Err("請填寫 Bot Token 與 Chat ID".to_string()));
            cx.notify();
            return;
        }
        self.tg_testing = true;
        self.tg_status = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_spawn(async move {
                    let text = telegram::message("Kurabak 測試訊息", "Telegram 通知設定正確。");
                    telegram::send(&tg, &text)
                })
                .await;
            this.update(cx, |this, cx| {
                this.tg_testing = false;
                this.tg_status = Some(
                    res.map(|()| "測試訊息已送出".to_string())
                        .map_err(|e| format!("測試訊息傳送失敗：{e:#}")),
                );
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn toggle(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.error = app::set_autostart(enabled, cx).err();
        cx.notify();
    }

    fn toggle_dark(&mut self, dark: bool, cx: &mut Context<Self>) {
        self.error = app::set_dark_mode(dark, cx).err();
        cx.notify();
    }
}

impl Render for SettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = cx.global::<AppState>();
        let load_error = state.settings_error.clone();
        let startup_error = state.autostart_error.clone();
        let checked = state.settings.autostart;
        let dark = state.settings.dark_mode;
        let disabled = load_error.is_some() || state.layout.is_none();
        let (danger, muted) = (cx.theme().danger, cx.theme().muted_foreground);
        let this = cx.entity();

        let bar = h_flex()
            .gap_2()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                Button::new("back")
                    .flex_shrink_0()
                    .small()
                    .label("← 總覽")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(NavEvent::Go(Screen::Overview)))),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .font_weight(FontWeight::BOLD)
                    .child("設定"),
            );

        let row = h_flex()
            .gap_3()
            .items_center()
            .child(div().child("登入時啟動"))
            .child(
                Switch::new("autostart")
                    .checked(checked)
                    .disabled(disabled)
                    .on_click(move |v, _, cx| {
                        let v = *v;
                        this.update(cx, |t, cx| t.toggle(v, cx));
                    }),
            );

        let this = cx.entity();
        let dark_row = h_flex()
            .gap_3()
            .items_center()
            .child(div().child("深色模式"))
            .child(
                Switch::new("dark-mode")
                    .checked(dark)
                    .on_click(move |v, _, cx| {
                        let v = *v;
                        this.update(cx, |t, cx| t.toggle_dark(v, cx));
                    }),
            );

        let field = |label: &'static str, input: Input| {
            h_flex()
                .gap_3()
                .items_center()
                .child(div().w(rems(6.)).flex_shrink_0().child(label))
                .child(div().w(rems(28.)).child(input))
        };
        let telegram_section = v_flex()
            .gap_2()
            .pt_3()
            .border_t_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Telegram 通知"),
            )
            .child(
                div()
                    .text_color(muted)
                    .child("備份或維護失敗時另傳送 Telegram 訊息。兩欄皆留空即停用。"),
            )
            .child(field("Bot Token", Input::new(&self.tg_token).mask_toggle()))
            .child(field("Chat ID", Input::new(&self.tg_chat)))
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        Button::new("tg-save")
                            .small()
                            .primary()
                            .label("儲存")
                            .on_click(cx.listener(|t, _, _, cx| t.save_telegram(cx))),
                    )
                    .child(
                        Button::new("tg-test")
                            .small()
                            .label(if self.tg_testing {
                                "傳送中…"
                            } else {
                                "傳送測試訊息"
                            })
                            .disabled(self.tg_testing)
                            .on_click(cx.listener(|t, _, _, cx| t.test_telegram(cx))),
                    )
                    .when_some(self.tg_status.clone(), |r, s| match s {
                        Ok(m) => r.child(div().text_color(muted).child(m)),
                        Err(e) => r.child(div().text_color(danger).child(e)),
                    }),
            );

        let updater = cx.global::<AppState>().updater.clone();
        let busy = matches!(
            updater.read(cx).status,
            Status::Checking | Status::Downloading { .. } | Status::RestartRequired(_)
        );
        let result = settings_text(&updater.read(cx).status, updater.read(cx).trigger);
        let available = match &updater.read(cx).status {
            Status::Available(r) => Some((r.version.clone(), r.html_url.clone())),
            _ => None,
        };
        let now = updater.clone();
        // 與頁腳「有新版本」標籤同色
        let accent = cx.theme().blue;
        let radius = cx.theme().radius;
        let release_box = available.map(|(version, html_url)| {
            v_flex()
                .max_w(rems(32.))
                .gap_2()
                .p_3()
                .rounded(cx.theme().radius_lg)
                .border_1()
                .border_color(accent.opacity(0.4))
                .bg(accent.opacity(0.08))
                .child(
                    h_flex()
                        .gap_1p5()
                        .text_color(accent)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("●")
                        .child(format!("發現新版本 v{version}")),
                )
                .child(div().text_color(muted).child(UPDATE_HINT))
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            solid_button("update-now", SETTINGS_UPDATE_LABEL, accent, radius)
                                .h_6()
                                .px_3()
                                .flex()
                                .items_center()
                                .on_click(move |_, _, cx| {
                                    now.update(cx, |u, cx| u.start_update(cx))
                                }),
                        )
                        .child(
                            Button::new("release-notes")
                                .small()
                                .label("版本說明")
                                .on_click(move |_, _, cx| cx.open_url(&html_url)),
                        ),
                )
        });
        let update_section = v_flex()
            .gap_2()
            .pt_3()
            .border_t_1()
            .border_color(cx.theme().border)
            .child(div().font_weight(FontWeight::SEMIBOLD).child("更新"))
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(div().child(format!("目前版本 v{}", update::current())))
                    .child(
                        Button::new("check-update")
                            .small()
                            .label("檢查更新")
                            .disabled(busy)
                            .on_click(move |_, _, cx| {
                                updater.update(cx, |u, cx| u.check(Trigger::Settings, cx))
                            }),
                    )
                    .when_some(result, |r, (text, warn)| {
                        r.child(
                            div()
                                .text_color(if warn { danger } else { muted })
                                .child(text),
                        )
                    }),
            )
            .children(release_box);

        let rustic = cx.global::<AppState>().rustic.clone();
        let (installed, rustic_busy) = {
            let r = rustic.read(cx);
            (r.installed.clone(), r.busy())
        };
        let warning = cx.theme().warning;
        let (latest, download) = latest_text(&installed, &rustic.read(cx).latest);
        let rustic_section = v_flex()
            .gap_2()
            .pt_3()
            .border_t_1()
            .border_color(cx.theme().border)
            .child(div().font_weight(FontWeight::SEMIBOLD).child("rustic"))
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(
                        div()
                            .when(home_warning(&installed).is_some(), |d| {
                                d.text_color(warning)
                            })
                            .child(installed_text(&installed)),
                    )
                    .child(
                        Button::new("rustic-recheck")
                            .small()
                            .label("重新偵測")
                            .disabled(rustic_busy)
                            .on_click(move |_, _, cx| rustic.update(cx, |r, cx| r.refresh(cx))),
                    ),
            )
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(
                        div()
                            .text_color(if download.is_some() { accent } else { muted })
                            .child(latest),
                    )
                    .when_some(download, |r, url| {
                        r.child(
                            Button::new("rustic-download")
                                .small()
                                .label("下載頁")
                                .on_click(move |_, _, cx| cx.open_url(&url)),
                        )
                    }),
            )
            .child(self.tool_paths.clone());

        let sections = v_flex().p_3().gap_3().child(row).child(dark_row);
        #[cfg(target_os = "macos")]
        let sections = sections.child(crate::ui::notify_permission::notify_permission_section(
            self.notify_permission,
            cx.listener(|this, _, _, cx| this.open_notify_settings(cx)),
            cx,
        ));
        let sections = sections
            .child(telegram_section)
            .child(update_section)
            .child(rustic_section);
        #[cfg(target_os = "macos")]
        let sections = sections.child(crate::ui::disk_access::disk_access_section(
            self.disk_access,
            cx,
        ));

        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .text_sm()
            .child(bar)
            .child(
                div()
                    .id("settings-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(
                        sections
                            .when_some(load_error, |v, e| {
                                v.child(
                                    div()
                                        .text_color(danger)
                                        .child(format!("設定檔無法讀取：{e}")),
                                )
                            })
                            .when_some(startup_error, |v, e| {
                                v.child(div().text_color(danger).child(e))
                            })
                            .when_some(self.error.clone(), |v, e| {
                                v.child(div().text_color(danger).child(e))
                            }),
                    ),
            )
    }
}
