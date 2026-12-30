//! 屋瓦標題列：與系統標題列合併的墨色橫條，下緣為菱格紋，所有畫面共用。

use gpui_kit::component::button::*;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::theme::palette;

/// 標題列的高度（rem），不含菱格紋。
pub const HEIGHT: f32 = 3.;
const LATTICE_HEIGHT: f32 = 0.6;

/// 左側元件、標題、提示、右側元件，由左至右排列。空白處可拖曳視窗。
#[derive(IntoElement)]
pub struct Roof {
    left: Vec<AnyElement>,
    title: SharedString,
    notice: Option<SharedString>,
    right: Vec<AnyElement>,
}

impl Roof {
    pub fn new() -> Self {
        Self {
            left: vec![],
            title: SharedString::default(),
            notice: None,
            right: vec![],
        }
    }

    /// 可多次呼叫，依序排列。
    pub fn left(mut self, el: impl IntoElement) -> Self {
        self.left.push(el.into_any_element());
        self
    }

    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = title.into();
        self
    }

    pub fn notice(mut self, notice: Option<SharedString>) -> Self {
        self.notice = notice;
        self
    }

    /// 可多次呼叫，依序排列。
    pub fn right(mut self, el: impl IntoElement) -> Self {
        self.right.push(el.into_any_element());
        self
    }
}

impl RenderOnce for Roof {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let p = palette(cx);
        let notice = self.notice.map(|text| {
            let full = text.clone();
            div()
                .id("roof-notice")
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(p.roof_notice)
                .child(text)
                .tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx))
        });
        // TitleBar 的內層容器是 flex_shrink_0（gpui-component 1.1.0 `src/title_bar.rs`），
        // 不換行的文字會撐大它；以絕對定位填滿剩餘空間，文字長度才不會傳上去。
        let text = h_flex()
            .absolute()
            .inset_0()
            .overflow_hidden()
            .gap_3()
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_lg()
                    .font_weight(FontWeight::BOLD)
                    .child(self.title),
            )
            .children(notice);
        let bar = TitleBar::new()
            .h(rems(HEIGHT))
            .border_b_0()
            .bg(p.roof)
            .text_color(p.roof_text)
            .text_sm()
            .child(
                h_flex()
                    .size_full()
                    .gap_2()
                    .pr_3()
                    .children(self.left.into_iter().map(control))
                    .child(div().relative().flex_1().min_w_0().h_full().child(text))
                    .children(self.right.into_iter().map(control)),
            );
        v_flex().w_full().flex_shrink_0().child(bar).child(
            lattice(p.lattice_line)
                .h(rems(LATTICE_HEIGHT))
                .bg(p.lattice),
        )
    }
}

/// 包住標題列上的元件，按下的事件到此為止。
/// 不得移除：gpui_platform_windows 0.3.0 的 `handle_nc_mouse_down_msg` 只在事件停止傳遞時才不交給系統，
/// 否則系統開始移動視窗並吃掉放開的事件，元件收不到點擊。
fn control(el: AnyElement) -> Div {
    div()
        .flex_shrink_0()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(el)
}

/// 兩條互相交錯的鋸齒線，週期為高度的 2 倍。
fn lattice(line: Hsla) -> Div {
    div().w_full().child(
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let h = bounds.size.height;
                let (top, bottom) = (bounds.top(), bounds.bottom());
                let mut path = PathBuilder::stroke(h / 6.);
                for (from, to) in [(top, bottom), (bottom, top)] {
                    let mut x = bounds.left();
                    let (mut y, mut next) = (from, to);
                    path.move_to(point(x, y));
                    while x < bounds.right() {
                        x += h;
                        path.line_to(point(x, next));
                        std::mem::swap(&mut y, &mut next);
                    }
                }
                if let Ok(path) = path.build() {
                    window.with_content_mask(Some(ContentMask { bounds }), |window| {
                        window.paint_path(path, line)
                    });
                }
            },
        )
        .size_full(),
    )
}

/// 屋瓦上的一般按鈕：透明底、細框。
pub fn button(id: impl Into<ElementId>, cx: &App) -> Button {
    let p = palette(cx);
    Button::new(id)
        .flex_shrink_0()
        .small()
        .custom(
            ButtonCustomVariant::new(cx)
                .color(p.roof_border)
                .foreground(p.roof_text)
                .hover(p.roof_border.opacity(0.4))
                .active(p.roof_border.opacity(0.6)),
        )
        .bg(cx.theme().transparent)
        .border_1()
        .border_color(p.roof_border)
}

