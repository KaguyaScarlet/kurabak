//! 任務頁右側的 log 檢視器（設計 §6）：每行一段可選取的文字，錯誤行標紅；
//! 搜尋時只留含關鍵字的行並標出關鍵字。
//!
//! 不虛擬化：只有畫出來的 `SelectableText` 才參與視窗選取（gpui-base 0.9
//! `text_selection.rs`：沒畫的參與者在該幀結束時移除），虛擬化列表捲出畫面的行會從
//! 拖曳選取中掉出去。畫面上只顯示 `read_log` 讀的最後 [`LOG_TAIL_BYTES`]；
//! 任務頁的「複製」另外讀整個檔案（`read_full_log`），「開啟檔案」用系統程式開啟。

use std::ops::Range;

use gpui_kit::base::SelectableText;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::model::tasks::{LOG_TAIL_BYTES, LogText, is_error_line};
use crate::theme::TINT;

/// 第一個錯誤行上方保留的行數，捲動後看得到錯誤前的脈絡。
const CONTEXT_LINES: usize = 2;

/// log 讀到之後要捲到哪裡。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Jump {
    /// 維持目前位置；原本在底部時跟著捲到底。
    Keep,
    Top,
    FirstError,
    Bottom,
}

/// 獨立的 entity，任務頁以 `AnyView::cached` 嵌入：只有 log 內容、搜尋、篩選或捲動目標改變時
/// （`cx.notify()`）才重建所有行；任務頁其他部分（列表滑過、GUI 操作的進度事件）重繪時沿用上一幀。
pub struct LogView {
    /// `None`：讀取中
    log: Option<Result<LogText, String>>,
    lines: Vec<SharedString>,
    query: String,
    only_errors: bool,
    /// 換任務時遞增，作為行元素 id 的一部分，選取狀態不沿用到另一個任務
    doc: u64,
    jump: Jump,
    /// 等捲動容器畫過一次後才捲到的行（畫面上的位置）
    pending_item: Option<usize>,
    scroll: ScrollHandle,
}

impl LogView {
    pub fn new() -> Self {
        Self {
            log: None,
            lines: vec![],
            query: String::new(),
            only_errors: false,
            doc: 0,
            jump: Jump::Top,
            pending_item: None,
            scroll: ScrollHandle::new(),
        }
    }

    /// 換成另一個任務：清掉內容，log 讀到後依 `jump` 捲動。
    pub fn reset(&mut self, jump: Jump, cx: &mut Context<Self>) {
        self.log = None;
        self.lines.clear();
        self.doc += 1;
        self.jump = jump;
        self.pending_item = None;
        self.scroll.set_offset(point(px(0.), px(0.)));
        cx.notify();
    }

    /// 搜尋字串與「僅顯示錯誤」。
    pub fn set_filter(&mut self, query: &str, only_errors: bool, cx: &mut Context<Self>) {
        if self.query != query || self.only_errors != only_errors {
            self.query = query.to_string();
            self.only_errors = only_errors;
            cx.notify();
        }
    }

    fn at_bottom(&self) -> bool {
        let max = self.scroll.max_offset().y;
        max <= px(1.) || -self.scroll.offset().y >= max - px(4.)
    }

    pub fn set(&mut self, log: Result<LogText, String>, cx: &mut Context<Self>) {
        if self.log.as_ref() == Some(&log) && self.jump == Jump::Keep {
            return;
        }
        let follow = matches!(self.log, Some(Ok(_))) && self.at_bottom();
        self.lines = match &log {
            Ok(t) => t
                .lines
                .iter()
                .map(|l| SharedString::from(l.clone()))
                .collect(),
            Err(_) => vec![],
        };
        self.log = Some(log);
        match std::mem::replace(&mut self.jump, Jump::Keep) {
            Jump::Top => self.scroll.set_offset(point(px(0.), px(0.))),
            Jump::Bottom => self.scroll.scroll_to_bottom(),
            Jump::FirstError => {
                let visible = visible_lines(&self.lines, &self.query, self.only_errors);
                self.pending_item =
                    first_error(&self.lines, &visible).map(|ix| ix.saturating_sub(CONTEXT_LINES));
            }
            Jump::Keep => {
                if follow {
                    self.scroll.scroll_to_bottom();
                }
            }
        }
        cx.notify();
    }
}

