//! 淺色／深色主題，皆取自 gpui-kit 附的 Everforest（`assets/everforest.json`，原檔為 gpui-kit repo 的
//! `themes/everforest.json`）。

use std::rc::Rc;

use gpui_kit::component::{Theme, ThemeConfig, ThemeMode, ThemeSet};
use gpui_kit::*;

const THEMES: &str = include_str!("../assets/everforest.json");

/// 主題檔中的淺色與深色主題。
fn configs() -> anyhow::Result<(ThemeConfig, ThemeConfig)> {
    let set: ThemeSet = serde_json::from_str(THEMES)?;
    let (dark, light): (Vec<_>, Vec<_>) = set.themes.into_iter().partition(|t| t.mode.is_dark());
    let one = |v: Vec<ThemeConfig>, mode: &str| {
        v.into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("主題檔沒有{mode}主題"))
    };
    Ok((one(light, "淺色")?, one(dark, "深色")?))
}

/// 在 `gpui_kit::init` 之後呼叫一次：換上 Everforest 主題，並套用 `dark`。
pub fn init(dark: bool, cx: &mut App) {
    match configs() {
        Ok((light, dark)) => {
            let theme = Theme::global_mut(cx);
            theme.light_theme = Rc::new(light);
            theme.dark_theme = Rc::new(dark);
        }
        Err(e) => crate::applog::line(&format!("主題載入失敗，改用預設主題：{e:#}")),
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

    /// 失敗代表主題檔不是合法的主題、缺少淺色或深色主題，或有顏色寫錯（寫錯的顏色會被默默換成預設值）。
    #[::core::prelude::v1::test]
    fn themes_parse() {
        configs().unwrap();
        let v: serde_json::Value = serde_json::from_str(THEMES).unwrap();
        for theme in v["themes"].as_array().unwrap() {
            for (k, color) in theme["colors"].as_object().unwrap() {
                let s = color.as_str().unwrap();
                assert!(gpui_kit::component::try_parse_color(s).is_ok(), "{k}: {s}");
            }
        }
    }
}
