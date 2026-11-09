//! 卡片上的操作：空間用量、立刻備份、verify。
//!
//! 每個操作跑在自己的 `std::thread`：備份可能跑數小時，不能佔住 gpui 的背景執行緒池。
//! 進度經 channel 送回 UI，由 [`Ops`] 記錄每個 job 目前的狀態。

use std::collections::HashMap;
use std::sync::Arc;

use rustic_helper::paths::Layout;
use rustic_helper::report::{Reporter, Stream};
use rustic_helper::rustic::explain_failure;
use rustic_helper::verbs::run::{BackupOpts, backup_with, verify_with};
use smol::channel::{Receiver, Sender, unbounded};

use crate::applog;
use crate::model::progress::{BackupProgress, parse_progress_line};
use crate::model::query::{RepoUsage, repo_usage};

/// 與 CLI `verify` 的預設值相同（設計 §5.4）
pub const VERIFY_COUNT: usize = 5;
/// 卡片上保留的 verify 逐檔結果行數上限
const KEEP_LINES: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpKind {
    Usage,
    Backup,
    Verify,
}

impl OpKind {
    pub fn label(self) -> &'static str {
        match self {
            OpKind::Usage => "空間用量",
            OpKind::Backup => "立刻備份",
            OpKind::Verify => "verify",
        }
    }
}

pub enum OpEvent {
    Line(String),
    Progress(BackupProgress),
    Usage(RepoUsage),
    /// 最後一個事件；Err 是 anyhow 錯誤的完整內容（`{:#}`）
    Done(Result<(), String>),
}

pub struct Running {
    pub kind: OpKind,
    pub progress: Option<BackupProgress>,
    pub lines: Vec<String>,
}

/// 上一次操作留下、要顯示在卡片上的結果。
pub enum Finished {
    Usage(RepoUsage),
    Failed {
        kind: OpKind,
        error: String,
        lines: Vec<String>,
    },
}

impl Finished {
    /// 失敗時卡片上的一句話
    pub fn failure_line(&self) -> Option<String> {
        match self {
            Finished::Usage(_) => None,
            Finished::Failed { kind, error, .. } => {
                Some(format!("{}失敗：{}", kind.label(), short_reason(error)))
            }
        }
    }

    /// 錯誤面板裡這次執行的部分：錯誤全文，加上執行中收到的逐檔結果。
    pub fn failure_detail(&self) -> Option<String> {
        match self {
            Finished::Usage(_) => None,
            Finished::Failed { kind, error, lines } => {
                let mut s = format!("{}失敗（這次執行）：\n{error}", kind.label());
                if !lines.is_empty() {
                    s.push_str("\n\n執行過程：\n");
                    s.push_str(&lines.join("\n"));
                }
                Some(s)
            }
        }
    }
}

fn short_reason(error: &str) -> String {
    match explain_failure(error) {
        Some(s) => s.to_string(),
        None => error.lines().next().unwrap_or(error).to_string(),
    }
}

/// 每個 job 的操作狀態。同一個 job 同時只有一個操作（設計 §5.4）。
#[derive(Default)]
pub struct Ops {
    running: HashMap<String, Running>,
    finished: HashMap<String, Finished>,
}

impl Ops {
    /// 該 job 已有操作在跑時回傳 false，不做任何事。開始時清掉上一次的結果。
    pub fn start(&mut self, job: &str, kind: OpKind) -> bool {
        if self.running.contains_key(job) {
            return false;
        }
        self.finished.remove(job);
        self.running.insert(
            job.to_string(),
            Running {
                kind,
                progress: None,
                lines: vec![],
            },
        );
        true
    }

    /// 回傳 true 表示操作結束了。
    pub fn apply(&mut self, job: &str, ev: OpEvent) -> bool {
        let Some(run) = self.running.get_mut(job) else {
            return false;
        };
        match ev {
            OpEvent::Line(l) => {
                run.lines.push(l);
                if run.lines.len() > KEEP_LINES {
                    run.lines.remove(0);
                }
            }
            OpEvent::Progress(p) => run.progress = Some(p),
            OpEvent::Usage(u) => {
                self.finished.insert(job.to_string(), Finished::Usage(u));
            }
            OpEvent::Done(res) => {
                let run = self.running.remove(job).expect("上面剛取到");
                if let Err(error) = res {
                    self.finished.insert(
                        job.to_string(),
                        Finished::Failed {
                            kind: run.kind,
                            error,
                            lines: run.lines,
                        },
                    );
                }
                return true;
            }
        }
        false
    }

    pub fn running(&self, job: &str) -> Option<&Running> {
        self.running.get(job)
    }

    pub fn finished(&self, job: &str) -> Option<&Finished> {
        self.finished.get(job)
    }

    /// 為 true 時關閉視窗要先確認（設計 §5.4）。
    pub fn any_running(&self) -> bool {
        !self.running.is_empty()
    }

    pub fn clear_finished(&mut self) {
        self.finished.clear();
    }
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

    /// 失敗代表同一個 job 能同時跑兩個操作、不同 job 互相擋住，
    /// 或有操作在跑時關閉視窗不會要求確認。
    #[test]
    fn one_op_per_job_and_close_needs_confirm() {
        let mut ops = Ops::default();
        assert!(!ops.any_running());
        assert!(ops.start("a", OpKind::Backup));
        assert!(!ops.start("a", OpKind::Verify));
        assert!(ops.start("b", OpKind::Usage));
        assert!(ops.any_running());

        assert!(!ops.apply("a", OpEvent::Line("x".into())));
        assert!(ops.apply("a", OpEvent::Done(Ok(()))));
        assert!(ops.running("a").is_none());
        assert!(ops.any_running());
        assert!(ops.apply("b", OpEvent::Done(Err("boom".into()))));
        assert!(!ops.any_running());
        assert!(ops.start("a", OpKind::Verify));
    }

    /// 失敗代表操作失敗後卡片上看不到原因，或錯誤面板少了錯誤全文、執行過程，
    /// 或下一次操作開始時舊的失敗沒清掉。
    #[test]
    fn failure_kept_until_next_start() {
        let mut ops = Ops::default();
        ops.start("a", OpKind::Verify);
        ops.apply("a", OpEvent::Line("  ✘ /src/x".into()));
        ops.apply("a", OpEvent::Done(Err("1 個檔案的內容與快照不一致。\n詳情".into())));
        let f = ops.finished("a").unwrap();
        assert_eq!(
            f.failure_line().as_deref(),
            Some("verify失敗：1 個檔案的內容與快照不一致。")
        );
        assert_eq!(
            f.failure_detail().as_deref(),
            Some("verify失敗（這次執行）：\n1 個檔案的內容與快照不一致。\n詳情\n\n執行過程：\n  ✘ /src/x")
        );
        ops.start("a", OpKind::Usage);
        assert!(ops.finished("a").is_none());
        ops.apply("a", OpEvent::Usage(RepoUsage { bytes: 1, snapshots: 2 }));
        ops.apply("a", OpEvent::Done(Ok(())));
        assert!(matches!(ops.finished("a"), Some(Finished::Usage(u)) if u.snapshots == 2));
    }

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
