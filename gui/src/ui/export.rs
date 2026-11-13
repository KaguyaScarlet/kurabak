//! 離線保存畫面（phase 2 §4.3）：把 job 的設定與 repo 密碼加密打包成 `.tar.age`。
//! 加密在 [`OpsState::start_export`] 的作業執行緒上跑，離開這個畫面也不會中斷或丟掉結果。

use std::path::PathBuf;

use gpui_kit::component::button::*;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rustic_helper::paths::Layout;
use rustic_helper::verbs::portable::{ExportPlan, export_plan};

use crate::applog;
use crate::model::secret::new_passphrase;
use crate::ui::error_panel::{ErrorPanel, error_panel};
use crate::ui::ops::{OpKind, OpsEvent, OpsState};
use crate::ui::{NavEvent, Screen};

impl EventEmitter<NavEvent> for ExportView {}

pub struct ExportView {
    layout: Option<Layout>,
    job: String,
    ops: Entity<OpsState>,
    /// None：讀取中；Err 是錯誤全文
    plan: Option<Result<ExportPlan, String>>,
    dir: Option<PathBuf>,
    pass: Entity<InputState>,
    confirm: Entity<InputState>,
    /// 選資料夾、開啟資料夾失敗的原因
    notice: Option<SharedString>,
    /// 按「建立備份包」時沒通過檢查或沒能開始的原因
    form_error: Option<SharedString>,
    /// 這個畫面開著時結束的那次建立：成功時是備份包路徑，失敗時是錯誤全文
    result: Option<Result<PathBuf, String>>,
    plan_error_view: Option<(String, Entity<ErrorPanel>)>,
    result_error_view: Option<(String, Entity<ErrorPanel>)>,
    _subs: Vec<Subscription>,
}

/// 「將打包」清單下的警告。
fn warning_text(has_rclone: bool) -> &'static str {
    if has_rclone {
        "這包東西裡有 repo 密碼與 rclone 的 OAuth token，等於整個目的地的鑰匙。"
    } else {
        "這包東西裡有 repo 密碼，等於整個目的地的鑰匙。"
    }
}

