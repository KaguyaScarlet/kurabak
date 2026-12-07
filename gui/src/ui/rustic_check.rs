//! rustic 的安裝狀態與最新版本：首頁的常駐警示與設定頁的「rustic」區塊共用。

use gpui_kit::*;
use kurabak_core::rustic::{MIN_RUSTIC_VERSION, below_minimum, installed_version};

use crate::applog;
use crate::rustic_version::{self, Latest};
use crate::ui::updater::CHECK_EVERY;

#[derive(Clone, Debug, PartialEq)]
pub enum Installed {
    Detecting,
    Missing,
    Found(String),
    /// 執行檔存在但無法取得版本
    Failed(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum LatestStatus {
    Checking,
    Known(Latest),
    Failed(String),
}

pub struct RusticCheck {
    pub installed: Installed,
    pub latest: LatestStatus,
    _loop: Task<()>,
}

impl RusticCheck {
    /// 立即偵測一次，之後每 [`CHECK_EVERY`] 一次。
    pub fn new(cx: &mut Context<Self>) -> Self {
        let r#loop = cx.spawn(async move |this, cx| {
            loop {
                if this.update(cx, |t, cx| t.start(cx)).is_err() {
                    break;
                }
                cx.background_executor().timer(CHECK_EVERY).await;
            }
        });
        Self {
            installed: Installed::Detecting,
            latest: LatestStatus::Checking,
            _loop: r#loop,
        }
    }

    pub fn busy(&self) -> bool {
        self.installed == Installed::Detecting || self.latest == LatestStatus::Checking
    }

    /// 「重新偵測」：偵測中不重複偵測。
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if !self.busy() {
            self.start(cx);
        }
    }

    /// 偵測本機版本並查詢最新版本；兩者分開完成，網路慢時不拖住本機的結果。
    fn start(&mut self, cx: &mut Context<Self>) {
        self.installed = Installed::Detecting;
        self.latest = LatestStatus::Checking;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = cx.background_spawn(async { installed_version() }).await;
            this.update(cx, |t, cx| {
                t.installed = match res {
                    Ok(Some(v)) => Installed::Found(v),
                    Ok(None) => Installed::Missing,
                    Err(e) => Installed::Failed(format!("{e:#}")),
                };
                if let Some(w) = home_warning(&t.installed) {
                    applog::line(&format!("rustic 偵測：{w}"));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_spawn(async { rustic_version::fetch_latest() })
                .await;
            this.update(cx, |t, cx| {
                t.latest = match res {
                    Ok(l) => LatestStatus::Known(l),
                    Err(e) => {
                        let msg = format!("{e:#}");
                        applog::line(&format!("查詢 rustic 最新版本失敗：{msg}"));
                        LatestStatus::Failed(msg)
                    }
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

/// 首頁常駐的警示；rustic 可正常使用或偵測中時為 `None`。
pub fn home_warning(installed: &Installed) -> Option<String> {
    match installed {
        Installed::Detecting => None,
        Installed::Missing => {
            Some("找不到 rustic，備份將無法執行。請安裝後按「重新偵測」。".to_string())
        }
        Installed::Found(v) if below_minimum(v) => Some(format!(
            "rustic {v} 低於最低需求 {MIN_RUSTIC_VERSION}，備份可能無法執行，請更新。"
        )),
        Installed::Found(_) => None,
        Installed::Failed(e) => Some(format!("無法取得 rustic 版本：{e}")),
    }
}

/// 設定頁「目前版本」的文字。
pub fn installed_text(installed: &Installed) -> String {
    match installed {
        Installed::Detecting => "偵測中…".to_string(),
        Installed::Missing => "未安裝".to_string(),
        Installed::Found(v) => format!("目前版本 {v}"),
        Installed::Failed(e) => format!("無法取得版本：{e}"),
    }
}

/// 設定頁「最新版本」的文字與下載頁；有下載頁時以醒目顏色顯示。
/// 尚未偵測完本機版本時不判斷是否較新。
pub fn latest_text(installed: &Installed, latest: &LatestStatus) -> (String, Option<String>) {
    match latest {
        LatestStatus::Checking => ("正在查詢最新版本…".to_string(), None),
        LatestStatus::Failed(e) => (format!("無法查詢最新版本：{e}"), None),
        LatestStatus::Known(l) => match installed {
            Installed::Found(v) if rustic_version::is_outdated(v, l) => (
                format!("發現新版本 {}", l.version),
                Some(l.html_url.clone()),
            ),
            Installed::Found(_) => (format!("已是最新版本（{}）", l.version), None),
            Installed::Detecting => (format!("最新版本 {}", l.version), None),
            Installed::Missing | Installed::Failed(_) => {
                (format!("最新版本 {}", l.version), Some(l.html_url.clone()))
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn latest(v: &str) -> LatestStatus {
        LatestStatus::Known(Latest {
            version: v.parse().unwrap(),
            html_url: "https://r".to_string(),
        })
    }

    /// 失敗代表未安裝或版本過舊時首頁沒有警示，或版本正常時仍出現警示。
    #[::core::prelude::v1::test]
    fn home_warning_only_when_unusable() {
        assert!(home_warning(&Installed::Missing).is_some());
        assert!(home_warning(&Installed::Found("0.10.0".into())).is_some());
        assert!(home_warning(&Installed::Failed("x".into())).is_some());
        assert_eq!(
            home_warning(&Installed::Found(MIN_RUSTIC_VERSION.into())),
            None
        );
        assert_eq!(home_warning(&Installed::Detecting), None);
    }

    /// 失敗代表有新版時沒附下載頁，或已是最新版時仍提示下載。
    #[::core::prelude::v1::test]
    fn latest_text_links_only_when_useful() {
        let found = |v: &str| Installed::Found(v.to_string());
        assert_eq!(
            latest_text(&found("0.11.4"), &latest("0.12.0")),
            (
                "發現新版本 0.12.0".to_string(),
                Some("https://r".to_string())
            )
        );
        assert_eq!(latest_text(&found("0.12.0"), &latest("0.12.0")).1, None);
        assert!(
            latest_text(&Installed::Missing, &latest("0.12.0"))
                .1
                .is_some()
        );
        assert_eq!(
            latest_text(&Installed::Detecting, &latest("0.12.0")).1,
            None
        );
        assert_eq!(
            latest_text(&found("0.11.4"), &LatestStatus::Checking).1,
            None
        );
    }
}
