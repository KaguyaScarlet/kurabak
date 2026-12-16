//! 設定頁「rustic」區塊內的「rustic 執行檔」「rclone 執行檔」欄位。

use std::path::PathBuf;

use gpui_kit::component::button::*;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::*;
use gpui_kit::*;
use kurabak_core::tools::{self, ToolPaths};

use crate::app::{self, AppState};
use crate::applog;

#[derive(Clone, Copy)]
enum Tool {
    Rustic,
    Rclone,
}

impl Tool {
    fn name(self) -> &'static str {
        match self {
            Tool::Rustic => "rustic",
            Tool::Rclone => "rclone",
        }
    }
}

pub struct ToolPathsView {
    rustic: Entity<InputState>,
    rclone: Entity<InputState>,
    /// 目前實際使用的執行檔；`None` 為找不到
    current_rustic: Option<PathBuf>,
    current_rclone: Option<PathBuf>,
    /// 最近一次儲存的結果：Ok 為成功訊息，Err 為失敗原因
    status: Option<Result<String, String>>,
}

impl ToolPathsView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let paths = cx.global::<AppState>().settings.tools.clone();
        let input = |window: &mut Window, cx: &mut Context<Self>, p: Option<PathBuf>| {
            let v = p.map(|p| p.display().to_string()).unwrap_or_default();
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("留空即自動偵測")
                    .default_value(v)
            })
        };
        Self {
            rustic: input(window, cx, paths.rustic),
            rclone: input(window, cx, paths.rclone),
            current_rustic: tools::find_rustic(),
            current_rclone: tools::find_rclone(),
            status: None,
        }
    }

    fn input(&self, tool: Tool) -> &Entity<InputState> {
        match tool {
            Tool::Rustic => &self.rustic,
            Tool::Rclone => &self.rclone,
        }
    }

    fn pick(&mut self, tool: Tool, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(format!("選擇 {} 執行檔", tool.name()).into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let res = picked.await;
            this.update_in(cx, |this, window, cx| match res {
                Ok(Ok(Some(files))) => {
                    if let Some(file) = files.into_iter().next() {
                        let v = file.display().to_string();
                        this.input(tool)
                            .update(cx, |s, cx| s.set_value(v, window, cx));
                    }
                }
                Ok(Ok(None)) => {}
                Ok(Err(e)) => {
                    let msg = format!("無法開啟檔案選擇視窗：{e:#}");
                    applog::line(&msg);
                    this.status = Some(Err(msg));
                    cx.notify();
                }
                Err(_) => {
                    this.status = Some(Err("檔案選擇視窗沒有回應".to_string()));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let read = |input: &Entity<InputState>| {
            let v = input.read(cx).value().trim().to_string();
            (!v.is_empty()).then(|| PathBuf::from(v))
        };
        let paths = ToolPaths {
            rustic: read(&self.rustic),
            rclone: read(&self.rclone),
        };
        self.status = Some(app::set_tool_paths(paths, cx).map(|()| "已儲存".to_string()));
        self.current_rustic = tools::find_rustic();
        self.current_rclone = tools::find_rclone();
        cx.notify();
    }

    fn row(
        &self,
        tool: Tool,
        current: &Option<PathBuf>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let name = tool.name();
        let used = match current {
            Some(p) => format!("目前使用：{}", p.display()),
            None => format!("找不到 {name}"),
        };
        v_flex()
            .gap_1()
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(
                        div()
                            .w(rems(6.))
                            .flex_shrink_0()
                            .child(format!("{name} 執行檔")),
                    )
                    .child(div().w(rems(28.)).child(Input::new(self.input(tool))))
                    .child(
                        Button::new(SharedString::from(format!("{name}-pick")))
                            .small()
                            .label("選擇")
                            .on_click(
                                cx.listener(move |t, _, window, cx| t.pick(tool, window, cx)),
                            ),
                    ),
            )
            .child(
                div()
                    .pl(rems(6.75))
                    .text_color(if current.is_some() {
                        muted
                    } else {
                        cx.theme().danger
                    })
                    .child(used),
            )
    }
}

impl Render for ToolPathsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (danger, muted) = (cx.theme().danger, cx.theme().muted_foreground);
        let (rustic, rclone) = (self.current_rustic.clone(), self.current_rclone.clone());
        v_flex()
            .gap_2()
            .child(self.row(Tool::Rustic, &rustic, cx))
            .child(self.row(Tool::Rclone, &rclone, cx))
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        Button::new("tools-save")
                            .small()
                            .primary()
                            .label("儲存")
                            .on_click(cx.listener(|t, _, _, cx| t.save(cx))),
                    )
                    .children(self.status.clone().map(|s| match s {
                        Ok(m) => div().text_color(muted).child(m),
                        Err(e) => div().text_color(danger).child(e),
                    })),
            )
    }
}
