//! 匯入畫面（phase 2 §4.5）：從 `.tar.age` 備份包還原一個 job。
//! 解密（scrypt）在背景執行；執行期間不能返回，結果在更新畫面之前先寫進 gui.log。

use std::path::{Path, PathBuf};

use gpui_kit::component::button::*;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rustic_helper::paths::Layout;
use rustic_helper::verbs::portable::{Imported, import_from, is_wrong_passphrase};

use crate::applog;
use crate::ui::checks::ChecksView;
use crate::ui::error_panel::{ErrorPanel, sync_panel};
use crate::ui::{NavEvent, Screen};

impl EventEmitter<NavEvent> for ImportView {}

pub struct ImportView {
    layout: Option<Layout>,
    file: Option<PathBuf>,
    pass: Entity<InputState>,
    importing: bool,
    /// 選檔案、開啟資料夾失敗的原因
    notice: Option<SharedString>,
    /// 按「匯入」時沒通過檢查的原因，或「密碼錯誤」
    form_error: Option<SharedString>,
    /// 成功的結果；匯入失敗（密碼錯誤以外）時是錯誤全文
    result: Option<Result<Imported, String>>,
    error_view: Option<(String, Entity<ErrorPanel>)>,
    checks: Option<(Entity<ChecksView>, Subscription)>,
    _subs: Vec<Subscription>,
}

/// 「已還原」等清單的一節；`items` 為空時不顯示。
fn list_section(title: &'static str, items: Vec<String>, muted: Hsla) -> Option<Div> {
    if items.is_empty() {
        return None;
    }
    Some(
        v_flex()
            .gap_1()
            .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
            .children(
                items
                    .into_iter()
                    .map(move |t| div().pl_3().min_w_0().text_color(muted).child(t)),
            ),
    )
}