impl Render for LogView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // ScrollHandle 捲到某一行時用的是捲動容器上一幀的位置（gpui div.rs
        // `scroll_to_active_item`）；容器還沒畫過時位置為 0，捲出來會差一個容器頂端的距離。
        if let Some(ix) = self.pending_item {
            if self.scroll.bounds().size.height > px(0.) {
                self.scroll.scroll_to_top_of_item(ix);
                self.pending_item = None;
            } else {
                window.request_animation_frame();
            }
        }
        let theme = cx.theme();
        let message = |text: SharedString, color: Hsla| {
            vec![
                div()
                    .px_2()
                    .text_color(color)
                    .child(text)
                    .into_any_element(),
            ]
        };
        let (query, only_errors) = (self.query.as_str(), self.only_errors);
        let visible = visible_lines(&self.lines, query, only_errors);
        let (danger, mark) = (theme.danger, theme.yellow.opacity(0.45));
        // 讀取中與錯誤訊息也放在同一個捲動容器裡，讀到 log 之前容器就有位置（見上方 pending_item）
        let rows: Vec<AnyElement> = match &self.log {
            None => message("讀取中…".into(), theme.muted_foreground),
            Some(Err(e)) => message(e.clone().into(), danger),
            Some(Ok(_)) if visible.is_empty() => {
                message("無符合條件的行".into(), theme.muted_foreground)
            }
            Some(Ok(_)) => visible
                .iter()
                .map(|&ix| line_element(ix, &self.lines[ix], query, danger, mark))
                .collect(),
        };
        let truncated = matches!(&self.log, Some(Ok(t)) if t.truncated);
        let body = div()
            .id(("log", self.doc as usize))
            .size_full()
            .py_1()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .font_family(theme.mono_font_family.clone())
            .text_xs()
            .children(rows);
        v_flex()
            .size_full()
            .gap_1()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .border_1()
                    .rounded_md()
                    .border_color(theme.border)
                    .bg(theme.secondary)
                    .child(body),
            )
            // 不得移到捲動容器上方：讀到 log 的那一幀容器會被往下推，捲到錯誤行的位置會差一行
            //（見上方 pending_item）
            .when(truncated, |col| {
                col.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!(
                            "（log 過長，僅顯示最後 {} KiB；完整內容請開啟上方的檔案）",
                            LOG_TAIL_BYTES / 1024
                        )),
                )
            })
    }
}

/// 一行 log。關鍵字的底色畫在同一段文字的透明副本上，疊在可選取文字的下面：
/// `SelectableText` 沒有設定 highlight 的方法。
///
/// 每行各自一個選取參與者，以 `document_order` = 行號排序。不得改為所有行共用一個
/// `TextSelectionHandle`：gpui-base 0.9 以 handle 的 entity id 為鍵登記參與者並快取
/// 複製文字（`text_selection.rs` 的 `register_quietly`、`update_runs`），共用時只剩最後畫的那一行。
fn line_element(
    ix: usize,
    text: &SharedString,
    query: &str,
    danger: Hsla,
    mark: Hsla,
) -> AnyElement {
    let ranges = match_ranges(text, query);
    let marks = (!ranges.is_empty()).then(|| {
        let style = HighlightStyle {
            background_color: Some(mark),
            ..Default::default()
        };
        div()
            .absolute()
            .top_0()
            .left_0()
            .w_full()
            .text_color(transparent_black())
            .child(
                StyledText::new(text.clone())
                    .with_highlights(ranges.into_iter().map(|r| (r, style))),
            )
    });
    let err = is_error_line(text);
    div()
        .px_2()
        .when(err, |d| d.bg(danger.opacity(TINT)).text_color(danger))
        .child(
            div().relative().children(marks).child(
                SelectableText::new(("log-line", ix), text.clone()).document_order(ix as u64),
            ),
        )
        .into_any_element()
}

