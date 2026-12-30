//! 清單與卡片共用的內容：名稱、說明、時間與按鈕。

use gpui_kit::component::button::*;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use kurabak_core::history::TaskKind;

use super::{Overview, backup_run_label, next_backup_text, run_button};
use crate::model::attention::{Note, RightButton, RowActions, right_button};
use crate::model::overview::{JobRow, Line, RowLink, maint_short, maint_text, when_text};
use crate::ui::grid::tone_color;
use crate::ui::ops::OpKind;
use crate::ui::scheduler;
use crate::ui::{Back, Screen};

/// 點下說明、維護欄或「查看原因」前往的畫面。
fn link_screen(job: &str, link: &RowLink) -> Screen {
    match link {
        RowLink::Task(id) => Screen::Tasks {
            job: Some(job.to_string()),
            select: Some(id.clone()),
            back: Back::Overview,
        },
        RowLink::Job => Screen::Job(job.to_string()),
    }
}

/// `plain`：無框、次要文字色。
fn row_button(id: impl Into<ElementId>, plain: bool, cx: &App) -> Button {
    Button::new(id).small().when(plain, |b| {
        b.ghost()
            .border_1()
            .border_color(cx.theme().transparent)
            .text_color(cx.theme().muted_foreground)
    })
}

impl Overview {
    pub(super) fn job_name(ix: usize, row: &JobRow, cx: &mut Context<Self>) -> AnyElement {
        let full = row.name.clone();
        h_flex()
            .child(
                div()
                    .id(("job", ix))
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::BOLD)
                    .cursor_pointer()
                    .hover(|s| s.underline())
                    .child(row.name.clone())
                    .tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx))
                    .on_click(cx.listener(Self::go(Screen::Job(row.name.clone())))),
            )
            .into_any_element()
    }

    /// 名稱下方的一行說明：`notes` 的第一項，提示列出全部；沒有時為 `fallback`。
    pub(super) fn note_line(
        &self,
        ix: usize,
        row: &JobRow,
        notes: &[Note],
        fallback: Option<Line>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let Some(first) = notes.first() else {
            return fallback.map(|l| {
                div()
                    .text_xs()
                    .truncate()
                    .text_color(tone_color(l.tone, cx))
                    .child(l.text)
                    .into_any_element()
            });
        };
        let color = if first.kind.bad() {
            cx.theme().danger
        } else {
            cx.theme().warning
        };
        let all = notes
            .iter()
            .map(|n| n.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let el = div()
            .id(("note", ix))
            .text_xs()
            .truncate()
            .text_color(color)
            .cursor_pointer()
            .hover(|s| s.underline())
            .child(first.text.clone())
            .tooltip(move |window, cx| Tooltip::new(all.clone()).build(window, cx))
            .on_click(cx.listener(Self::go(link_screen(&row.name, &first.link))));
        Some(el.into_any_element())
    }

    pub(super) fn last_text(&self, row: &JobRow, cx: &App) -> Div {
        let (color, text) = match row.last_success {
            Some(t) if row.stale => (cx.theme().warning, when_text(t, self.loaded_at)),
            Some(t) => (cx.theme().foreground, when_text(t, self.loaded_at)),
            None => (cx.theme().muted_foreground, "尚無成功紀錄".to_string()),
        };
        div().text_color(color).child(text)
    }

    pub(super) fn next_text(&self, ix: usize, row: &JobRow, cx: &App) -> Stateful<Div> {
        let view = scheduler::slot(cx, &row.name, TaskKind::Backup);
        let (tone, text, detail) =
            next_backup_text(view.as_ref(), scheduler::health(cx), self.loaded_at);
        div()
            .id(("next-backup", ix))
            .line_clamp(2)
            .text_color(tone.map_or(cx.theme().foreground, |t| tone_color(t, cx)))
            .child(text)
            .when_some(detail, |el, detail| {
                el.tooltip(move |window, cx| Tooltip::new(detail.clone()).build(window, cx))
            })
    }

    /// 上次維護：可點時，提示為完整的原因。
    pub(super) fn maint_text(ix: usize, row: &JobRow, cx: &mut Context<Self>) -> AnyElement {
        let (line, link) = maint_short(&row.maint);
        let el = div().text_color(tone_color(line.tone, cx)).child(line.text);
        let Some(link) = link else {
            return el.into_any_element();
        };
        let (full, _) = maint_text(&row.maint, row.maint_schedule.as_deref());
        let full = full.text.trim_end_matches(" ›").to_string();
        // 外層撐滿欄寬，可點的範圍與底線只在文字上
        h_flex()
            .child(
                el.id(("maint", ix))
                    .cursor_pointer()
                    .hover(|s| s.underline())
                    .tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx))
                    .on_click(cx.listener(Self::go(link_screen(&row.name, &link)))),
            )
            .into_any_element()
    }

    /// 「查看原因」；沒有異常時為「還原」。
    pub(super) fn left_button(
        ix: usize,
        row: &JobRow,
        actions: &RowActions,
        plain: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (id, label, screen) = match &actions.reason {
            Some(link) => ("reason", "查看原因", link_screen(&row.name, link)),
            None => ("restore", "還原", Screen::Restore(row.name.clone())),
        };
        row_button((id, ix), plain, cx)
            .label(label)
            .on_click(cx.listener(Self::go(screen)))
            .into_any_element()
    }

    /// 「立即備份」或「立即維護」（排程等待中時改為 `排程等待中`）；執行中時改為進度按鈕，
    /// 點下去進執行紀錄並選取該任務。
    pub(super) fn right_button(
        &self,
        ix: usize,
        row: &JobRow,
        actions: &RowActions,
        plain: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let gui = self.ops.read(cx).running(&row.name);
        let running = gui.and_then(|r| match r.kind {
            OpKind::Backup => Some(TaskKind::Backup),
            OpKind::Maintain => Some(TaskKind::Maintain),
            _ => None,
        });
        let kind = match right_button(actions.start, running) {
            RightButton::Start(kind) => kind,
            RightButton::Running(kind) => {
                let (label, pct) = if kind == TaskKind::Backup {
                    backup_run_label(gui.and_then(|r| r.progress), gui.and_then(|r| r.retry_at))
                } else {
                    ("⟳ 維護中".to_string(), 0.)
                };
                // 執行中標記在作業執行緒建立任務後才出現；還沒重讀到時進執行紀錄不選取
                let task = row.running.iter().find(|t| t.kind == kind);
                let screen = Screen::Tasks {
                    job: Some(row.name.clone()),
                    select: task.map(|t| t.id.clone()),
                    back: Back::Overview,
                };
                return run_button(("run", ix), label, pct, screen, cx);
            }
        };
        let (idle, op) = if kind == TaskKind::Maintain {
            ("立即維護", OpKind::Maintain)
        } else {
            ("立即備份", OpKind::Backup)
        };
        let name = row.name.clone();
        row_button(("start", ix), plain, cx)
            .when(actions.primary, |b| b.primary())
            .label(scheduler::run_now_label(cx, &name, kind, idle))
            .on_click(cx.listener(move |this, _, _, cx| this.start_op(name.clone(), op, cx)))
            .into_any_element()
    }
}