impl ExportView {
    pub fn new(
        layout: Option<Layout>,
        job: String,
        ops: Entity<OpsState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let masked = |placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).masked(true).placeholder(placeholder))
        };
        let pass = masked("備份包密碼", window, cx);
        let confirm = masked("再輸入一次", window, cx);
        let on_enter = |this: &mut Self, _: &Entity<InputState>, ev: &InputEvent, window: &mut Window, cx: &mut Context<Self>| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                this.create(window, cx);
            }
        };
        let subs = vec![
            cx.observe(&ops, |_, _, cx| cx.notify()),
            cx.subscribe_in(&ops, window, |this, _, ev: &OpsEvent, window, cx| {
                let OpsEvent::Finished { job, kind, result, .. } = ev;
                if *job != this.job || *kind != OpKind::Export {
                    return;
                }
                this.result = Some(match result {
                    Ok(()) => match this.ops.read(cx).exported(job) {
                        Some(path) => Ok(path.clone()),
                        None => Err("未回報備份包路徑（詳見 gui.log）".into()),
                    },
                    Err(e) => Err(e.clone()),
                });
                if matches!(this.result, Some(Ok(_))) {
                    for input in [&this.pass, &this.confirm] {
                        input.update(cx, |s, cx| s.set_value("", window, cx));
                    }
                }
                cx.notify();
            }),
            cx.subscribe_in(&pass, window, on_enter),
            cx.subscribe_in(&confirm, window, on_enter),
        ];
        let mut this = Self {
            layout,
            job,
            ops,
            plan: None,
            dir: None,
            pass,
            confirm,
            notice: None,
            form_error: None,
            result: None,
            plan_error_view: None,
            result_error_view: None,
            _subs: subs,
        };
        this.load_plan(cx);
        this
    }

    fn load_plan(&mut self, cx: &mut Context<Self>) {
        let Some(layout) = self.layout.clone() else {
            self.plan = Some(Err("找不到資料目錄，無法讀取 job".into()));
            return;
        };
        let job = self.job.clone();
        cx.spawn(async move |this, cx| {
            let plan = cx
                .background_spawn({
                    let job = job.clone();
                    async move { export_plan(&layout, &job) }
                })
                .await
                .map_err(|e| format!("無法列出要打包的檔案\n{e:#}"));
            if let Err(e) = &plan {
                applog::line(&format!("{job}：{}", e.replace('\n', "：")));
            }
            this.update(cx, |this, cx| {
                this.plan = Some(plan);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn exporting(&self, cx: &App) -> bool {
        self.ops.read(cx).exporting(&self.job)
    }

    fn set_notice(&mut self, msg: String, cx: &mut Context<Self>) {
        applog::line(&msg);
        self.notice = Some(msg.into());
        cx.notify();
    }

    fn pick_dir(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("存放備份包的資料夾".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let res = picked.await;
            this.update(cx, |this, cx| match res {
                Ok(Ok(Some(dirs))) => {
                    if let Some(dir) = dirs.into_iter().next() {
                        this.dir = Some(dir);
                        this.notice = None;
                        this.form_error = None;
                        cx.notify();
                    }
                }
                Ok(Ok(None)) => {}
                Ok(Err(e)) => this.set_notice(format!("無法開啟資料夾選擇視窗：{e:#}"), cx),
                Err(_) => this.set_notice("資料夾選擇視窗沒有回應".into(), cx),
            })
            .ok();
        })
        .detach();
    }

    fn create(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if self.exporting(cx) {
            return;
        }
        let fail = |this: &mut Self, msg: &str, cx: &mut Context<Self>| {
            this.form_error = Some(msg.to_string().into());
            cx.notify();
        };
        if !matches!(self.plan, Some(Ok(_))) {
            return fail(self, "讀不到要打包的檔案，無法建立", cx);
        }
        let Some(dir) = self.dir.clone() else {
            return fail(self, "請先選擇資料夾", cx);
        };
        let (a, b) = (self.pass.read(cx).value(), self.confirm.read(cx).value());
        let passphrase = match new_passphrase(&a, &b) {
            Ok(p) => p,
            Err(e) => return fail(self, e, cx),
        };
        self.form_error = None;
        self.result = None;
        let job = self.job.clone();
        let res = self.ops.update(cx, |ops, cx| ops.start_export(job, dir, passphrase, cx));
        if let Err(e) = res {
            fail(self, &format!("未開始：{e}"), cx);
        }
        cx.notify();
    }

    fn open_folder(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let dir = path.parent().map(PathBuf::from).unwrap_or(path);
        if let Err(e) = super::open_path(&dir) {
            self.set_notice(format!("無法開啟 {}：{e}", dir.display()), cx);
        }
    }

    /// 錯誤框依內容建立或沿用（內容不變就保留選取狀態）。
    fn sync_panel(
        slot: &mut Option<(String, Entity<ErrorPanel>)>,
        text: Option<String>,
        window: &mut Window,
        cx: &mut App,
    ) {
        *slot = text.map(|text| match slot.take() {
            Some((k, p)) if k == text => (k, p),
            _ => {
                let panel = error_panel(&text, window, cx);
                (text, panel)
            }
        });
    }

    fn top_bar(&self, cx: &mut Context<Self>) -> Div {
        let job = self.job.clone();
        h_flex()
            .gap_2()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                Button::new("back")
                    .flex_shrink_0()
                    .small()
                    .label("← 返回")
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(NavEvent::Go(Screen::Job(job.clone())))
                    })),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .font_weight(FontWeight::BOLD)
                    .child(format!("{}：離線保存", self.job)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .text_color(cx.theme().warning)
                    .truncate()
                    .children(self.notice.clone()),
            )
    }

    fn plan_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, warn) = (theme.muted_foreground, theme.warning);
        match &self.plan {
            None => div().text_color(muted).child("讀取中…").into_any_element(),
            Some(Err(_)) => match &self.plan_error_view {
                Some((_, panel)) => panel.clone().into_any_element(),
                None => div().into_any_element(),
            },
            Some(Ok(plan)) => v_flex()
                .gap_1()
                .child(div().font_weight(FontWeight::SEMIBOLD).child("將打包"))
                .children(plan.members.iter().map(|(name, path)| {
                    h_flex()
                        .gap_3()
                        .child(div().w(px(180.)).flex_shrink_0().child(name.clone()))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_color(muted)
                                .truncate()
                                .child(path.display().to_string()),
                        )
                }))
                .child(
                    h_flex()
                        .pt_1()
                        .gap_1()
                        .text_color(warn)
                        .child("⚠")
                        .child(warning_text(plan.has_rclone)),
                )
                .into_any_element(),
        }
    }

    fn result_section(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        match self.result.as_ref()? {
            Ok(path) => {
                let path = path.clone();
                Some(
                    v_flex()
                        .gap_2()
                        .p_3()
                        .border_1()
                        .rounded_md()
                        .border_color(cx.theme().success)
                        .child(
                            div()
                                .text_color(cx.theme().success)
                                .child("✔ 已建立備份包"),
                        )
                        .child(div().child(path.display().to_string()))
                        .child(
                            h_flex().child(
                                Button::new("open-folder")
                                    .small()
                                    .label("開啟所在資料夾")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_folder(path.clone(), cx)
                                    })),
                            ),
                        )
                        .into_any_element(),
                )
            }
            Err(_) => self
                .result_error_view
                .as_ref()
                .map(|(_, panel)| panel.clone().into_any_element()),
        }
    }
}

