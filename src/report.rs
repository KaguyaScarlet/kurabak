//! 動詞與 rustic 子行程的輸出去向。CLI 印到終端機，GUI 換成自己的實作。

use std::sync::Arc;

/// rustic 子行程的哪一股輸出。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stream {
    Stdout,
    Stderr,
}

pub trait Reporter: Send + Sync {
    /// 本工具自己的訊息，CLI 版等同現在的 println!
    fn info(&self, text: &str);
    /// rustic 子行程即時轉發的一行
    fn rustic_line(&self, stream: Stream, line: &str);
}

/// 印到終端機：info 與 rustic 的 stdout 走 stdout，rustic 的 stderr 走 stderr。
pub struct Terminal;

impl Reporter for Terminal {
    fn info(&self, text: &str) {
        println!("{text}");
    }

    /// 寫入失敗不得 panic：這裡在 `Rustic::spawn` 的轉發執行緒裡執行，執行緒 panic 時
    /// `join` 回傳 Err，收集到的輸出會整段遺失，status.toml 與 log 就沒有錯誤原文。
    fn rustic_line(&self, stream: Stream, line: &str) {
        use std::io::Write;
        let _ = match stream {
            Stream::Stdout => writeln!(std::io::stdout(), "{line}"),
            Stream::Stderr => writeln!(std::io::stderr(), "{line}"),
        };
    }
}

pub fn terminal() -> Arc<dyn Reporter> {
    Arc::new(Terminal)
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::paths::Layout;

    #[derive(Default)]
    struct Recording {
        lines: Mutex<Vec<String>>,
    }

    impl Reporter for Recording {
        fn info(&self, text: &str) {
            self.lines.lock().unwrap().push(text.to_string());
        }
        fn rustic_line(&self, _stream: Stream, line: &str) {
            self.lines.lock().unwrap().push(line.to_string());
        }
    }

    /// 失敗代表 verify 的進度沒有經過 reporter，GUI 收不到逐檔結果。
    #[test]
    fn verify_with_sends_progress_to_reporter() {
        let dir = tempfile::tempdir().unwrap();
        let empty = dir.path().join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        let layout = Layout::new(dir.path().join("root"), dir.path().join("cfg"));
        std::fs::create_dir_all(layout.rustic_config_dir()).unwrap();
        std::fs::write(
            layout.rustic_profile("j"),
            format!("[[backup.snapshots]]\nsources = [{:?}]\n", empty.display().to_string()),
        )
        .unwrap();

        let rec = Arc::new(Recording::default());
        assert!(crate::verbs::run::verify_with(&layout, "j", 5, false, None, rec.clone()).is_err());
        let lines = rec.lines.lock().unwrap();
        assert_eq!(lines.first().map(String::as_str), Some("從來源路徑挑選檔案…"));
    }
}
