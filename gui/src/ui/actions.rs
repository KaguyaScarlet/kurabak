//! 操作的執行：空間用量、備份、維護、verify。
//!
//! 每個操作跑在自己的 `std::thread`：備份可能跑數小時，不能佔住 gpui 的背景執行緒池。
//! 進度經 channel 送回 UI，由 [`OpsState`](super::ops::OpsState) 記錄每個 job 目前的狀態。

use std::sync::Arc;

use rustic_helper::paths::Layout;
use rustic_helper::report::{Reporter, Stream};
use rustic_helper::verbs::run::{BackupOpts, backup_with, maintain_with, verify_with};
use smol::channel::{Receiver, Sender, unbounded};

use crate::applog;
use crate::model::progress::{BackupProgress, parse_progress_line};
use crate::model::query::{RepoUsage, repo_usage};
use crate::ui::ops::OpKind;

/// 與 CLI `verify` 的預設值相同（設計 §5.4）
pub const VERIFY_COUNT: usize = 5;

pub enum OpEvent {
    Line(String),
    Progress(BackupProgress),
    Usage(RepoUsage),
    /// 最後一個事件；Err 是 anyhow 錯誤的完整內容（`{:#}`）
    Done(Result<(), String>),
}

struct ChannelReporter(Sender<OpEvent>);

impl Reporter for ChannelReporter {
    fn info(&self, text: &str) {
        for l in text.lines().filter(|l| !l.trim().is_empty()) {
            let _ = self.0.try_send(OpEvent::Line(l.to_string()));
        }
    }

    /// 只轉送進度；其他 rustic 輸出由 lib 收進 log 檔。
    fn rustic_line(&self, _stream: Stream, line: &str) {
        if let Some(p) = parse_progress_line(line) {
            let _ = self.0.try_send(OpEvent::Progress(p));
        }
    }
}

/// 在新的執行緒上執行操作。執行緒結束前一定送出 `Done`，除非它 panic。
pub fn spawn(layout: Layout, job: String, kind: OpKind) -> std::io::Result<Receiver<OpEvent>> {
    let (tx, rx) = unbounded();
    std::thread::Builder::new()
        .name(format!("{} {job}", kind.label()))
        .spawn(move || {
            applog::line(&format!("{job}：開始{}", kind.label()));
            let reporter: Arc<dyn Reporter> = Arc::new(ChannelReporter(tx.clone()));
            let res = match kind {
                OpKind::Usage => repo_usage(&layout, &job).map(|u| {
                    let _ = tx.try_send(OpEvent::Usage(u));
                }),
                OpKind::Backup => backup_with(
                    &layout,
                    &job,
                    BackupOpts { dry_run: false, json_progress: true, manual: true },
                    reporter,
                ),
                OpKind::Maintain => maintain_with(&layout, &job, true, reporter),
                OpKind::Verify => verify_with(&layout, &job, VERIFY_COUNT, true, reporter),
            };
            let res = res.map_err(|e| format!("{e:#}"));
            match &res {
                Ok(()) => applog::line(&format!("{job}：{}完成", kind.label())),
                Err(e) => applog::line(&format!("{job}：{}失敗：{e}", kind.label())),
            }
            let _ = tx.try_send(OpEvent::Done(res));
        })?;
    Ok(rx)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 失敗代表進度條收不到 rustic 的 JSON 進度，或 verify 的逐檔結果沒有送到卡片。
    #[test]
    fn reporter_forwards_progress_and_info_lines() {
        let (tx, rx) = unbounded();
        let r = ChannelReporter(tx);
        r.rustic_line(Stream::Stderr, "[INFO] using cache");
        r.rustic_line(
            Stream::Stderr,
            r#"{"message_type":"status","seconds_elapsed":0,"percent_done":0.25,"total_bytes":8,"bytes_done":2}"#,
        );
        r.info("比對 5 個檔案：\n  ✔ /a\n");
        let evs: Vec<OpEvent> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert!(matches!(evs[0], OpEvent::Progress(p) if p.percent == 25.0));
        let lines: Vec<&str> = evs[1..]
            .iter()
            .map(|e| match e {
                OpEvent::Line(l) => l.as_str(),
                _ => panic!("不是 Line"),
            })
            .collect();
        assert_eq!(lines, ["比對 5 個檔案：", "  ✔ /a"]);
    }

    /// 整合測試：只在 `RUSTIC_HELPER_IT=1` 時執行，需要計畫「手動驗證環境」建好的測試 repo。
    /// 失敗代表在真實 repo 上空間用量讀不到、備份沒有送出任何 JSON 進度，
    /// 或 verify 沒有送出逐檔結果。
    #[test]
    fn it_usage_backup_verify() {
        if std::env::var("RUSTIC_HELPER_IT").as_deref() != Ok("1") {
            return;
        }
        let layout = Layout::discover().unwrap();
        let job = layout.job_names().unwrap().into_iter().next().expect("沒有任何 job");
        let collect = |kind| {
            let rx = spawn(layout.clone(), job.clone(), kind).unwrap();
            let mut evs = vec![];
            while let Ok(ev) = rx.recv_blocking() {
                evs.push(ev);
            }
            evs
        };
        let done_ok = |evs: &[OpEvent]| match evs.last() {
            Some(OpEvent::Done(r)) => r.clone(),
            _ => Err("最後一個事件不是 Done".into()),
        };

        let evs = collect(OpKind::Usage);
        done_ok(&evs).unwrap();
        assert!(evs.iter().any(|e| matches!(e, OpEvent::Usage(u) if u.bytes > 0 && u.snapshots > 0)));

        let evs = collect(OpKind::Backup);
        done_ok(&evs).unwrap();
        assert!(evs.iter().any(|e| matches!(e, OpEvent::Progress(_))));

        let evs = collect(OpKind::Verify);
        done_ok(&evs).unwrap();
        assert!(evs.iter().any(|e| matches!(e, OpEvent::Line(l) if l.contains("✔"))));
    }
}