impl Render for ExportView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let plan_err = match &self.plan {
            Some(Err(e)) => Some(e.clone()),
            _ => None,
        };
        Self::sync_panel(&mut self.plan_error_view, plan_err, window, cx);
        let result_err = match &self.result {
            Some(Err(e)) => Some(format!("建立備份包失敗\n{e}")),
            _ => None,
        };
        Self::sync_panel(&mut self.result_error_view, result_err, window, cx);

        let exporting = self.exporting(cx);
        let theme = cx.theme();
        let (muted, warn) = (theme.muted_foreground, theme.warning);
        let dir_text = match &self.dir {
            Some(d) => div().min_w_0().truncate().child(d.display().to_string()),
            None => div().text_color(muted).child("尚未選擇"),
        };
        let field = |label: &'static str, input: &Entity<InputState>| {
            h_flex()
                .gap_3()
                .child(div().w(px(96.)).flex_shrink_0().child(label))
                .child(
                    div()
                        .w(px(320.))
                        .child(Input::new(input).mask_toggle().disabled(exporting)),
                )
        };

        let form = v_flex()
            .gap_3()
            .child(
                h_flex()
                    .gap_3()
                    .child(div().w(px(96.)).flex_shrink_0().child("目的資料夾"))
                    .child(
                        Button::new("pick-dir")
                            .small()
                            .flex_shrink_0()
                            .label("選擇資料夾…")
                            .disabled(exporting)
                            .on_click(cx.listener(|this, _, window, cx| this.pick_dir(window, cx))),
                    )
                    .child(dir_text),
            )
            .child(field("備份包密碼", &self.pass))
            .child(field("再輸入一次", &self.confirm))
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child("這個密碼不會存在任何地方。忘了就解不開這個檔案。"),
            )
            .child(
                h_flex()
                    .gap_3()
                    .child(
                        Button::new("create")
                            .small()
                            .primary()
                            .label(if exporting { "加密中…" } else { "建立備份包" })
                            .loading(exporting)
                            .disabled(exporting || !matches!(self.plan, Some(Ok(_))))
                            .on_click(cx.listener(|this, _, window, cx| this.create(window, cx))),
                    )
                    .when_some(self.form_error.clone(), |el, e| {
                        el.child(div().text_color(warn).child(e))
                    }),
            );

        let body = v_flex()
            .gap_3()
            .p_3()
            .max_w(px(760.))
            .child(
                v_flex()
                    .gap_2()
                    .p_3()
                    .border_1()
                    .rounded_md()
                    .border_color(cx.theme().border)
                    .child(self.plan_section(cx)),
            )
            .child(
                v_flex()
                    .p_3()
                    .border_1()
                    .rounded_md()
                    .border_color(cx.theme().border)
                    .child(form),
            )
            .children(self.result_section(cx));

        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .text_sm()
            .child(self.top_bar(cx))
            .child(
                div()
                    .id("export-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            )
    }
}
