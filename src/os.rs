//! 設定檔所針對的作業系統。

/// 設定檔的目標平台。與執行平台無關：在 macOS 上檢查給 Windows 用的設定是常態（測試、跨平台開發）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    Windows,
    Macos,
}

impl Os {
    /// 目前執行的平台。
    pub const HOST: Os = if cfg!(windows) {
        Os::Windows
    } else {
        Os::Macos
    };
}
