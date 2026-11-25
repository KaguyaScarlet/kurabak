//! GUI 自己的 log：`<root>/gui.log`，附加模式，每行開頭是本地時間。
//! Windows 版沒有主控台，這份檔案是事後追查問題的唯一依據。

use std::io::Write as _;
use std::path::PathBuf;
use std::sync::OnceLock;

use rustic_helper::paths::Layout;

static PATH: OnceLock<PathBuf> = OnceLock::new();

/// 只有第一次呼叫生效。同時安裝 panic hook，把 panic 訊息與位置寫進 gui.log，
/// 再交給原本的 hook。
pub fn init(layout: &Layout) {
    if PATH.set(layout.root().join("gui.log")).is_err() {
        return;
    }
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        line(&format!("panic：{info}"));
        prev(info);
    }));
}

/// `init` 之前呼叫或寫入失敗時什麼都不做：log 寫不進去不能拖垮畫面。
pub fn line(text: &str) {
    let Some(path) = PATH.get() else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    else {
        return;
    };
    let now = jiff::ZonedDateTime::now().strftime("%Y-%m-%d %H:%M:%S");
    let _ = writeln!(f, "{now} {text}");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 失敗代表 GUI 的 log 沒寫到 `<root>/gui.log`，或附加的內容不在最後一行。
    #[test]
    fn line_appends_to_gui_log() {
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout::new(dir.path().join("root"), dir.path().join("cfg"));
        init(&layout);
        line("first");
        line("x");
        let text = std::fs::read_to_string(dir.path().join("root").join("gui.log")).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2, "{text}");
        assert!(lines[1].ends_with("x"), "{text}");
    }
}