/// 畫面上要顯示的行（`lines` 的索引）：`only_errors` 時只留錯誤行，`query` 非空白時只留含關鍵字的行。
pub fn visible_lines(lines: &[SharedString], query: &str, only_errors: bool) -> Vec<usize> {
    let q = lowered(query);
    lines
        .iter()
        .enumerate()
        .filter(|(_, l)| !only_errors || is_error_line(l))
        .filter(|(_, l)| q.is_empty() || first_match(l, 0, &q).is_some())
        .map(|(i, _)| i)
        .collect()
}

/// `visible` 中第一個錯誤行的位置。
pub fn first_error(lines: &[SharedString], visible: &[usize]) -> Option<usize> {
    visible.iter().position(|&i| is_error_line(&lines[i]))
}

/// `line` 中所有符合 `query`（去掉前後空白、不分大小寫）的位元組範圍，不重疊。
pub fn match_ranges(line: &str, query: &str) -> Vec<Range<usize>> {
    let q = lowered(query);
    let mut out = vec![];
    if q.is_empty() {
        return out;
    }
    let mut from = 0;
    while let Some(r) = first_match(line, from, &q) {
        from = r.end;
        out.push(r);
    }
    out
}

fn lowered(query: &str) -> Vec<char> {
    query.trim().chars().flat_map(char::to_lowercase).collect()
}

fn first_match(line: &str, from: usize, q: &[char]) -> Option<Range<usize>> {
    line[from..]
        .char_indices()
        .find_map(|(off, _)| match_at(line, from + off, q).map(|end| from + off..end))
}

/// 從 `at` 開始符合時回傳結尾位置；結尾一定在字元邊界上。
fn match_at(line: &str, at: usize, q: &[char]) -> Option<usize> {
    let mut want = q.iter();
    for (off, c) in line[at..].char_indices() {
        for lc in c.to_lowercase() {
            if want.next() != Some(&lc) {
                return None;
            }
        }
        if want.len() == 0 {
            return Some(at + off + c.len_utf8());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(v: &[&str]) -> Vec<SharedString> {
        v.iter()
            .map(|s| SharedString::from(s.to_string()))
            .collect()
    }

    /// 失敗代表搜尋漏掉大小寫不同的符合、中文關鍵字標錯位置（位元組範圍切在字元中間會 panic），
    /// 或重疊、空白的關鍵字被當成符合。
    #[::core::prelude::v1::test]
    fn match_ranges_case_insensitive_and_utf8() {
        assert_eq!(
            match_ranges("03:00 [ERROR] error", "Error"),
            vec![7..12, 14..19]
        );
        let line = "03:00 備份失敗：備份來源不存在";
        let r = match_ranges(line, " 備份 ");
        assert_eq!(r.len(), 2);
        assert_eq!(&line[r[0].clone()], "備份");
        assert_eq!(&line[r[1].clone()], "備份");
        assert_eq!(match_ranges("aaaa", "aa"), vec![0..2, 2..4]);
        assert!(match_ranges("abc", "  ").is_empty());
        assert!(match_ranges("abc", "abcd").is_empty());
    }

    /// 失敗代表「僅顯示錯誤」或搜尋留下了不該留的行，或兩者沒有同時套用。
    #[::core::prelude::v1::test]
    fn visible_lines_filter() {
        let l = lines(&[
            "03:00:01 [INFO] start",
            "03:00:02 [ERROR] rclone: quota",
            "03:00:03 [INFO] quota left",
            "03:00:04 ✘ 備份失敗",
        ]);
        assert_eq!(visible_lines(&l, "", false), [0, 1, 2, 3]);
        assert_eq!(visible_lines(&l, "", true), [1, 3]);
        assert_eq!(visible_lines(&l, "QUOTA", false), [1, 2]);
        assert_eq!(visible_lines(&l, "quota", true), [1]);
    }

    /// 失敗代表打開失敗的任務時捲到的不是第一個錯誤行，或篩選後的位置算錯。
    #[::core::prelude::v1::test]
    fn first_error_position_in_visible() {
        let l = lines(&["a", "b [ERROR] x", "c", "03:00:04 ✘ y"]);
        assert_eq!(first_error(&l, &[0, 1, 2, 3]), Some(1));
        assert_eq!(first_error(&l, &[0, 2, 3]), Some(2));
        assert_eq!(first_error(&l, &[0, 2]), None);
    }
}
