//! 總覽的清單排法。

use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{EDGE, Overview};
use crate::model::attention::{Note, row_actions};
use crate::model::overview::{DAYS, JobRow};
use crate::ui::grid::{CellSize, backup_grid, grid_width};
use crate::ui::{Back, hover_fade, hovered, seal};

const NAME_W: f32 = 11.5;
const LAST_W: f32 = 5.5;
const NEXT_W: f32 = 5.5;
const MAINT_W: f32 = 4.25;
const BUTTONS_W: f32 = 12.;
const GAP: f32 = 0.6;
/// 每列左右的內距；其外的邊距與它相加為 [`EDGE`]。
const ROW_PAD: f32 = EDGE / 2.;

/// 各欄都不被壓縮時，整列需要的寬度（rem）。
fn min_width() -> f32 {
    let columns = [
        NAME_W,
        grid_width(DAYS).0,
        LAST_W,
        NEXT_W,
        MAINT_W,
        BUTTONS_W,
    ];
    columns.iter().sum::<f32>() + GAP * (columns.len() - 1) as f32 + EDGE * 2.
}

/// 至少 `min` rem、平分剩餘寬度的欄。
fn column(min: f32) -> Div {
    div()
        .flex_grow(1.)
        .flex_shrink_0()
        .flex_basis(rems(min))
        .overflow_hidden()
}

fn line() -> Div {
    h_flex()
        .min_w(rems(min_width() - EDGE))
        .px(rems(ROW_PAD))
        .gap(rems(GAP))
        .items_center()
}

impl Overview {
    /// `notes`：與 `rows` 對應的說明。
    pub(super) fn list(
        &self,
        notes: &[Vec<Note>],
        abnormal: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let rows: Vec<_> = self
            .rows
            .iter()
            .zip(notes)
            .enumerate()
            .map(|(ix, (row, notes))| self.list_row(ix, row, notes, abnormal, window, cx))
            .collect();
        v_flex()
            .px(rems(EDGE - ROW_PAD))
            .child(Self::list_header(cx))
            .children(rows)
            .into_any_element()
    }

    fn list_header(cx: &App) -> Div {
        line()
            .py_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .child(column(NAME_W).child("任務"))
            .child(
                div()
                    .w(grid_width(DAYS))
                    .flex_shrink_0()
                    .child(format!("近 {DAYS} 天")),
            )
            .child(column(LAST_W).child("上次成功"))
            .child(column(NEXT_W).child("下次備份"))
            .child(column(MAINT_W).child("上次維護"))
            .child(div().w(rems(BUTTONS_W)).flex_shrink_0())
    }

    fn list_row(
        &self,
        ix: usize,
        row: &JobRow,
        notes: &[Note],
        abnormal: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let actions = row_actions(notes, abnormal);
        let is_bad = actions.reason.is_some();
        let key: SharedString = format!("job-row-{}", row.name).into();
        let plain = !is_bad && !hovered(&key, window, cx);

        let name = column(NAME_W).child(
            h_flex()
                .gap_2()
                .when(abnormal > 0, |el| {
                    el.child(if is_bad {
                        seal::seal(cx)
                    } else {
                        div().w(rems(seal::SIZE)).flex_shrink_0()
                    })
                })
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(Self::job_name(ix, row, cx))
                        .children(self.note_line(ix, row, notes, None, cx)),
                ),
        );
        let grid = backup_grid(&row.name, &row.days, Back::Overview, CellSize::Fixed, cx);
        let el = line()
            .id(("job-row", ix))
            .min_h(rems(3.3))
            .py_1()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(name)
            .child(grid)
            .child(column(LAST_W).child(self.last_text(row, cx)))
            .child(column(NEXT_W).child(self.next_text(ix, row, cx)))
            .child(column(MAINT_W).child(Self::maint_text(ix, row, cx)))
            .child(
                h_flex()
                    .w(rems(BUTTONS_W))
                    .flex_shrink_0()
                    .justify_end()
                    .gap_1()
                    .child(Self::left_button(ix, row, &actions, plain, cx))
                    .child(self.right_button(ix, row, &actions, plain, cx)),
            );
        hover_fade(el, key, cx.theme().muted.opacity(0.5), window, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::min_width;

    /// 失敗代表視窗寬 1286px（1rem 為 20px）時，右側的按鈕被切掉或格子被壓縮。
    #[::core::prelude::v1::test]
    fn list_fits_minimum_width() {
        assert!(min_width() <= 1286. / 20., "{}", min_width());
    }
}
