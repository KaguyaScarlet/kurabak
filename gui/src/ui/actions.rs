//! 操作的執行：空間用量、備份、維護、verify、init、沿用既有 repository、移除 job、離線保存。
//!
//! 每個操作跑在自己的 `std::thread`：備份可能跑數小時，不能佔住 gpui 的背景執行緒池。
//! 進度經 channel 送回 UI，由 [`OpsState`](super::ops::OpsState) 記錄每個 job 目前的狀態。

use std::path::PathBuf;
use std::sync::Arc;

use jiff::civil::DateTime;
use kurabak_core::paths::Layout;
use kurabak_core::process::Cancel;
use kurabak_core::report::{Reporter, Stream};
use kurabak_core::verbs::portable::export_to;
use kurabak_core::verbs::run::{
    adopt_repo, backup_with, init_with, maintain_with, remove_job, verify_with,
};
use smol::channel::{Receiver, Sender, unbounded};

use crate::applog;
use crate::model::progress::{BackupProgress, parse_progress_line};
use crate::model::query::{RepoUsage, repo_usage};
use crate::ui::ops::OpKind;

/// verify 每次比對的檔案數（設計 §5.4）
pub const VERIFY_COUNT: usize = 5;

pub enum OpEvent {
    Progress(BackupProgress),
    /// 備份這次嘗試失敗，將於此本地時刻重試
    RetryWait(DateTime),
    /// 等待結束，下一次嘗試開始
    RetryStart,
    Usage(RepoUsage),
    /// 備份包已寫好，在 `Done` 之前送出
    Exported(PathBuf),
    /// 最後一個事件；Err 是 anyhow 錯誤的完整內容（`{:#}`）
    Done(Result<(), String>),
}

struct ChannelReporter(Sender<OpEvent>);

/// 只轉送進度。有任務時 lib 把 info 與 rustic 輸出寫進任務 log；沒有任務時操作失敗的原因
/// 經 `Done` 的錯誤顯示在提示列。
impl Reporter for ChannelReporter {
    fn info(&self, _text: &str) {}

    fn rustic_line(&self, _stream: Stream, line: &str) {
        if let Some(p) = parse_progress_line(line) {
            let _ = self.0.try_send(OpEvent::Progress(p));
        }
    }

    fn retry_wait(&self, at: DateTime) {
        let _ = self.0.try_send(OpEvent::RetryWait(at));
    }

    fn retry_start(&self) {
        let _ = self.0.try_send(OpEvent::RetryStart);
    }
}

/// 在新的執行緒上執行操作。執行緒結束前一定送出 `Done`，除非它 panic。
/// `manual` 寫進任務紀錄：GUI 按鈕為 true，排程器為 false；空間用量不是任務，不使用。
/// `cancel` 交給作業啟動的每一個 rustic；空間用量不使用。
/// 沿用與移除需要額外參數，走 [`spawn_adopt`]、[`spawn_remove`]。
pub fn spawn(
    layout: Layout,
    job: String,
    kind: OpKind,
    manual: bool,
    cancel: Option<Cancel>,
) -> std::io::Result<Receiver<OpEvent>> {
    let name = job.clone();
    spawn_with(name, kind, move |tx, reporter| match kind {
        OpKind::Usage => repo_usage(&layout, &job).map(|u| {
            let _ = tx.try_send(OpEvent::Usage(u));
        }),
        OpKind::Backup => backup_with(&layout, &job, manual, cancel, reporter),
        OpKind::Maintain => maintain_with(&layout, &job, manual, cancel, reporter),
        OpKind::Init => init_with(&layout, &job, manual, cancel, reporter),
        OpKind::Verify => verify_with(&layout, &job, VERIFY_COUNT, manual, cancel, reporter),
        OpKind::Adopt | OpKind::Remove | OpKind::Export => {
            Err(anyhow::anyhow!("{}需要經專用的入口啟動", kind.label()))
        }
    })
}

