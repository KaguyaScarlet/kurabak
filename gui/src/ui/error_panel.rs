//! 兩層錯誤顯示：一句白話，加上可選取、可複製的完整內容（設計 §6.1）。

use gpui_kit::component::button::*;
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::*;
use gpui_kit::*;

pub struct ErrorPanel {
    summary: SharedString,
    detail: SharedString,
    text: Entity<TextareaState>,
    height: Pixels,
}

/// 一句白話（粗體）+ 可選取的唯讀多行輸入框放完整內容 + 「複製」按鈕
pub fn error_panel(
    summary: &str,
    detail: &str,
    window: &mut Window,
    cx: &mut App,
) -> Entity<ErrorPanel> {
    build(summary, detail, px(200.), window, cx)
}

/// 同 [`error_panel`]，輸入框高度依內容行數（2–8 行），用於列表中每列底下的錯誤。
pub fn compact_error_panel(
    summary: &str,
    detail: &str,
    window: &mut Window,
    cx: &mut App,
) -> Entity<ErrorPanel> {
    let rows = detail.lines().count().clamp(2, 8) as f32;
    build(summary, detail, px(rows * 20. + 16.), window, cx)
}

fn build(
    summary: &str,
    detail: &str,
    height: Pixels,
    window: &mut Window,
    cx: &mut App,
) -> Entity<ErrorPanel> {
    let detail: SharedString = detail.to_string().into();
    let text = cx.new(|cx| TextareaState::new(window, cx).default_value(detail.clone()));
    cx.new(|_| ErrorPanel {
        summary: summary.to_string().into(),
        detail,
        text,
        height,
    })
}

impl Render for ErrorPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .w_full()
            .min_w_0()
            .gap_2()
            .p_3()
            .border_1()
            .rounded_md()
            .border_color(cx.theme().danger)
            .child(
                h_flex()
                    .gap_2()
                    .items_start()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_weight(FontWeight::BOLD)
                            .text_color(cx.theme().danger)
                            .child(self.summary.clone()),
                    )
                    .child(
                        Button::new("copy-error")
                            .flex_shrink_0()
                            .small()
                            .label("複製")
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    this.detail.to_string(),
                                ))
                            })),
                    ),
            )
            .child(Textarea::new(&self.text).readonly(true).h(self.height))
    }
}
