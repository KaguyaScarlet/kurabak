//! macOS 的通知權限。gpui 只負責顯示通知，不提供權限的狀態。

use std::ptr::NonNull;
use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::channel;

use block2::RcBlock;
use objc2::runtime::Bool;
use objc2_foundation::{NSBundle, NSError};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNAuthorizationStatus, UNNotificationSetting, UNNotificationSettings,
    UNUserNotificationCenter,
};

use crate::applog;

/// 最近一次請求被系統拒絕。此時查詢的結果與尚未決定相同，只能由請求的錯誤得知。
static REJECTED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Permission {
    Allowed,
    /// 使用者拒絕，或允許但關閉了提示。
    Denied,
    Undecided,
    /// 系統拒絕請求，例如程式不在「應用程式」資料夾。
    Rejected,
    /// 不是從 `.app` 執行。
    NoBundle,
}

impl Permission {
    /// 寫進 `gui.log` 的狀態。
    pub fn label(self) -> &'static str {
        match self {
            Self::Allowed => "已允許",
            Self::Denied => "未允許",
            Self::Undecided => "尚未決定",
            Self::Rejected => "系統不接受",
            Self::NoBundle => "不是從 .app 執行",
        }
    }
}

/// 不在 `.app` 內時不得呼叫 `UNUserNotificationCenter`，否則系統會中止程式。
fn bundle_id() -> Option<String> {
    NSBundle::mainBundle()
        .bundleIdentifier()
        .map(|id| id.to_string())
}

/// 查詢目前的狀態。會等候系統服務回應，不得在主執行緒呼叫。
pub fn status() -> Permission {
    if bundle_id().is_none() {
        return Permission::NoBundle;
    }
    let (tx, rx) = channel();
    let done = RcBlock::new(move |s: NonNull<UNNotificationSettings>| {
        // SAFETY: 回呼執行期間，系統保證 `s` 指向有效的物件。
        let s = unsafe { s.as_ref() };
        tx.send(classify(s.authorizationStatus(), s.alertSetting()))
            .ok();
    });
    UNUserNotificationCenter::currentNotificationCenter()
        .getNotificationSettingsWithCompletionHandler(&done);
    match rx.recv() {
        Ok(Permission::Undecided) if REJECTED.load(Ordering::Relaxed) => Permission::Rejected,
        Ok(p) => p,
        Err(_) => Permission::Rejected,
    }
}

/// 請求權限。使用者回答後才返回，可能很久，所以須在專用的執行緒呼叫；已回答過時立即返回。
pub fn request() -> Permission {
    if bundle_id().is_none() {
        return Permission::NoBundle;
    }
    let (tx, rx) = channel();
    let done = RcBlock::new(move |granted: Bool, error: *mut NSError| {
        // SAFETY: 不為 null 時，回呼執行期間 `error` 指向有效的 `NSError`。
        let error = unsafe { error.as_ref() }.map(|e| e.localizedDescription().to_string());
        tx.send((granted.as_bool(), error)).ok();
    });
    UNUserNotificationCenter::currentNotificationCenter()
        .requestAuthorizationWithOptions_completionHandler(
            UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
            &done,
        );
    let (granted, error) = rx.recv().unwrap_or((false, Some("系統沒有回應".into())));
    // 使用者按「不允許」時也可能帶有錯誤，是否被系統拒絕以查詢的狀態為準。
    REJECTED.store(!granted && error.is_some(), Ordering::Relaxed);
    let status = status();
    applog::line(&format!(
        "通知權限：{}{}",
        status.label(),
        error.map(|e| format!("（{e}）")).unwrap_or_default()
    ));
    status
}

/// 每個行程只在第一次呼叫時請求，不阻塞呼叫端。
pub fn request_once() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        std::thread::spawn(request);
    });
}

/// 系統設定中本程式的通知頁面。
pub fn settings_url() -> String {
    let base = "x-apple.systempreferences:com.apple.Notifications-Settings.extension";
    match bundle_id() {
        Some(id) => format!("{base}?id={id}"),
        None => base.into(),
    }
}

fn classify(auth: UNAuthorizationStatus, alert: UNNotificationSetting) -> Permission {
    match auth {
        UNAuthorizationStatus::NotDetermined => Permission::Undecided,
        UNAuthorizationStatus::Denied => Permission::Denied,
        _ if alert == UNNotificationSetting::Enabled => Permission::Allowed,
        _ => Permission::Denied,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 失敗代表使用者關閉通知時設定頁仍顯示「已允許」，或尚未回答時不會再次請求。
    #[::core::prelude::v1::test]
    fn classify_authorization() {
        use {UNAuthorizationStatus as A, UNNotificationSetting as S};
        assert_eq!(classify(A::Authorized, S::Enabled), Permission::Allowed);
        assert_eq!(classify(A::Provisional, S::Enabled), Permission::Allowed);
        assert_eq!(classify(A::Authorized, S::Disabled), Permission::Denied);
        assert_eq!(classify(A::Denied, S::Disabled), Permission::Denied);
        assert_eq!(
            classify(A::NotDetermined, S::NotSupported),
            Permission::Undecided
        );
    }

    /// 失敗代表 `cargo run` 查詢或請求權限時，系統中止程式（測試執行檔同樣不在 `.app` 內）。
    #[::core::prelude::v1::test]
    fn outside_bundle_never_reaches_notification_center() {
        assert_eq!(status(), Permission::NoBundle);
        assert_eq!(request(), Permission::NoBundle);
    }
}