/// 沿用既有 repository：[`adopt_repo`]，`cancel` 交給它啟動的 rustic。
pub fn spawn_adopt(
    layout: Layout,
    job: String,
    password_src: PathBuf,
    cancel: Option<Cancel>,
) -> std::io::Result<Receiver<OpEvent>> {
    let name = job.clone();
    spawn_with(name, OpKind::Adopt, move |_, reporter| {
        applog::line(&format!("{job}：沿用的密碼檔 {}", password_src.display()));
        adopt_repo(&layout, &job, &password_src, cancel, reporter)
    })
}

/// 移除 job：[`remove_job`]，刪掉的每個路徑寫進 gui.log。
pub fn spawn_remove(layout: Layout, job: String) -> std::io::Result<Receiver<OpEvent>> {
    let name = job.clone();
    spawn_with(name, OpKind::Remove, move |_, _| {
        for p in remove_job(&layout, &job)? {
            applog::line(&format!("{job}：已刪除 {}", p.display()));
        }
        Ok(())
    })
}

/// 建立離線保存的備份包：[`export_to`]，備份包路徑寫進 gui.log 並以 [`OpEvent::Exported`] 送出。
pub fn spawn_export(
    layout: Layout,
    job: String,
    dir: PathBuf,
) -> std::io::Result<Receiver<OpEvent>> {
    let name = job.clone();
    spawn_with(name, OpKind::Export, move |tx, _| {
        applog::line(&format!("{job}：備份包目的資料夾 {}", dir.display()));
        let path = export_to(&layout, &job, &dir)?;
        applog::line(&format!("{job}：已建立備份包 {}", path.display()));
        let _ = tx.try_send(OpEvent::Exported(path));
        Ok(())
    })
}

/// 在新的執行緒上執行 `run`，開始與結果寫進 gui.log，最後送出 `Done`。
fn spawn_with(
    job: String,
    kind: OpKind,
    run: impl FnOnce(&Sender<OpEvent>, Arc<dyn Reporter>) -> anyhow::Result<()> + Send + 'static,
) -> std::io::Result<Receiver<OpEvent>> {
    let (tx, rx) = unbounded();
    std::thread::Builder::new()
        .name(format!("{} {job}", kind.label()))
        .spawn(move || {
            applog::line(&format!("{job}：開始{}", kind.label()));
            let reporter: Arc<dyn Reporter> = Arc::new(ChannelReporter(tx.clone()));
            let res = run(&tx, reporter).map_err(|e| format!("{e:#}"));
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

    /// 失敗代表進度條收不到 rustic 的 JSON 進度。
    #[test]
    fn reporter_forwards_progress_only() {
        let (tx, rx) = unbounded();
        let r = ChannelReporter(tx);
        r.rustic_line(Stream::Stderr, "[INFO] using cache");
        r.rustic_line(
            Stream::Stderr,
            r#"{"message_type":"status","seconds_elapsed":0,"percent_done":0.25,"total_bytes":8,"bytes_done":2}"#,
        );
        r.info("比對 5 個檔案：\n  ✔ /a\n");
        let evs: Vec<OpEvent> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert_eq!(evs.len(), 1);
        assert!(matches!(evs[0], OpEvent::Progress(p) if p.percent == 25.0));
    }

    /// 整合測試：只在 `KURABAK_IT=1` 時執行，需要計畫「手動驗證環境」建好的測試 repo。
    /// 失敗代表在真實 repo 上空間用量讀不到、備份沒有送出任何 JSON 進度，或 verify 失敗。
    #[test]
    fn it_usage_backup_verify() {
        if std::env::var("KURABAK_IT").as_deref() != Ok("1") {
            return;
        }
        let layout = Layout::discover().unwrap();
        let job = layout
            .job_names()
            .unwrap()
            .into_iter()
            .next()
            .expect("沒有任何 job");
        let collect = |kind| {
            let rx = spawn(layout.clone(), job.clone(), kind, true, None).unwrap();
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
        assert!(
            evs.iter()
                .any(|e| matches!(e, OpEvent::Usage(u) if u.bytes > 0 && u.snapshots > 0))
        );

        let evs = collect(OpKind::Backup);
        done_ok(&evs).unwrap();
        assert!(evs.iter().any(|e| matches!(e, OpEvent::Progress(_))));

        let evs = collect(OpKind::Verify);
        done_ok(&evs).unwrap();
    }
}
