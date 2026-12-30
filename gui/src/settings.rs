//! 使用者設定：`<root>/settings.toml`，與 gui.lock、gui.log 同一個資料目錄。

use std::path::{Path, PathBuf};

use anyhow::Context as _;
use kurabak_core::tools::ToolPaths;
use serde::{Deserialize, Serialize};

const FILE: &str = "settings.toml";

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// 登入時自動啟動 GUI（只在背景執行，不開視窗）。
    pub autostart: bool,
    /// 已提示過「關閉視窗後程式仍在背景執行」。
    pub close_hint_shown: bool,
    /// 使用深色主題。
    pub dark_mode: bool,
    /// 總覽的排法。
    pub overview_layout: OverviewLayout,
    /// 備份、維護失敗時另送 Telegram 訊息。
    pub telegram: Telegram,
    /// 設定頁指定的 rustic、rclone 執行檔位置；未指定的自動偵測。
    pub tools: ToolPaths,
    /// 主視窗上次的大小；尚未記錄時為 `None`，以預設大小開啟。
    pub window: Option<WindowSize>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            autostart: true,
            close_hint_shown: false,
            dark_mode: false,
            overview_layout: OverviewLayout::default(),
            telegram: Telegram::default(),
            tools: ToolPaths::default(),
            window: None,
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum OverviewLayout {
    #[default]
    List,
    Cards,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub struct WindowSize {
    pub width: f32,
    pub height: f32,
    pub maximized: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
#[serde(default)]
pub struct Telegram {
    pub bot_token: String,
    pub chat_id: String,
}

impl Telegram {
    /// 兩欄都填了才送。
    pub fn enabled(&self) -> bool {
        !self.bot_token.trim().is_empty() && !self.chat_id.trim().is_empty()
    }
}

fn path(root: &Path) -> PathBuf {
    root.join(FILE)
}

/// 檔案不存在時回傳預設值；存在但讀不了或解析失敗時回傳 Err，不改動檔案。
pub fn load(root: &Path) -> anyhow::Result<Settings> {
    let path = path(root);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Settings::default()),
        Err(e) => return Err(e).with_context(|| format!("讀取 {} 失敗", path.display())),
    };
    toml::from_str(&text).with_context(|| format!("解析 {} 失敗", path.display()))
}

/// 先寫暫存檔再 rename，寫到一半中斷也不會留下殘缺的 settings.toml。
pub fn save(root: &Path, s: &Settings) -> anyhow::Result<()> {
    std::fs::create_dir_all(root).with_context(|| format!("建立資料夾 {} 失敗", root.display()))?;
    let path = path(root);
    let tmp = root.join(format!("{FILE}.tmp"));
    let text = toml::to_string_pretty(s).context("序列化設定失敗")?;
    std::fs::write(&tmp, text).with_context(|| format!("寫入 {} 失敗", tmp.display()))?;
    std::fs::rename(&tmp, &path).with_context(|| format!("寫入 {} 失敗", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 失敗代表第一次使用時登入時啟動沒有預設開啟、未填 Telegram 卻視為啟用、
    /// 尚未記錄視窗大小卻有值，或設定（含視窗大小）存不回去。
    #[::core::prelude::v1::test]
    fn settings_default_and_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let default = Settings {
            autostart: true,
            close_hint_shown: false,
            dark_mode: false,
            overview_layout: OverviewLayout::List,
            telegram: Telegram::default(),
            tools: ToolPaths::default(),
            window: None,
        };
        assert_eq!(load(root).unwrap(), default);
        assert!(!default.telegram.enabled());

        let changed = Settings {
            autostart: false,
            close_hint_shown: true,
            dark_mode: true,
            overview_layout: OverviewLayout::Cards,
            telegram: Telegram {
                bot_token: "123:abc".into(),
                chat_id: "-100".into(),
            },
            tools: ToolPaths {
                rustic: Some("/opt/x/rustic".into()),
                rclone: Some("/opt/x/rclone".into()),
            },
            window: Some(WindowSize {
                width: 1200.5,
                height: 700.,
                maximized: true,
            }),
        };
        save(root, &changed).unwrap();
        assert_eq!(load(root).unwrap(), changed);
        let text = std::fs::read_to_string(root.join("settings.toml")).unwrap();
        assert!(text.contains("overview_layout = \"cards\""), "{text}");
        assert!(!root.join("settings.toml.tmp").exists());

        // 缺少的欄位用預設值
        std::fs::write(root.join("settings.toml"), "close_hint_shown = true\n").unwrap();
        assert_eq!(
            load(root).unwrap(),
            Settings {
                autostart: true,
                close_hint_shown: true,
                dark_mode: false,
                overview_layout: OverviewLayout::List,
                telegram: Telegram::default(),
                tools: ToolPaths::default(),
                window: None,
            }
        );

        let broken = "autostart = [oops";
        std::fs::write(root.join("settings.toml"), broken).unwrap();
        let err = format!("{:#}", load(root).unwrap_err());
        assert!(err.contains("settings.toml"), "{err}");
        assert_eq!(
            std::fs::read_to_string(root.join("settings.toml")).unwrap(),
            broken
        );
    }

    /// 失敗代表設定頁指定的執行檔位置存檔後讀不回來，或未指定時寫出多餘的欄位。
    #[::core::prelude::v1::test]
    fn tool_paths_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Settings::default();
        s.tools.rustic = Some("/opt/x/rustic".into());
        save(dir.path(), &s).unwrap();
        assert_eq!(load(dir.path()).unwrap().tools, s.tools);
        let text = toml::to_string_pretty(&Settings::default()).unwrap();
        assert!(!text.contains("rustic ="), "{text}");
    }
}
