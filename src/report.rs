//! 動詞與 rustic 子行程的輸出去向，由 GUI 實作。

use std::sync::Arc;

/// rustic 子行程的哪一股輸出。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stream {
    Stdout,
    Stderr,
}

/// 實作不得 panic：`rustic_line` 在 `Rustic::spawn` 的轉發執行緒裡執行，執行緒 panic 時
/// `join` 回傳 Err，收集到的輸出會整段遺失，status.toml 與 log 就沒有錯誤原文。
pub trait Reporter: Send + Sync {
    /// 本工具自己的訊息
    fn info(&self, text: &str);
    /// rustic 子行程即時轉發的一行
    fn rustic_line(&self, stream: Stream, line: &str);
    /// 這次嘗試失敗，將於本地時刻 `at` 開始下一次嘗試。
    fn retry_wait(&self, _at: jiff::civil::DateTime) {}
    /// 等待結束，下一次嘗試開始。
    fn retry_start(&self) {}
}

/// 丟棄所有輸出。給只需要 rustic 回傳值、不需要即時輸出的查詢。
pub struct Discard;

impl Reporter for Discard {
    fn info(&self, _text: &str) {}
    fn rustic_line(&self, _stream: Stream, _line: &str) {}
}

pub fn discard() -> Arc<dyn Reporter> {
    Arc::new(Discard)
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
            format!(
                "[[backup.snapshots]]\nsources = [{:?}]\n",
                empty.display().to_string()
            ),
        )
        .unwrap();

        let rec = Arc::new(Recording::default());
        assert!(crate::verbs::run::verify_with(&layout, "j", 5, false, None, rec.clone()).is_err());
        let lines = rec.lines.lock().unwrap();
        assert_eq!(
            lines.first().map(String::as_str),
            Some("從來源路徑挑選檔案…")
        );
    }
}