impl ImportView {
    pub fn new(layout: Option<Layout>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let pass = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("備份包密碼")
        });
        let subs = vec![
            cx.subscribe_in(&pass, window, |this, _, ev: &InputEvent, window, cx| {
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    this.import(window, cx);
                }
            }),
        ];
        Self {
            layout,
            file: None,
            pass,
            importing: false,
            notice: None,
            form_error: None,
            result: None,
            error_view: None,
            checks: None,
            _subs: subs,
        }
    }

    fn done(&self) -> bool {
        matches!(self.result, Some(Ok(_)))
    }

    fn set_notice(&mut self, msg: String, cx: &mut Context<Self>) {
        applog::line(&msg);
        self.notice = Some(msg.into());
        cx.notify();
    }

    fn pick_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("選擇備份包（.tar.age）".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let res = picked.await;
            this.update(cx, |this, cx| match res {
                Ok(Ok(Some(files))) => {
                    if let Some(file) = files.into_iter().next() {
                        this.file = Some(file);
                        this.notice = None;
                        this.form_error = None;
                        this.result = None;
                        cx.notify();
                    }
                }
                Ok(Ok(None)) => {}
                Ok(Err(e)) => this.set_notice(format!("無法開啟檔案選擇視窗：{e:#}"), cx),
                Err(_) => this.set_notice("檔案選擇視窗沒有回應".into(), cx),
            })
            .ok();
        })
        .detach();
    }

    fn import(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if self.importing || self.done() {
            return;
        }
        let fail = |this: &mut Self, msg: &str, cx: &mut Context<Self>| {
            this.form_error = Some(msg.to_string().into());
            cx.notify();
        };
        let Some(layout) = self.layout.clone() else {
            return fail(self, "找不到資料目錄，無法匯入", cx);
        };
        let Some(file) = self.file.clone() else {
            return fail(self, "請先選擇備份包", cx);
        };
        let passphrase = self.pass.read(cx).value().to_string();
        if passphrase.is_empty() {
            return fail(self, "請輸入備份包密碼", cx);
        }
        self.importing = true;
        self.form_error = None;
        self.result = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_spawn({
                    let file = file.clone();
                    async move { import_from(&layout, &file, &passphrase) }
                })
                .await;
            let file_text = file.display().to_string();
            let res = match res {
                Ok(imp) => {
                    applog::line(&format!(
                        "{}：已從 {file_text} 匯入（還原 {} 個檔案）",
                        imp.name,
                        imp.restored.len()
                    ));
                    Ok(imp)
                }
                Err(e) if is_wrong_passphrase(&e) => {
                    applog::line(&format!("匯入 {file_text}：密碼錯誤"));
                    Err(None)
                }
                Err(e) => {
                    let e = format!("{e:#}");
                    applog::line(&format!("匯入 {file_text} 失敗：{}", e.replace('\n', "：")));
                    Err(Some(e))
                }
            };
            this.update_in(cx, |this, window, cx| {
                this.importing = false;
                match res {
                    Ok(imp) => {
                        this.pass.update(cx, |s, cx| s.set_value("", window, cx));
                        if let Some(layout) = this.layout.clone() {
                            let name = imp.name.clone();
                            let view = cx.new(|cx| ChecksView::new(layout, name, cx));
                            let sub = cx.observe(&view, |_, _, cx| cx.notify());
                            this.checks = Some((view, sub));
                        }
                        this.result = Some(Ok(imp));
                    }
                    Err(None) => {
                        this.pass.update(cx, |s, cx| s.set_value("", window, cx));
                        this.form_error = Some("密碼錯誤".into());
                    }
                    Err(Some(e)) => this.result = Some(Err(e)),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn open_folder(&mut self, path: &Path, cx: &mut Context<Self>) {
        let dir = path.parent().unwrap_or(path);
        if let Err(e) = super::open_path(dir) {
            self.set_notice(format!("無法開啟 {}：{e}", dir.display()), cx);
        }
    }

    fn top_bar(&self, cx: &mut Context<Self>) -> Div {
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
                    .label("← 總覽")
                    .disabled(self.importing)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(NavEvent::Go(Screen::Overview)))),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .font_weight(FontWeight::BOLD)
                    .child("匯入"),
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

    fn form(&self, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let (muted, warn) = (theme.muted_foreground, theme.warning);
        let locked = self.importing || self.done();
        let file_text = match &self.file {
            Some(f) => div().min_w_0().truncate().child(f.display().to_string()),
            None => div().text_color(muted).child("尚未選擇"),
        };
        v_flex()
            .gap_3()
            .child(
                h_flex()
                    .gap_3()
                    .child(div().w(rems(6.)).flex_shrink_0().child("備份包"))
                    .child(
                        Button::new("pick-file")
                            .small()
                            .flex_shrink_0()
                            .label("選擇檔案…")
                            .disabled(locked)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.pick_file(window, cx)),
                            ),
                    )
                    .child(file_text),
            )
            .child(
                h_flex()
                    .gap_3()
                    .child(div().w(rems(6.)).flex_shrink_0().child("備份包密碼"))
                    .child(
                        div()
                            .w(rems(20.))
                            .child(Input::new(&self.pass).mask_toggle().disabled(locked)),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child("既有的 profile、helper.toml、密碼檔不會被覆寫；已存在時匯入會失敗。"),
            )
            .child(
                h_flex()
                    .gap_3()
                    .child(
                        Button::new("import")
                            .small()
                            .primary()
                            .label(if self.importing {
                                "解密中…"
                            } else {
                                "匯入"
                            })
                            .loading(self.importing)
                            .disabled(locked)
                            .on_click(cx.listener(|this, _, window, cx| this.import(window, cx))),
                    )
                    .when_some(self.form_error.clone(), |el, e| {
                        el.child(div().text_color(warn).child(e))
                    }),
            )
    }

    fn result_section(&self, imp: &Imported, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let (muted, warn, success, border) = (
            theme.muted_foreground,
            theme.warning,
            theme.success,
            theme.border,
        );
        let name = imp.name.clone();
        let rclone = imp.rclone_temp.clone().map(|temp| {
            v_flex()
                .gap_2()
                .p_3()
                .border_1()
                .rounded_md()
                .border_color(warn)
                .child(
                    div()
                        .text_color(warn)
                        .child(format!("⚠ 匯入的 rclone 設定暫放在 {}。", temp.display())),
                )
                .child(div().child(format!(
                    "請將所需的區段合併至 {}，合併後刪除此暫存檔。",
                    imp.rclone_target
                )))
                .child(
                    div()
                        .text_color(muted)
                        .child("請勿保留為第二份設定：此檔案需手動維護，兩份設定日後必然不一致。"),
                )
                .child(
                    h_flex().child(
                        Button::new("open-rclone-folder")
                            .small()
                            .label("開啟所在資料夾")
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.open_folder(&temp, cx)),
                            ),
                    ),
                )
        });
        v_flex()
            .gap_3()
            .child(
                v_flex()
                    .gap_2()
                    .p_3()
                    .border_1()
                    .rounded_md()
                    .border_color(success)
                    .child(
                        div()
                            .text_color(success)
                            .child(format!("✔ job {} 已還原", imp.name)),
                    )
                    .children(list_section(
                        "已還原",
                        imp.restored
                            .iter()
                            .map(|p| p.display().to_string())
                            .collect(),
                        muted,
                    ))
                    .children(list_section("沿用既有", imp.kept.clone(), muted))
                    .children(list_section(
                        "備份包未包含，請自行補齊",
                        imp.missing.clone(),
                        muted,
                    )),
            )
            .children(rclone)
            .child(
                v_flex()
                    .gap_2()
                    .p_3()
                    .border_1()
                    .rounded_md()
                    .border_color(border)
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("檢查設定"))
                    .children(self.checks.as_ref().map(|(v, _)| v.clone())),
            )
            .child(
                h_flex().child(
                    Button::new("to-job")
                        .small()
                        .primary()
                        .label("前往 job 頁")
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(NavEvent::Go(Screen::Job(name.clone())))
                        })),
                ),
            )
    }
}

impl Render for ImportView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let err = match &self.result {
            Some(Err(e)) => Some(format!("匯入失敗\n{e}")),
            _ => None,
        };
        sync_panel(&mut self.error_view, err, window, cx);

        let border = cx.theme().border;
        let mut body = v_flex().gap_3().p_3().max_w(rems(47.5)).child(
            v_flex()
                .p_3()
                .border_1()
                .rounded_md()
                .border_color(border)
                .child(self.form(cx)),
        );
        match &self.result {
            Some(Ok(imp)) => body = body.child(self.result_section(imp, cx)),
            Some(Err(_)) => body = body.children(self.error_view.as_ref().map(|(_, p)| p.clone())),
            None => {}
        }

        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .text_sm()
            .child(self.top_bar(cx))
            .child(
                div()
                    .id("import-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            )
    }
}
