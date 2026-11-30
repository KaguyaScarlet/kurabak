//! 錯誤顯示：標題「發生錯誤」的 Error [`Alert`]，右上角疊「複製」按鈕（設計 §6.1）。
//! 第一行放一句白話，其後是完整內容；兩層合在同一段文字裡，由呼叫端組好文字。

use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::*;
use gpui_kit::component::*;
use gpui_kit::*;

pub struct ErrorPanel {
    text: SharedString,
    max_height: Rems,
}

/// 最高 15rem、超過則捲動的錯誤框，用於整頁只有一個錯誤的地方。
pub fn error_panel(text: &str, cx: &mut App) -> Entity<ErrorPanel> {
    build(text, rems(15.), cx)
}

/// 同 [`error_panel`]，最高 12.5rem。
pub fn compact_error_panel(text: &str, cx: &mut App) -> Entity<ErrorPanel> {
    build(text, rems(12.5), cx)
}

/// 依 `text` 建立或沿用 `slot` 的錯誤框：內容不變就保留，`None` 時清掉。
pub fn sync_panel(
    slot: &mut Option<(String, Entity<ErrorPanel>)>,
    text: Option<String>,
    cx: &mut App,
) {
    *slot = text.map(|text| match slot.take() {
        Some((k, p)) if k == text => (k, p),
        _ => {
            let panel = error_panel(&text, cx);
            (text, panel)
        }
    });
}

fn build(text: &str, max_height: Rems, cx: &mut App) -> Entity<ErrorPanel> {
    let text: SharedString = text.to_string().into();
    cx.new(|_| ErrorPanel { text, max_height })
}

impl Render for ErrorPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .relative()
            .w_full()
            .min_w_0()
            .child(
                div()
                    .id("error-scroll")
                    .max_h(self.max_height)
                    .overflow_y_scroll()
                    .child(
                        Alert::error("error-alert", self.text.clone())
                            .title("發生錯誤")
                            // 讓出右上角給「複製」鈕
                            .pr(rems(5.)),
                    ),
            )
            .child(
                Button::new("copy-error")
                    .absolute()
                    .top_2()
                    .right_2()
                    .small()
                    .label("複製")
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(this.text.to_string()))
                    })),
            )
    }
}
