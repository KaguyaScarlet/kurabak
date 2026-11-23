//! 「檢查設定」的清單（設計 §4.2）：在背景跑 [`check_job`]，以 ✔／✘／· 列出結果。
//! job 頁、新增 job 精靈與匯入共用。

use gpui_kit::component::button::*;
use gpui_kit::component::*;
use gpui_kit::*;
use rustic_helper::paths::Layout;
use rustic_helper::verbs::doctor::{Check, check_job};

use crate::applog;

enum State {
    Running,
    Done(Vec<Check>),
}

pub struct ChecksView {
    layout: Layout,
    job: String,
    state: State,
    /// 每次 [`ChecksView::rerun`] 遞增；較早送出、較晚完成的結果丟掉
    seq: u64,
}

impl ChecksView {
    /// 建立後立刻開始第一次檢查。
    pub fn new(layout: Layout, job: String, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            layout,
            job,
            state: State::Done(vec![]),
            seq: 0,
        };
        this.rerun(cx);
        this
    }

    pub fn running(&self) -> bool {
        matches!(self.state, State::Running)
    }

    /// 重新檢查。`check_job` 會呼叫 rclone 與 rustic，在背景執行。
    pub fn rerun(&mut self, cx: &mut Context<Self>) {
        self.seq += 1;
        let seq = self.seq;
        self.state = State::Running;
        cx.notify();
        let (layout, job) = (self.layout.clone(), self.job.clone());
        cx.spawn(async move |this, cx| {
            let checks = cx
                .background_spawn(async move { check_job(&layout, &job) })
                .await;
            this.update(cx, |this, cx| {
                if this.seq != seq {
                    return;
                }
                let problems: Vec<&str> = checks
                    .iter()
                    .filter_map(|c| match c {
                        Check::Problem(p) => Some(p.as_str()),
                        _ => None,
                    })
                    .collect();
                if !problems.is_empty() {
                    applog::line(&format!(
                        "{}：檢查設定發現問題：{}",
                        this.job,
                        problems.join("；")
                    ));
                }
                this.state = State::Done(checks);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// 清單的純文字（✔／✘／· 前綴），給「複製」用。
    fn plain_text(checks: &[Check]) -> String {
        checks
            .iter()
            .map(|c| match c {
                Check::Ok(t) => format!("✔ {t}"),
                Check::Problem(t) => format!("✘ {t}"),
                Check::Note(t) => format!("· {t}"),
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

impl Render for ChecksView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (success, danger, muted, fg) = (
            theme.success,
            theme.danger,
            theme.muted_foreground,
            theme.foreground,
        );
        let checks = match &self.state {
            State::Running => {
                return v_flex().text_color(muted).child("檢查中…");
            }
            State::Done(c) => c,
        };
        if checks.is_empty() {
            return v_flex().text_color(muted).child("沒有檢查結果");
        }
        let rows = checks.iter().map(|c| {
            let (icon, icon_color, text, text_color) = match c {
                Check::Ok(t) => ("✔", success, t, fg),
                Check::Problem(t) => ("✘", danger, t, danger),
                Check::Note(t) => ("·", muted, t, muted),
            };
            h_flex()
                .items_start()
                .gap_2()
                .child(
                    div()
                        .w(rems(0.875))
                        .flex_shrink_0()
                        .text_color(icon_color)
                        .child(icon),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(text_color)
                        .child(text.clone()),
                )
        });
        let text = Self::plain_text(checks);
        v_flex().gap_1().children(rows).child(
            h_flex().pt_1().child(
                Button::new("copy-checks")
                    .xsmall()
                    .label("複製結果")
                    .on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()))
                    }),
            ),
        )
    }
}
