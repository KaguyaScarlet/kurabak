//! 首頁：每個 job 一張卡片（mockup 版面 A）。資料只讀本機檔案。

use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::component::button::*;
use gpui_kit::component::progress::Progress;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::civil::DateTime;
use rustic_helper::paths::Layout;

use crate::applog;
use crate::model::card::{
    JobCard, Outcome, ScheduleState, StatusState, copy_text, failure_detail, failures, load_cards,
    relative,
};
use crate::model::query::human_size;
use crate::ui::actions::{self, Finished, OpEvent, OpKind, Ops};
use crate::ui::error_panel::{ErrorPanel, error_panel};

const REFRESH_EVERY: Duration = Duration::from_secs(30);
const TIME_FORMAT: &str = "%Y-%m-%d %H:%M";

#[derive(Debug, Clone, PartialEq)]
pub enum HomeEvent {
    OpenRestore(String),
    Usage(String),
    Backup(String),
    Verify(String),
}

impl EventEmitter<HomeEvent> for Home {}

pub struct Home {
    layout: Option<Layout>,
    cards: Vec<JobCard>,
    loaded_at: DateTime,
    load_error: Option<String>,
    error_view: Option<(String, Entity<ErrorPanel>)>,
    loading: bool,
    /// 讀取中又被要求重新讀取：讀取開始後才寫入的 status.toml 要再讀一次
    reload_again: bool,
    ops: Ops,
    /// 「詳細」打開的錯誤面板
    detail: Option<Entity<ErrorPanel>>,
    notice: Option<SharedString>,
    _poll: Task<()>,
    _activation: Subscription,
}

fn now() -> DateTime {
    jiff::Zoned::now().datetime()
}