/// `disabled` 時停用 [`button`]，文字用變淡的屋瓦文字色：元件庫停用時的文字色為底色淺的畫面設計，
/// 在屋瓦上看不見。
pub fn disabled(button: Button, disabled: bool, cx: &App) -> Button {
    let text = palette(cx).roof_text;
    button
        .disabled(disabled)
        .when(disabled, |b| b.text_color(text.opacity(0.5)))
}

/// 屋瓦上的主按鈕：屋瓦文字色的底、屋瓦色的字。
pub fn primary_button(id: impl Into<ElementId>, cx: &App) -> Button {
    let p = palette(cx);
    Button::new(id)
        .flex_shrink_0()
        .small()
        .custom(
            ButtonCustomVariant::new(cx)
                .color(p.roof_text)
                .foreground(p.roof)
                .hover(p.roof_text.opacity(0.9))
                .active(p.roof_text.opacity(0.8)),
        )
        .bg(p.roof_text)
}

#[cfg(test)]
mod tests {
    // 不以 glob 匯入：gpui_kit 在 test-support 下含同名的 test 巨集，會遮蔽 #[test]
    use std::cell::Cell;
    use std::rc::Rc;

    use super::{Roof, button, primary_button};
    use gpui_kit::prelude::*;
    use gpui_kit::{
        Context, Modifiers, MouseButton, TestAppContext, VisualTestContext, Window, WindowOptions,
        div, point, px, size,
    };

    struct Long;

    impl Render for Long {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            Roof::new()
                .left(button("back", cx).label("← 總覽"))
                .title("很長的任務名稱".repeat(30))
                .notice(Some("很長的提示".repeat(60).into()))
                .right(
                    div()
                        .flex_shrink_0()
                        .debug_selector(|| "roof-right".into())
                        .child(primary_button("new", cx).label("新增任務")),
                )
        }
    }

    /// 失敗代表提示或名稱過長時，右側按鈕（以及排在它之後的 Windows 視窗按鈕）被推出視窗。
    #[gpui_kit::test]
    fn long_text_keeps_buttons_inside(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let window = cx.update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |_, cx| cx.new(|_| Long))
        });
        let (window, _) = cx.foreground_executor().block_test(window).unwrap();
        let mut cx = VisualTestContext::from_window(window, cx);
        cx.simulate_resize(size(px(800.), px(600.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let b = cx.debug_bounds("roof-right").unwrap();
        assert!(b.right() <= px(800.), "{b:?}");
        assert!(b.left() >= px(400.), "{b:?}");
        assert!(b.size.width > px(30.), "{b:?}");
    }

    struct Pressed(Rc<Cell<u32>>);

    impl Render for Pressed {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let count = self.0.clone();
            div()
                .size_full()
                .on_mouse_down(MouseButton::Left, move |_, _, _| count.set(count.get() + 1))
                .child(
                    Roof::new().right(
                        div()
                            .debug_selector(|| "roof-right".into())
                            .child(button("new", cx).label("新增任務")),
                    ),
                )
        }
    }

    /// 失敗代表 Windows 上標題列的按鈕按了沒反應（見 [`super::control`]），
    /// 或空白處的事件也被攔下，無法拖曳視窗。
    #[gpui_kit::test]
    fn press_on_controls_does_not_reach_the_system(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let count = Rc::new(Cell::new(0));
        let view = count.clone();
        let window = cx.update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |_, cx| {
                cx.new(|_| Pressed(view))
            })
        });
        let (window, _) = cx.foreground_executor().block_test(window).unwrap();
        let mut cx = VisualTestContext::from_window(window, cx);
        cx.simulate_resize(size(px(800.), px(600.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let button = cx.debug_bounds("roof-right").unwrap().center();
        cx.simulate_mouse_down(button, MouseButton::Left, Modifiers::default());
        assert_eq!(count.get(), 0);
        cx.simulate_mouse_up(button, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_down(
            point(px(300.), button.y),
            MouseButton::Left,
            Modifiers::default(),
        );
        assert_eq!(count.get(), 1);
    }
}
