//! 總覽的卡片排法。

use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{EDGE, Overview};
use crate::model::attention::{Note, row_actions};
use crate::model::overview::{DAYS, JobRow, Line, Tone};
use crate::ui::grid::{CellSize, backup_grid, grid_width};
use crate::ui::{Back, seal};

const PAD: f32 = 0.9;
const GAP: f32 = 0.9;
/// 朱印與名稱、說明的間距（rem）。
const SEAL_GAP: f32 = 0.6;

/// 寬 `content_width` 時的欄數：每張卡片至少放得下 [`grid_width`] 的格子。
fn columns(content_width: Pixels, rem: Pixels) -> u16 {
    let card = rems(grid_width(DAYS).0 + PAD * 2.).to_pixels(rem) + px(2.);
    let gap = rems(GAP).to_pixels(rem);
    (((content_width + gap) / (card + gap)) as u16).max(1)
}

impl Overview {
    /// `notes`：與 `rows` 對應的說明。
    pub(super) fn cards(
        &self,
        notes: &[Vec<Note>],
        abnormal: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let rem = window.rem_size();
        let width = window.viewport_size().width - rems(EDGE * 2.).to_pixels(rem);
        let cards: Vec<_> = self
            .rows
            .iter()
            .zip(notes)
            .enumerate()
            .map(|(ix, (row, notes))| self.card(ix, row, notes, abnormal, cx))
            .collect();
        div()
            .px(rems(EDGE))
            .grid()
            .grid_cols(columns(width, rem))
            .gap(rems(GAP))
            .children(cards)
            .into_any_element()
    }

    fn card(
        &self,
        ix: usize,
        row: &JobRow,
        notes: &[Note],
        abnormal: usize,
        cx: &mut Context<Self>,
    ) -> Div {
        let actions = row_actions(notes, abnormal);
        let is_bad = actions.reason.is_some();
        let fallback = if row.last_success.is_some() {
            Line {
                tone: Tone::Ok,
                text: "備份正常".to_string(),
            }
        } else {
            Line {
                tone: Tone::Muted,
                text: "尚無成功紀錄".to_string(),
            }
        };
        let muted = cx.theme().muted_foreground;
        let fact = |label: &'static str, value: AnyElement| {
            v_flex()
                .flex_1()
                .min_w_0()
                .child(div().text_xs().text_color(muted).child(label))
                .child(value)
        };
        let facts = h_flex()
            .items_start()
            .gap_2()
            .child(fact("上次成功", self.last_text(row, cx).into_any_element()))
            .child(fact(
                "下次備份",
                self.next_text(ix, row, cx).into_any_element(),
            ))
            .child(fact("上次維護", Self::maint_text(ix, row, cx)));

        v_flex()
            .relative()
            .min_w_0()
            .p(rems(PAD))
            .gap_3()
            .border_1()
            .border_color(cx.theme().border)
            .rounded(cx.theme().radius_lg)
            .child(
                v_flex()
                    .when(is_bad, |el| el.pr(rems(seal::SIZE + SEAL_GAP)))
                    .child(Self::job_name(ix, row, cx))
                    .children(self.note_line(ix, row, notes, Some(fallback), cx)),
            )
            .when(is_bad, |el| {
                el.child(seal::seal(cx).absolute().top(rems(PAD)).right(rems(PAD)))
            })
            .child(backup_grid(
                &row.name,
                &row.days,
                Back::Overview,
                CellSize::Fill(1.25),
                cx,
            ))
            .child(facts)
            .child(
                h_flex()
                    .mt_auto()
                    .justify_end()
                    .gap_1()
                    .child(Self::left_button(ix, row, &actions, false, cx))
                    .child(self.right_button(ix, row, &actions, false, cx)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::columns;
    use gpui_kit::px;

    /// 失敗代表預設視窗（寬 1360px）不是三欄，或視窗較窄時卡片裡的格子被擠壓。
    #[::core::prelude::v1::test]
    fn columns_by_width() {
        let n = |width| columns(px(width), px(20.));
        assert_eq!(n(1312.), 3);
        assert_eq!(n(1238.), 2);
        assert_eq!(n(700.), 1);
        assert_eq!(n(100.), 1);
    }
}