impl Home {
    pub fn new(
        layout: anyhow::Result<Layout>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (layout, load_error) = match layout {
            Ok(l) => (Some(l), None),
            Err(e) => {
                let msg = format!("{e:#}");
                applog::line(&format!("找不到資料目錄：{msg}"));
                (None, Some(msg))
            }
        };
        let poll = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(REFRESH_EVERY).await;
                if this.update(cx, |this, cx| this.refresh(cx)).is_err() {
                    break;
                }
            }
        });
        let activation = cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.refresh(cx);
            }
        });
        let mut this = Self {
            layout,
            cards: vec![],
            loaded_at: now(),
            load_error,
            error_view: None,
            loading: false,
            reload_again: false,
            ops: Ops::default(),
            detail: None,
            notice: None,
            _poll: poll,
            _activation: activation,
        };
        this.refresh(cx);
        this
    }

    /// 重新讀所有 job 的本機狀態。Windows 上會為每個 job 經 COM 查一次工作排程器
    /// （`schedule::exists`），所以放到背景執行。
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(layout) = self.layout.clone() else {
            return;
        };
        if self.loading {
            self.reload_again = true;
            return;
        }
        self.loading = true;
        cx.spawn(async move |this, cx| {
            let at = now();
            let res = cx
                .background_spawn(async move { load_cards(&layout, at) })
                .await;
            this.update(cx, |this, cx| {
                this.loading = false;
                this.loaded_at = at;
                if std::mem::take(&mut this.reload_again) {
                    this.refresh(cx);
                }
                match res {
                    Ok(cards) => {
                        this.cards = cards;
                        this.load_error = None;
                    }
                    Err(e) => {
                        let msg = format!("{e:#}");
                        if this.load_error.as_deref() != Some(msg.as_str()) {
                            applog::line(&format!("讀取 job 清單失敗：{msg}"));
                        }
                        this.cards.clear();
                        this.load_error = Some(msg);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn ops_running(&self) -> bool {
        self.ops.any_running()
    }

    /// 該 job 已有操作在跑時不做任何事（按鈕本來就停用）。
    pub fn start_op(&mut self, job: String, kind: OpKind, cx: &mut Context<Self>) {
        let Some(layout) = self.layout.clone() else {
            return;
        };
        if !self.ops.start(&job, kind) {
            return;
        }
        cx.notify();
        let rx = match actions::spawn(layout, job.clone(), kind) {
            Ok(rx) => rx,
            Err(e) => {
                let msg = format!("無法建立執行緒：{e}");
                applog::line(&format!("{job}：{}{msg}", kind.label()));
                self.on_op_event(&job, OpEvent::Done(Err(msg)), cx);
                return;
            }
        };
        cx.spawn(async move |this, cx| {
            while let Ok(ev) = rx.recv().await {
                let done = matches!(ev, OpEvent::Done(_));
                if this.update(cx, |this, cx| this.on_op_event(&job, ev, cx)).is_err() || done {
                    return;
                }
            }
            let msg = "執行緒意外結束，沒有回報結果（gui.log 可能有 panic 訊息）".to_string();
            this.update(cx, |this, cx| this.on_op_event(&job, OpEvent::Done(Err(msg)), cx))
                .ok();
        })
        .detach();
    }

    fn on_op_event(&mut self, job: &str, ev: OpEvent, cx: &mut Context<Self>) {
        if self.ops.apply(job, ev) {
            self.refresh(cx);
        }
        cx.notify();
    }

    fn show_detail(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(card) = self.cards.iter().find(|c| c.name == name) else {
            return;
        };
        let fails = failures(card);
        let live = self.ops.finished(&card.name);
        let mut parts: Vec<String> = live.and_then(Finished::failure_detail).into_iter().collect();
        if !fails.is_empty() {
            parts.push(failure_detail(&fails));
        }
        let summary = live
            .and_then(Finished::failure_line)
            .or_else(|| fails.first().map(|f| f.line()))
            .unwrap_or_default();
        let panel = error_panel(
            &format!("{}：{summary}", card.name),
            &parts.join("\n\n"),
            window,
            cx,
        );
        self.detail = Some(panel);
        cx.notify();
    }

    pub fn set_notice(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.notice = Some(text.into());
        cx.notify();
    }

    fn open_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if let Err(e) = super::open_path(&path) {
            let msg = format!("無法開啟 {}：{e}", path.display());
            applog::line(&msg);
            self.set_notice(msg, cx);
        }
    }

    fn render_card(&self, ix: usize, card: &JobCard, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (ok, bad, warn, muted, fg) = (
            theme.success,
            theme.danger,
            theme.warning,
            theme.muted_foreground,
            theme.foreground,
        );
        let now = self.loaded_at;
        let mut lines: Vec<AnyElement> = vec![];
        let line = |text: String, color: Hsla| -> AnyElement {
            div()
                .min_w_0()
                .text_color(color)
                .child(text)
                .into_any_element()
        };
        // 長錯誤限高可捲動，不把按鈕擠出卡片（設計 §8.6）
        let reason = |id: (&'static str, usize), text: String, color: Hsla| -> AnyElement {
            div()
                .id(id)
                .min_w_0()
                .max_h(px(72.))
                .overflow_y_scroll()
                .text_sm()
                .text_color(color)
                .child(text)
                .into_any_element()
        };

        if let Some(e) = &card.config_error {
            let text = format!("設定檔讀取失敗：{e}");
            lines.push(reason(("config-error", ix), text, bad));
        }

        match &card.status {
            StatusState::Broken(e) => {
                let text = format!("狀態未知：{e}");
                lines.push(reason(("status-error", ix), text, bad));
            }
            StatusState::Ok | StatusState::Missing => {
                let label = if card.backup_is_seed {
                    "備份（seed）"
                } else {
                    "備份"
                };
                match &card.backup {
                    None => lines.push(line("⚠ 還沒備份過".into(), warn)),
                    Some(o) => {
                        let color = if o.ok { ok } else { bad };
                        lines.push(line(outcome_text(label, o, now), color));
                        if let Some(r) = &o.reason {
                            lines.push(reason(("backup-reason", ix), r.clone(), bad));
                        }
                        if let Some(due) = card.overdue_since {
                            lines.push(line(
                                format!(
                                    "⚠ {}（應於 {} 執行）",
                                    relative(o.finished, now),
                                    due.strftime(TIME_FORMAT)
                                ),
                                warn,
                            ));
                        }
                    }
                }
                for (label, o, id) in [
                    ("維護", &card.maintain, "maintain-reason"),
                    ("verify", &card.verify, "verify-reason"),
                ] {
                    match o {
                        None => lines.push(line(format!("{label}　還沒跑過"), muted)),
                        Some(o) => {
                            lines.push(line(
                                outcome_text(label, o, now),
                                if o.ok { ok } else { bad },
                            ));
                            if let Some(r) = &o.reason {
                                lines.push(reason((id, ix), r.clone(), bad));
                            }
                        }
                    }
                }
            }
        }

        let (schedule, color) = match &card.schedule {
            ScheduleState::Unsupported => ("此平台不支援排程".to_string(), muted),
            ScheduleState::NotRegistered => ("排程未註冊".to_string(), warn),
            ScheduleState::Unknown => ("已註冊排程，但 helper.toml 讀不到".to_string(), warn),
            ScheduleState::Next(t) => (format!("下次備份 {}", t.strftime(TIME_FORMAT)), muted),
        };
        lines.push(line(schedule, color));

        let running = self.ops.running(&card.name);
        if let Some(run) = running {
            match run.kind {
                OpKind::Usage => lines.push(line("查詢空間用量中…".into(), muted)),
                OpKind::Backup => {
                    let text = match run.progress {
                        Some(p) => format!(
                            "備份中 {:.0}%（{} / {}）",
                            p.percent,
                            human_size(p.bytes_done),
                            human_size(p.total_bytes)
                        ),
                        None => "備份中，準備中…".into(),
                    };
                    lines.push(line(text, muted));
                    let bar = Progress::new(("backup-progress", ix));
                    lines.push(match run.progress {
                        Some(p) => bar.value(p.percent as f32).into_any_element(),
                        None => bar.loading(true).into_any_element(),
                    });
                }
                OpKind::Verify => {
                    lines.push(line("verify 中…".into(), muted));
                    lines.push(
                        div()
                            .id(("verify-lines", ix))
                            .min_w_0()
                            .max_h(px(96.))
                            .overflow_y_scroll()
                            .text_sm()
                            .children(run.lines.iter().map(|l| div().child(l.clone())))
                            .into_any_element(),
                    );
                }
            }
        }
        let live = self.ops.finished(&card.name);
        match live {
            Some(Finished::Usage(u)) => lines.push(line(
                format!("空間用量 {}，{} 個快照", human_size(u.bytes), u.snapshots),
                fg,
            )),
            Some(f) => {
                if let Some(text) = f.failure_line() {
                    lines.push(reason(("live-error", ix), format!("✘ {text}"), bad));
                }
            }
            None => {}
        }

        let fails = failures(card);
        let live_failure = live.and_then(Finished::failure_line);
        let failed = !fails.is_empty() || live_failure.is_some();
        let busy = running.is_some();
        let usage_label = match running {
            Some(r) if r.kind == OpKind::Usage => "讀取中…",
            _ => "空間用量",
        };
        let log = card_log(card);
        let name = card.name.clone();
        let emit = |ev: fn(String) -> HomeEvent| {
            let name = name.clone();
            cx.listener(move |_, _, _, cx| cx.emit(ev(name.clone())))
        };

        let buttons = h_flex()
            .flex_wrap()
            .gap_1()
            .mt_2()
            .child(
                Button::new(("restore", ix))
                    .flex_shrink_0()
                    .primary()
                    .small()
                    .label("還原檔案")
                    .disabled(busy)
                    .on_click(emit(HomeEvent::OpenRestore)),
            )
            .child(
                Button::new(("usage", ix))
                    .flex_shrink_0()
                    .small()
                    .label(usage_label)
                    .disabled(busy)
                    .on_click(emit(HomeEvent::Usage)),
            )
            .child(
                Button::new(("backup", ix))
                    .flex_shrink_0()
                    .small()
                    .label("立刻備份")
                    .disabled(busy)
                    .on_click(emit(HomeEvent::Backup)),
            )
            .child(
                Button::new(("verify", ix))
                    .flex_shrink_0()
                    .small()
                    .label("verify")
                    .disabled(busy)
                    .on_click(emit(HomeEvent::Verify)),
            )
            .child(
                Button::new(("log", ix))
                    .flex_shrink_0()
                    .small()
                    .label("看 log")
                    .disabled(log.is_none())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(p) = log.clone() {
                            this.open_path(p, cx);
                        }
                    })),
            )
            .when(failed, |row| {
                let mut text = copy_text(&card.name, &fails);
                if let Some(l) = &live_failure {
                    text.insert_str(card.name.len(), &format!("\n{l}"));
                }
                let name = card.name.clone();
                row.child(
                    Button::new(("detail", ix))
                        .flex_shrink_0()
                        .small()
                        .label("詳細")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.show_detail(&name, window, cx)
                        })),
                )
                .child(
                    Button::new(("copy", ix))
                        .flex_shrink_0()
                        .small()
                        .label("複製錯誤")
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()))
                        }),
                )
            });

        v_flex()
            .min_w_0()
            .gap_1()
            .p_3()
            .border_1()
            .rounded_lg()
            .border_color(if failed { bad } else { cx.theme().border })
            .child(
                div()
                    .min_w_0()
                    .font_weight(FontWeight::BOLD)
                    .child(card.name.clone()),
            )
            .children(lines)
            .child(buttons)
    }
}

