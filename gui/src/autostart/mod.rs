//! 登入時啟動：Windows 寫入登錄 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`，
//! macOS 寫入 `~/Library/LaunchAgents` 的 plist；都不需要管理員權限。

#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(unix, path = "unix.rs")]
mod imp;

use std::path::Path;

/// 啟用：登記目前 exe 的路徑；停用：移除登記（本來就不存在也算成功）。
pub fn apply(enabled: bool) -> anyhow::Result<()> {
    imp::apply(enabled)
}

/// launchd 的 job 標籤，也是 plist 的檔名。
#[cfg_attr(windows, allow(dead_code))] // 只有 unix 的 apply 使用；測試涵蓋所有平台
const LAUNCH_AGENT_LABEL: &str = "io.github.kaguyascarlet.kurabak";

/// 登錄值的內容。路徑加引號，含空白的路徑才不會被截斷；`--background` 讓自動啟動時不開視窗。
#[cfg_attr(unix, allow(dead_code))] // 只有 Windows 的 apply 使用；測試涵蓋所有平台
fn run_value(exe: &Path) -> String {
    format!("\"{}\" {}", exe.display(), crate::BACKGROUND_ARG)
}

/// macOS 從唯讀的隨機路徑執行未移動過的下載程式（App Translocation），該路徑在程式結束後即消失。
#[cfg_attr(windows, allow(dead_code))] // 只有 unix 的 apply 使用；測試涵蓋所有平台
fn is_translocated(exe: &Path) -> bool {
    exe.components()
        .any(|c| c.as_os_str() == "AppTranslocation")
}

/// LaunchAgent plist 的內容。`RunAtLoad` 讓登入時啟動一次；不設 `KeepAlive`，
/// 使用者從選單列結束後不會被 launchd 重新啟動。
#[cfg_attr(windows, allow(dead_code))] // 只有 unix 的 apply 使用；測試涵蓋所有平台
fn launch_agent_plist(exe: &Path) -> String {
    let exe = xml_escape(&exe.display().to_string());
    let arg = crate::BACKGROUND_ARG;
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>{LAUNCH_AGENT_LABEL}</string>
	<key>ProgramArguments</key>
	<array>
		<string>{exe}</string>
		<string>{arg}</string>
	</array>
	<key>RunAtLoad</key>
	<true/>
</dict>
</plist>
"#
    )
}

#[cfg_attr(windows, allow(dead_code))]
fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 失敗代表 exe 路徑含空白時登入啟動失敗，或自動啟動時跳出視窗。
    #[::core::prelude::v1::test]
    fn run_value_quotes_path_and_background_flag() {
        assert_eq!(
            run_value(Path::new(r"C:\Program Files\Kurabak\kurabak.exe")),
            r#""C:\Program Files\Kurabak\kurabak.exe" --background"#
        );
    }

    /// 失敗代表 plist 少了執行檔或 `--background`（登入時不啟動或跳出視窗），
    /// 或路徑含 `&` 時寫出 launchd 無法解析的 XML。
    #[::core::prelude::v1::test]
    fn launch_agent_plist_lists_escaped_exe_and_background_flag() {
        let plist = launch_agent_plist(Path::new("/Applications/R&D <x>/kurabak"));
        assert!(plist.contains(
            "<array>\n\t\t<string>/Applications/R&amp;D &lt;x&gt;/kurabak</string>\n\t\t<string>--background</string>\n\t</array>"
        ));
        assert!(plist.contains("<key>RunAtLoad</key>\n\t<true/>"));
        assert!(plist.contains("<string>io.github.kaguyascarlet.kurabak</string>"));
    }

    /// 失敗代表登入時啟動登記到 App Translocation 的暫時路徑（下次登入時程式不啟動），
    /// 或安裝在正常位置時被誤判而無法啟用。
    #[::core::prelude::v1::test]
    fn translocated_path_is_detected() {
        let t = |p: &str| is_translocated(Path::new(p));
        assert!(t(
            "/private/var/folders/x4/abc/T/AppTranslocation/0F1E-22/d/Kurabak.app/Contents/MacOS/kurabak"
        ));
        assert!(!t("/Applications/Kurabak.app/Contents/MacOS/kurabak"));
        assert!(!t(
            "/Users/a/AppTranslocation-notes/Kurabak.app/Contents/MacOS/kurabak"
        ));
    }
}
