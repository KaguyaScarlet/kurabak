//! 錯誤顯示：可選取的唯讀文字框，加「複製」按鈕（設計 §6.1）。
//! 第一行放一句白話，其後是完整內容；兩層合在同一個文字框裡，由呼叫端組好文字。

use gpui_kit::component::button::*;
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::*;
use gpui_kit::*;

pub struct ErrorPanel {
    text: SharedString,
    state: Entity<TextareaState>,
    height: Rems,
}

/// 固定高度的錯誤框，用於整頁只有一個錯誤的地方。
pub fn error_panel(text: &str, window: &mut Window, cx: &mut App) -> Entity<ErrorPanel> {
    build(text, rems(12.5), window, cx)
}

/// 同 [`error_panel`]，高度依內容行數（2–8 行）。
pub fn compact_error_panel(text: &str, window: &mut Window, cx: &mut App) -> Entity<ErrorPanel> {
    let rows = text.lines().count().clamp(2, 8) as f32;
    build(text, rems(rows * 1.25 + 1.), window, cx)
}

/// 依 `text` 建立或沿用 `slot` 的錯誤框：內容不變就保留（連同選取狀態），`None` 時清掉。
pub fn sync_panel(
    slot: &mut Option<(String, Entity<ErrorPanel>)>,
    text: Option<String>,
    window: &mut Window,
    cx: &mut App,
) {
    *slot = text.map(|text| match slot.take() {
        Some((k, p)) if k == text => (k, p),
        _ => {
            let panel = error_panel(&text, window, cx);
            (text, panel)
        }
    });
}

fn build(text: &str, height: Rems, window: &mut Window, cx: &mut App) -> Entity<ErrorPanel> {
    let text: SharedString = text.to_string().into();
    let state = cx.new(|cx| TextareaState::new(window, cx).default_value(text.clone()));
    cx.new(|_| ErrorPanel {
        text,
        state,
        height,
    })
}

impl Render for ErrorPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .w_full()
            .min_w_0()
            .items_start()
            .gap_2()
            .p_2()
            .border_1()
            .rounded_md()
            .border_color(cx.theme().danger)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Textarea::new(&self.state).readonly(true).h(self.height)),
            )
            .child(
                Button::new("copy-error")
                    .flex_shrink_0()
                    .small()
                    .label("複製")
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(this.text.to_string()))
                    })),
            )
    }
}
