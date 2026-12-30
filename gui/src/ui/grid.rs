//! 最近 30 天的備份格子與圖例（設計 §5.3），總覽與 job 頁共用。

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::*;
use gpui_kit::*;

use crate::model::overview::{
    DayCell, DayInfo, Line, Tone, day_tip, day_tip_title, month_day, pick_task,
};
use crate::theme;
use crate::ui::{Back, NavEvent, Screen};

const CELL_W: f32 = 0.5;
const CELL_H: f32 = 1.25;
const CELL_GAP: f32 = 0.125;
const DOT: f32 = 0.2;

/// 格子的大小。
#[derive(Debug, Clone, Copy)]
pub enum CellSize {
    /// 固定大小，整列寬 [`grid_width`]。
    Fixed,
    /// 平分可用寬度，高度為指定的 rem。
    Fill(f32),
}

/// [`CellSize::Fixed`] 格子列的寬度，供呼叫端對齊表頭。
pub fn grid_width(days: usize) -> Rems {
    rems(days as f32 * (CELL_W + CELL_GAP) - CELL_GAP)
}

pub fn tone_color(tone: Tone, cx: &App) -> Hsla {
    let t = cx.theme();
    match tone {
        Tone::Plain => t.foreground,
        Tone::Ok => t.success,
        Tone::Bad => t.danger,
        Tone::Warn => t.warning,
        Tone::Muted => t.muted_foreground,
    }
}

/// 一個格子的外觀（不含大小與互動），圖例也用它。
fn swatch(cell: DayCell, cx: &App) -> Div {
    let t = cx.theme();
    let p = theme::palette(cx);
    let base = div().rounded(px(3.));
    match cell {
        DayCell::Success => base.bg(p.cell_ok),
        DayCell::Failed => base.bg(p.cell_failed),
        DayCell::Missed => base
            .bg(pattern_slash(t.warning, 1.5, 1.5))
            .border_1()
            .border_color(t.warning),
        DayCell::NotScheduled | DayCell::NoRecord => base
            .flex()
            .items_center()
            .justify_center()
            .child(div().size(rems(DOT)).rounded_full().bg(t.border)),
    }
}

/// `job` 的格子列，左舊右新。滑過顯示當天的任務；點下去進任務頁選取 [`pick_task`] 那筆，
/// 返回鍵回到 `back`；當天沒有任務時不動作。點擊以 [`NavEvent`] 發給 `V` 的訂閱者。
pub fn backup_grid<V: EventEmitter<NavEvent>>(
    job: &str,
    days: &[DayInfo],
    back: Back,
    size: CellSize,
    cx: &mut Context<V>,
) -> Div {
    let cells = days.iter().enumerate().map(|(i, day)| {
        let id = ElementId::NamedInteger(format!("cell-{job}").into(), i as u64);
        let title = day_tip_title(job, day);
        let lines = day_tip(day);
        let target = pick_task(day).map(|r| Screen::Tasks {
            job: Some(job.to_string()),
            select: Some(r.id.clone()),
            back: back.clone(),
        });
        let cell = swatch(day.cell, cx);
        let cell = match size {
            CellSize::Fixed => cell.w(rems(CELL_W)).h(rems(CELL_H)).flex_shrink_0(),
            CellSize::Fill(h) => cell.flex_1().min_w_0().h(rems(h)),
        };
        let cell = cell
            .id(id)
            .hover(|s| s.opacity(0.7))
            .tooltip(move |window, cx| {
                let (title, lines) = (title.clone(), lines.clone());
                Tooltip::element(move |_, cx| tip_body(&title, &lines, cx)).build(window, cx)
            });
        match target {
            Some(screen) => cell
                .cursor_pointer()
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(NavEvent::Go(screen.clone()))))
                .into_any_element(),
            None => cell.into_any_element(),
        }
    });
    h_flex()
        .gap(rems(CELL_GAP))
        .flex_shrink_0()
        .children(cells.collect::<Vec<_>>())
}

/// [`CellSize::Fill`] 格子列下方的日期：最早一天、中間、今天，各自對齊所在的格子。
pub fn date_axis(days: &[DayInfo], cx: &App) -> Div {
    let date = |ix: usize| days.get(ix).map(|d| month_day(d.date)).unwrap_or_default();
    h_flex()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(div().flex_1().child(date(0)))
        .child(
            h_flex()
                .flex_1()
                .justify_between()
                .child(date(days.len() / 2))
                .child("今天"),
        )
}

fn tip_body(title: &str, lines: &[Line], cx: &App) -> Div {
    v_flex()
        .py_1()
        .gap_0p5()
        .child(div().font_weight(FontWeight::BOLD).child(title.to_string()))
        .children(lines.iter().map(|l| {
            div()
                .text_color(tone_color(l.tone, cx))
                .child(l.text.clone())
        }))
}

/// 圖例：成功、失敗、未執行、無排程。
pub fn legend(cx: &App) -> Div {
    let item = |cell, label: &'static str| {
        h_flex()
            .gap_1()
            .child(
                swatch(cell, cx)
                    .w(rems(0.625))
                    .h(rems(0.8125))
                    .flex_shrink_0(),
            )
            .child(label)
    };
    h_flex()
        .gap_4()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(item(DayCell::Success, "成功"))
        .child(item(DayCell::Failed, "失敗"))
        .child(item(DayCell::Missed, "未執行"))
        .child(item(DayCell::NotScheduled, "無排程"))
}
