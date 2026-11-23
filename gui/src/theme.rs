//! 淺色／深色主題。深色的配色取自設計草稿（docs/superpowers/specs/2026-11-09-gui-history-prototype.html）。

use std::rc::Rc;

use gpui_kit::component::{Theme, ThemeMode, ThemeSet};
use gpui_kit::*;

const DARK: &str = include_str!("../assets/theme-dark.json");

fn dark_config() -> anyhow::Result<gpui_kit::component::ThemeConfig> {
    let set: ThemeSet = serde_json::from_str(DARK)?;
    set.themes
        .into_iter()
        .next()
        .ok_or_else(|| anyhow::anyhow!("主題檔沒有任何主題"))
}

/// 在 `gpui_kit::init` 之後呼叫一次：換上自訂的深色主題，並套用 `dark`。
pub fn init(dark: bool, cx: &mut App) {
    match dark_config() {
        Ok(c) => Theme::global_mut(cx).dark_theme = Rc::new(c),
        Err(e) => crate::applog::line(&format!("深色主題載入失敗，改用預設深色：{e:#}")),
    }
    apply(dark, cx);
}

pub fn apply(dark: bool, cx: &mut App) {
    let mode = if dark {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    };
    Theme::change(mode, None, cx);
    // 視窗的 rem 取自 font_size，所以 text_sm、p_2 等以 rem 計的尺寸都跟著放大。
    // 必須在 change 之後設：主題檔若有 font.size，change 會套用它。
    Theme::update(cx, |t| {
        t.font_size = px(FONT_SIZE);
        t.mono_font_size = px(MONO_FONT_SIZE);
    });
}

const FONT_SIZE: f32 = 20.;
const MONO_FONT_SIZE: f32 = 16.;

#[cfg(test)]
mod tests {
    use super::*;

    /// 失敗代表主題檔不是合法的主題、模式不是深色，或有顏色寫錯（寫錯的顏色會被默默換成預設值）。
    #[::core::prelude::v1::test]
    fn dark_theme_parses() {
        let c = dark_config().unwrap();
        assert!(c.mode.is_dark());
        let v: serde_json::Value = serde_json::from_str(DARK).unwrap();
        for (k, color) in v["themes"][0]["colors"].as_object().unwrap() {
            let s = color.as_str().unwrap();
            assert!(gpui_kit::component::try_parse_color(s).is_ok(), "{k}: {s}");
        }
    }
}
