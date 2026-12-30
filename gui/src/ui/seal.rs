//! 「異常」朱印：圓角紅底、一圈內框、上下排列的兩個字。

use gpui_kit::*;

use crate::theme::palette;

/// 邊長（rem）。
pub const SIZE: f32 = 2.2;

pub fn seal(cx: &App) -> Div {
    let p = palette(cx);
    let glyph = |c: &'static str| {
        div()
            .text_size(rems(0.85))
            .line_height(rems(0.9))
            .font_weight(FontWeight::BOLD)
            .child(c)
    };
    div()
        .size(rems(SIZE))
        .flex_shrink_0()
        .p(px(2.))
        .rounded(rems(0.3))
        .bg(p.seal)
        .text_color(p.seal_text)
        .child(
            div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .rounded(rems(0.2))
                .border(px(1.5))
                .border_color(p.seal_text)
                .child(glyph("異"))
                .child(glyph("常")),
        )
}
