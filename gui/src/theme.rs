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

/// 同色淡底（標籤、錯誤行、進度）的不透明度；再高時，其上同色文字的對比不足 4.5。
pub const TINT: f32 = 0.08;
/// 執行中按鈕進度填色的不透明度，其上為 `blue` 的文字。
pub const PROGRESS_TINT: f32 = 0.15;

/// 主題檔沒有對應欄位的顏色。
pub struct Palette {
    pub cell_ok: Hsla,
    pub cell_failed: Hsla,
    pub seal: Hsla,
    pub seal_text: Hsla,
    pub roof: Hsla,
    pub roof_text: Hsla,
    pub roof_border: Hsla,
    pub roof_notice: Hsla,
    pub lattice: Hsla,
    pub lattice_line: Hsla,
}

/// 目前主題的 [`Palette`]。
pub fn palette(cx: &App) -> Palette {
    palette_for(Theme::global(cx).is_dark())
}

fn palette_for(dark: bool) -> Palette {
    let c = |light: u32, night: u32| Hsla::from(rgb(if dark { night } else { light }));
    Palette {
        cell_ok: c(0x93ad68, 0x566a49),
        cell_failed: c(0xd2565a, 0xe67e80),
        seal: c(0xb83e43, 0xe67e80),
        seal_text: c(0xfff8ea, 0x262e34),
        roof: c(0x2d353b, 0x181e22),
        roof_text: c(0xfefcee, 0xe9dfc6),
        roof_border: c(0x5c6870, 0x4b565c),
        roof_notice: c(0xdbbc7f, 0xdbbc7f),
        lattice: c(0x475258, 0x3b464c),
        lattice_line: c(0xfefcee, 0xfefcee).opacity(0.75),
    }
}

const FONT_SIZE: f32 = 20.;
const MONO_FONT_SIZE: f32 = 16.;

#[cfg(test)]
mod tests {
    use super::*;

    /// 主題檔套用後的顏色，含未寫明而由其他欄位推得的。
    fn resolved(dark: bool) -> Theme {
        let (light_theme, dark_theme) = configs().unwrap();
        let mut theme = Theme::default();
        theme.apply_config(&Rc::new(if dark { dark_theme } else { light_theme }));
        theme
    }

    /// `fg` 寫在疊於 `base` 之上的 `bg` 時的 WCAG 對比。
    fn contrast(fg: Hsla, bg: Hsla, base: Hsla) -> f32 {
        let bg = base.blend(bg);
        let luminance = |c: Hsla| {
            let c = c.to_rgb();
            let f = |v: f32| {
                if v <= 0.03928 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * f(c.r) + 0.7152 * f(c.g) + 0.0722 * f(c.b)
        };
        let (a, b) = (luminance(bg.blend(fg)), luminance(bg));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// 失敗代表某個主題有文字與底色的組合對比不足 4.5，文字看不清楚。
    #[::core::prelude::v1::test]
    fn text_contrast_is_at_least_4_5() {
        let mut low = vec![];
        for dark in [false, true] {
            let (t, p) = (resolved(dark), palette_for(dark));
            let mut pairs = vec![
                ("seal", p.seal_text, p.seal),
                ("roof", p.roof_text, p.roof),
                ("roof notice", p.roof_notice, p.roof),
                ("roof primary", p.roof, p.roof_text),
                ("primary", t.button_primary_foreground, t.button_primary),
                (
                    "primary hover",
                    t.button_primary_foreground,
                    t.button_primary_hover,
                ),
                ("danger", t.button_danger_foreground, t.button_danger),
                (
                    "danger hover",
                    t.button_danger_foreground,
                    t.button_danger_hover,
                ),
                ("accent", t.accent_foreground, t.accent),
                ("popover", t.popover_foreground, t.popover),
                ("tab", t.tab_foreground, t.tab_bar_segmented),
                ("secondary", t.secondary_foreground, t.secondary),
                ("secondary hover", t.secondary_foreground, t.secondary_hover),
            ];
            for (name, bg) in [
                ("on background", t.background),
                ("on muted", t.muted),
                ("on secondary", t.secondary),
                ("on list hover", t.list_hover),
                ("on list active", t.list_active),
            ] {
                for fg in [
                    t.foreground,
                    t.muted_foreground,
                    t.success,
                    t.danger,
                    t.warning,
                    t.link,
                ] {
                    pairs.push((name, fg, bg));
                }
            }
            pairs.push(("progress", t.blue, t.blue.opacity(PROGRESS_TINT)));
            // 頁腳標籤、log 錯誤行：同色淡底上的文字；實心標籤的文字為底色
            for c in [t.blue, t.cyan, t.yellow, t.red] {
                pairs.push(("tint", c, c.opacity(TINT)));
                pairs.push(("solid badge", t.background, c));
            }
            for (name, fg, bg) in pairs {
                let c = contrast(fg, bg, t.background);
                if c < 4.5 {
                    low.push(format!("dark={dark} {name} {:?}: {c:.2}", fg.to_rgb()));
                }
            }
        }
        assert!(low.is_empty(), "{low:#?}");
    }

    /// 失敗代表為了對比或其他原因，改掉了設計文件「1. 配色」指定的顏色。
    #[::core::prelude::v1::test]
    fn colors_match_spec() {
        // Hsla 往返的捨入誤差為每個色版 1
        let same = |c: Hsla, want: u32| {
            let got = u32::from(c.to_rgb()) >> 8;
            (0..3).all(|i| {
                let channel = |v: u32| (v >> (8 * i)) & 0xff;
                channel(got).abs_diff(channel(want)) <= 1
            })
        };
        for (dark, want) in [
            (
                false,
                [
                    0xfefcee, 0x3a464c, 0x66706f, 0xdcdac7, 0x5a7032, 0xb83e43, 0x8a6414, 0x4f6b3a,
                    0xffffff, 0x2f7068,
                ],
            ),
            (
                true,
                [
                    0x262e34, 0xd3c6aa, 0x9aa79d, 0x414b50, 0xa7c080, 0xee9294, 0xdbbc7f, 0xa7c080,
                    0x1f262b, 0x7fbbb3,
                ],
            ),
        ] {
            let t = resolved(dark);
            let got = [
                t.background,
                t.foreground,
                t.muted_foreground,
                t.border,
                t.success,
                t.danger,
                t.warning,
                t.primary,
                t.primary_foreground,
                t.link,
            ];
            for (got, want) in got.into_iter().zip(want) {
                assert!(
                    same(got, want),
                    "dark={dark} {want:06x}: {:?}",
                    got.to_rgb()
                );
            }
        }
        assert!(same(palette_for(false).seal, 0xb83e43));
        assert!(same(palette_for(true).seal, 0xe67e80));
    }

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