fn outcome_text(label: &str, o: &Outcome, now: DateTime) -> String {
    let mark = if o.ok { "✔" } else { "✘" };
    let tail = if o.ok { "" } else { " 失敗" };
    format!(
        "{mark} {label}　{}（{}）{tail}",
        o.finished.strftime(TIME_FORMAT),
        relative(o.finished, now)
    )
}

/// 「看 log」開哪個檔：失敗那一項的 log 優先，否則依備份、維護、verify 的順序取第一個有 log 的。
fn card_log(card: &JobCard) -> Option<PathBuf> {
    let all = [&card.backup, &card.maintain, &card.verify];
    let with_log = || {
        all.iter()
            .filter_map(|o| o.as_ref())
            .filter(|o| o.log.is_some())
    };
    with_log()
        .find(|o| !o.ok)
        .or_else(|| with_log().next())
        .and_then(|o| o.log.clone())
}

impl Render for Home {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(err) = &self.load_error {
            if self.error_view.as_ref().map(|(k, _)| k) != Some(err) {
                let panel = error_panel("讀不到 job 清單", err, window, cx);
                self.error_view = Some((err.clone(), panel));
            }
        } else {
            self.error_view = None;
        }

        let root = self.layout.as_ref().map(|l| l.root().to_path_buf());
        let bar = h_flex()
            .gap_2()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .flex_shrink_0()
                    .font_weight(FontWeight::BOLD)
                    .child("rustic-helper"),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .truncate()
                    .children(self.notice.clone()),
            )
            .child(
                Button::new("refresh")
                    .flex_shrink_0()
                    .small()
                    .label("重新整理")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.ops.clear_finished();
                        this.refresh(cx);
                    })),
            )
            .when_some(root, |bar, root| {
                bar.child(
                    Button::new("open-root")
                        .flex_shrink_0()
                        .small()
                        .label("開啟 log 資料夾")
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.open_path(root.clone(), cx)),
                        ),
                )
            });

        let body: AnyElement = if let Some((_, panel)) = &self.error_view {
            div().p_3().child(panel.clone()).into_any_element()
        } else if self.cards.is_empty() {
            let text = if self.loading {
                "讀取中…"
            } else {
                "還沒有任何 job，請先用 rustic-helper new 建立"
            };
            div()
                .p_3()
                .text_color(cx.theme().muted_foreground)
                .child(text)
                .into_any_element()
        } else {
            let cards: Vec<AnyElement> = self
                .cards
                .iter()
                .enumerate()
                .map(|(ix, c)| self.render_card(ix, c, cx).into_any_element())
                .collect();
            let detail = self.detail.as_ref().map(|panel| {
                v_flex()
                    .gap_1()
                    .px_3()
                    .pt_3()
                    .child(panel.clone())
                    .child(
                        h_flex().justify_end().child(
                            Button::new("close-detail")
                                .small()
                                .label("關閉詳細")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.detail = None;
                                    cx.notify();
                                })),
                        ),
                    )
            });
            v_flex()
                .children(detail)
                .child(div().grid().grid_cols(3).gap_3().p_3().children(cards))
                .into_any_element()
        };

        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(bar)
            .child(
                div()
                    .id("cards")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::datetime;

    fn outcome(ok: bool, log: Option<&str>) -> Outcome {
        Outcome {
            finished: datetime(2026, 11, 6, 3, 0, 0, 0),
            ok,
            reason: (!ok).then(|| "壞了".to_string()),
            log: log.map(PathBuf::from),
        }
    }

    fn card() -> JobCard {
        JobCard {
            name: "j".into(),
            config_error: None,
            status: StatusState::Ok,
            backup: None,
            backup_is_seed: false,
            maintain: None,
            verify: None,
            schedule: ScheduleState::Unsupported,
            overdue_since: None,
        }
    }

    /// 失敗代表「看 log」打開的是成功那一項的 log，使用者看不到失敗原因。
    #[::core::prelude::v1::test]
    fn log_button_prefers_failed_outcome() {
        let mut c = card();
        assert_eq!(card_log(&c), None);
        c.backup = Some(outcome(true, Some("b.log")));
        c.maintain = Some(outcome(false, Some("m.log")));
        assert_eq!(card_log(&c), Some(PathBuf::from("m.log")));
        c.maintain = Some(outcome(true, Some("m.log")));
        assert_eq!(card_log(&c), Some(PathBuf::from("b.log")));
    }

    /// 失敗代表卡片上的結果行少了成敗符號、時間或相對時間，或失敗沒有標出「失敗」。
    #[::core::prelude::v1::test]
    fn outcome_line_text() {
        let now = datetime(2026, 11, 6, 8, 0, 0, 0);
        assert_eq!(
            outcome_text("備份", &outcome(true, None), now),
            "✔ 備份　2026-11-06 03:00（5 小時前）"
        );
        assert_eq!(
            outcome_text("維護", &outcome(false, None), now),
            "✘ 維護　2026-11-06 03:00（5 小時前） 失敗"
        );
    }
}
