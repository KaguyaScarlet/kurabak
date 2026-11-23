//! 設定畫面：登入時啟動、深色模式。

use gpui_kit::component::button::*;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::app::{self, AppState};
use crate::autostart;
use crate::ui::{NavEvent, Screen};

impl EventEmitter<NavEvent> for SettingsView {}

pub struct SettingsView {
    /// 這次切換開關失敗的原因
    error: Option<String>,
}

impl SettingsView {
    pub fn new(_window: &mut Window, _cx: &mut Context<Self>) -> Self {
        Self { error: None }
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
        let supported = autostart::supported();
        let disabled = !supported || load_error.is_some() || state.layout.is_none();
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
            )
            .when(!supported, |r| {
                r.child(div().text_color(muted).child("此平台不支援"))
            });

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

        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .text_sm()
            .child(bar)
            .child(
                v_flex()
                    .p_3()
                    .gap_3()
                    .child(row)
                    .child(dark_row)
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
            )
    }
}
