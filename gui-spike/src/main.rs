//! 試作：用 GPUI 瀏覽 rustic 快照並還原檔案。
//!
//! 執行時的參數會原樣放在每個 rustic 指令前面，例如 `gui-spike -P d-drive`；
//! 不給參數則依 RUSTIC_REPOSITORY / RUSTIC_PASSWORD 環境變數。

use std::collections::BTreeMap;
use std::process::Command;
use std::sync::RwLock;

use anyhow::{Context as _, Result, bail};
use gpui_kit::component::button::*;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::list::ListItem;
use gpui_kit::component::table::*;
use gpui_kit::component::tree::*;
use gpui_kit::component::*;
use gpui_kit::*;
use rustic_helper::paths::Layout;
use serde::Deserialize;

#[derive(Deserialize, Clone)]
struct Snapshot {
    id: String,
    time: String,
    paths: Vec<String>,
    summary: Option<Summary>,
}

#[derive(Deserialize, Clone)]
struct Summary {
    total_files_processed: u64,
    total_bytes_processed: u64,
}

#[derive(Deserialize)]
struct Group {
    snapshots: Vec<Snapshot>,
}

#[derive(Deserialize)]
struct RepoInfo {
    files: RepoFiles,
}

#[derive(Deserialize)]
struct RepoFiles {
    repo: Vec<RepoFile>,
}

#[derive(Deserialize)]
struct RepoFile {
    size: u64,
}

/// 目前選中 job 的 rustic 前置參數（`-P <profile>`），每個 rustic 指令都會帶上。
static PREFIX: RwLock<Vec<String>> = RwLock::new(Vec::new());

struct JobChoice {
    label: String,
    prefix: Vec<String>,
}

/// 命令列參數（若有）排第一，接著是 rustic-helper 建立的 job；
/// 都沒有時退回 RUSTIC_REPOSITORY 等環境變數。
fn discover_jobs() -> Vec<JobChoice> {
    let mut jobs = vec![];
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !args.is_empty() {
        jobs.push(JobChoice {
            label: args.join(" "),
            prefix: args,
        });
    }
    match Layout::discover().and_then(|l| Ok((l.job_names()?, l))) {
        Ok((names, layout)) => {
            for name in names {
                let profile = layout.rustic_profile(&name);
                jobs.push(JobChoice {
                    label: name,
                    prefix: vec!["-P".into(), profile.to_string_lossy().into_owned()],
                });
            }
        }
        Err(e) => eprintln!("列出 job 失敗：{e:#}"),
    }
    if jobs.is_empty() {
        jobs.push(JobChoice {
            label: "環境變數".into(),
            prefix: vec![],
        });
    }
    jobs
}

fn rustic(args: &[&str]) -> Result<Vec<u8>> {
    let prefix = PREFIX.read().unwrap().clone();
    let exe = std::env::var("RUSTIC_HELPER_RUSTIC_EXE").unwrap_or_else(|_| "rustic".into());
    let cmdline = format!("{exe} {} {}", prefix.join(" "), args.join(" "));
    eprintln!("> {cmdline}");
    let out = Command::new(&exe)
        .args(&prefix)
        .args(args)
        .output()
        .with_context(|| format!("無法執行 `{cmdline}`"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        eprintln!("{stderr}");
        bail!("`{cmdline}` 失敗（{}）：{}", out.status, stderr.trim());
    }
    Ok(out.stdout)
}

fn load_snapshots() -> Result<Vec<Snapshot>> {
    let groups: Vec<Group> = serde_json::from_slice(&rustic(&["snapshots", "--json"])?)?;
    let mut all: Vec<Snapshot> = groups.into_iter().flat_map(|g| g.snapshots).collect();
    all.sort_by(|a, b| b.time.cmp(&a.time));
    Ok(all)
}

/// 換成 `rustic ls` 列出的樹狀路徑形式：`/` 分隔、不含頭尾分隔符，磁碟代號去掉冒號。
/// Windows 上快照來源 `D:\` 在 ls 裡是 `D`，`D:\Abyss` 是 `D/Abyss`。
fn normalize(p: &str) -> String {
    let p = p.replace('\\', "/");
    let p = match p.as_bytes() {
        [d, b':', ..] if d.is_ascii_alphabetic() => format!("{}{}", *d as char, &p[2..]),
        _ => p,
    };
    p.trim_matches('/').to_string()
}

/// [`normalize`] 的反向：樹狀路徑換回 `restore <id>:<path>` 要的快照路徑。
fn snapshot_path(tree_path: &str, windows: bool) -> String {
    if !windows {
        return format!("/{tree_path}");
    }
    let (drive, rest) = tree_path.split_once('/').unwrap_or((tree_path, ""));
    format!("{drive}:\\{}", rest.replace('/', "\\"))
}

fn human_size(bytes: u64) -> String {
    let units = ["B", "KB", "MB", "GB", "TB"];
    let mut v = bytes as f64;
    let mut i = 0;
    while v >= 1024.0 && i < units.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    format!("{v:.1} {}", units[i])
}

struct SnapshotTable {
    rows: Vec<Snapshot>,
}

impl TableDelegate for SnapshotTable {
    fn columns_count(&self, _: &App) -> usize {
        4
    }

    fn rows_count(&self, _: &App) -> usize {
        self.rows.len()
    }

    fn column(&self, col_ix: usize, _: &App) -> Column {
        match col_ix {
            0 => Column::new("time", "時間").width(px(150.)),
            1 => Column::new("id", "ID").width(px(80.)),
            2 => Column::new("files", "檔案數").width(px(70.)),
            _ => Column::new("size", "大小").width(px(80.)),
        }
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let s = &self.rows[row_ix];
        let text = match col_ix {
            0 => s.time.get(..16).unwrap_or(&s.time).replace('T', " "),
            1 => s.id[..8].to_string(),
            2 => s
                .summary
                .as_ref()
                .map(|x| x.total_files_processed.to_string())
                .unwrap_or_default(),
            _ => s
                .summary
                .as_ref()
                .map(|x| human_size(x.total_bytes_processed))
                .unwrap_or_default(),
        };
        SharedString::from(text)
    }
}

#[derive(Default)]
struct Node {
    children: BTreeMap<String, Node>,
}

fn to_items(node: &Node, parent: &str, expanded: bool) -> Vec<TreeItem> {
    // 資料夾排在檔案前面
    let mut entries: Vec<_> = node.children.iter().collect();
    entries.sort_by_key(|(name, n)| (n.children.is_empty(), (*name).clone()));
    entries
        .into_iter()
        .map(|(name, child)| {
            let path = if parent.is_empty() {
                name.clone()
            } else {
                format!("{parent}/{name}")
            };
            TreeItem::new(path.clone(), name.clone())
                .children(to_items(child, &path, expanded))
                .expanded(expanded)
        })
        .collect()
}

struct RestoreApp {
    jobs: Vec<JobChoice>,
    job: usize,
    snapshots: Vec<Snapshot>,
    table: Entity<TableState<SnapshotTable>>,
    tree: Entity<TreeState>,
    search: Entity<InputState>,
    current: Option<usize>,
    /// 目前快照內的路徑，相對於快照的備份來源
    files: Vec<String>,
    /// `files` 是否已去掉快照來源前綴
    files_relative: bool,
    status: SharedString,
    _subscriptions: Vec<Subscription>,
}

impl RestoreApp {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let table = cx.new(|cx| TableState::new(SnapshotTable { rows: vec![] }, window, cx));
        let tree = cx.new(|cx| TreeState::new(cx));
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("搜尋檔名（可輸入中文）"));

        let subscriptions = vec![
            cx.subscribe_in(&table, window, |this, _, ev: &TableEvent, _, cx| {
                if let TableEvent::SelectRow(ix) = ev {
                    this.load_snapshot(*ix, cx);
                }
            }),
            cx.subscribe_in(&search, window, |this, _, ev: &InputEvent, _, cx| {
                if let InputEvent::Change = ev {
                    this.rebuild_tree(cx);
                }
            }),
        ];

        let mut this = Self {
            jobs: discover_jobs(),
            job: 0,
            snapshots: vec![],
            table,
            tree,
            search,
            current: None,
            files: vec![],
            files_relative: false,
            status: "".into(),
            _subscriptions: subscriptions,
        };
        this.select_job(0, cx);
        this
    }

    fn select_job(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.job = ix;
        *PREFIX.write().unwrap() = self.jobs[ix].prefix.clone();
        self.snapshots.clear();
        self.current = None;
        self.files.clear();
        self.rebuild_tree(cx);
        self.set_table_rows(cx);
        self.set_status(format!("讀取 {} 的快照…", self.jobs[ix].label), cx);
        cx.spawn(async move |this, cx| {
            let res = cx.background_spawn(async move { load_snapshots() }).await;
            this.update(cx, |this, cx| {
                // 讀取期間換了 job 就丟掉這個結果
                if this.job != ix {
                    return;
                }
                match res {
                    Ok(s) => {
                        let n = s.len();
                        this.snapshots = s;
                        this.set_status(format!("共 {n} 個快照，點選一個開始瀏覽"), cx);
                    }
                    Err(e) => this.set_status(format!("讀取快照失敗：{e:#}"), cx),
                }
                this.set_table_rows(cx);
            })
            .ok();
        })
        .detach();
    }

    fn set_table_rows(&mut self, cx: &mut Context<Self>) {
        let rows = self.snapshots.clone();
        self.table.update(cx, |t, cx| {
            t.delegate_mut().rows = rows;
            t.refresh(cx);
        });
    }

    fn set_status(&mut self, s: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.status = s.into();
        cx.notify();
    }

    fn load_snapshot(&mut self, ix: usize, cx: &mut Context<Self>) {
        let snap = self.snapshots[ix].clone();
        self.current = Some(ix);
        self.set_status(format!("讀取快照 {} 的內容…", &snap.id[..8]), cx);
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_spawn(async move {
                    let raw: Vec<String> =
                        serde_json::from_slice(&rustic(&["ls", "--json", &snap.id])?)?;
                    let root = normalize(snap.paths.first().map(String::as_str).unwrap_or(""));
                    let raw: Vec<String> = raw.iter().map(|p| normalize(p)).collect();
                    let files: Vec<String> = raw
                        .iter()
                        .filter_map(|p| {
                            if root.is_empty() {
                                return Some(p.clone());
                            }
                            p.strip_prefix(&root)
                                .and_then(|r| r.strip_prefix('/'))
                                .map(str::to_string)
                        })
                        .collect();
                    // 前綴對不上時退回顯示完整路徑，至少看得出 ls 回了什麼
                    anyhow::Ok(if files.is_empty() {
                        (raw, false)
                    } else {
                        (files, true)
                    })
                })
                .await;
            this.update(cx, |this, cx| {
                match res {
                    Ok((files, relative)) => {
                        let n = files.len();
                        this.files = files;
                        this.files_relative = relative;
                        this.set_status(format!("{n} 個項目"), cx);
                    }
                    Err(e) => {
                        this.files.clear();
                        this.set_status(format!("讀取失敗：{e}"), cx);
                    }
                }
                this.rebuild_tree(cx);
            })
            .ok();
        })
        .detach();
    }

    fn rebuild_tree(&mut self, cx: &mut Context<Self>) {
        let query = self.search.read(cx).value().to_lowercase();
        let mut root = Node::default();
        for path in &self.files {
            if !query.is_empty() && !path.to_lowercase().contains(&query) {
                continue;
            }
            let mut node = &mut root;
            for part in path.split('/') {
                node = node.children.entry(part.to_string()).or_default();
            }
        }
        let items = to_items(&root, "", !query.is_empty());
        self.tree.update(cx, |t, cx| t.set_items(items, cx));
        cx.notify();
    }

    fn restore_selected(&mut self, cx: &mut Context<Self>) {
        let Some(ix) = self.current else {
            return self.set_status("請先選一個快照", cx);
        };
        let Some(item) = self.tree.read(cx).selected_item() else {
            return self.set_status("請先在右邊選一個檔案或資料夾", cx);
        };
        let snap = &self.snapshots[ix];
        let root_raw = snap.paths.first().cloned().unwrap_or_default();
        let windows = root_raw.as_bytes().get(1) == Some(&b':');
        let root = normalize(&root_raw);
        // 樹裡的 id 相對於 root；ls 前綴對不上時（見 load_snapshot）id 本身就是完整樹狀路徑
        let full = if self.files_relative && !root.is_empty() {
            format!("{root}/{}", item.id)
        } else {
            item.id.to_string()
        };
        let source = format!("{}:{}", snap.id, snapshot_path(&full, windows));
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("還原到這裡".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(dirs))) = picked.await else {
                return;
            };
            let Some(dest) = dirs.into_iter().next() else {
                return;
            };
            let dest_str = dest.to_string_lossy().to_string();
            this.update(cx, |this, cx| {
                this.set_status(format!("還原中：{source} → {dest_str}"), cx)
            })
            .ok();
            let res = cx
                .background_spawn({
                    let source = source.clone();
                    let dest_str = dest_str.clone();
                    async move { rustic(&["restore", &source, &dest_str]) }
                })
                .await;
            this.update(cx, |this, cx| match res {
                Ok(_) => this.set_status(format!("已還原到 {dest_str}"), cx),
                Err(e) => this.set_status(format!("還原失敗：{e}"), cx),
            })
            .ok();
        })
        .detach();
    }

    fn load_usage(&mut self, cx: &mut Context<Self>) {
        self.set_status("計算 repo 空間用量…", cx);
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_spawn(async move {
                    let info: RepoInfo =
                        serde_json::from_slice(&rustic(&["repoinfo", "--json"])?)?;
                    anyhow::Ok(info.files.repo.iter().map(|f| f.size).sum::<u64>())
                })
                .await;
            this.update(cx, |this, cx| match res {
                Ok(total) => this.set_status(format!("repo 共佔用 {}", human_size(total)), cx),
                Err(e) => this.set_status(format!("查詢失敗：{e}"), cx),
            })
            .ok();
        })
        .detach();
    }
}

impl Render for RestoreApp {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let border = cx.theme().border;
        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                h_flex()
                    .p_2()
                    .gap_2()
                    .border_b_1()
                    .border_color(border)
                    .child(div().text_lg().child("rustic 還原（試作）"))
                    .children(self.jobs.iter().enumerate().map(|(ix, job)| {
                        let button = Button::new(("job", ix))
                            .label(job.label.clone())
                            .on_click(cx.listener(move |this, _, _, cx| this.select_job(ix, cx)));
                        if ix == self.job {
                            button.primary()
                        } else {
                            button.outline()
                        }
                    }))
                    .child(div().flex_1())
                    .child(
                        Button::new("usage")
                            .label("空間用量")
                            .on_click(cx.listener(|this, _, _, cx| this.load_usage(cx))),
                    ),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_start()
                    .child(
                        div()
                            .w(px(400.))
                            .h_full()
                            .border_r_1()
                            .border_color(border)
                            .child(DataTable::new(&self.table)),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .h_full()
                            .p_2()
                            .gap_2()
                            .child(Input::new(&self.search))
                            .child(div().flex_1().min_h_0().child(tree(
                                &self.tree,
                                |ix, entry, _selected, _, _| {
                                    let icon = if entry.is_folder() {
                                        IconName::Folder
                                    } else {
                                        IconName::File
                                    };
                                    ListItem::new(ix)
                                        .pl(px(16.) * entry.depth() as f32 + px(8.))
                                        .child(
                                            h_flex()
                                                .gap_2()
                                                .child(Icon::new(icon))
                                                .child(entry.item().label.clone()),
                                        )
                                },
                            ))),
                    ),
            )
            .child(
                h_flex()
                    .p_2()
                    .gap_2()
                    .border_t_1()
                    .border_color(border)
                    .items_start()
                    .child(
                        div()
                            .id("status")
                            .flex_1()
                            .min_w_0()
                            .max_h(px(96.))
                            .overflow_y_scroll()
                            .text_sm()
                            .child(self.status.clone()),
                    )
                    .child(
                        Button::new("copy-status")
                            .flex_shrink_0()
                            .label("複製訊息")
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    this.status.to_string(),
                                ))
                            })),
                    )
                    .child(
                        Button::new("restore")
                            .flex_shrink_0()
                            .primary()
                            .label("還原選取項目…")
                            .on_click(cx.listener(|this, _, _, cx| this.restore_selected(cx))),
                    ),
            )
    }
}

fn main() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::centered(size(px(1000.), px(640.)), cx)),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| RestoreApp::new(window, cx))
            })
            .expect("Failed to open window");
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 失敗代表樹狀路徑換不回 rustic restore 認得的快照路徑，還原會找不到節點。
    #[::core::prelude::v1::test]
    fn path_round_trip() {
        assert_eq!(normalize(r"D:\"), "D");
        assert_eq!(normalize(r"D:\Abyss"), "D/Abyss");
        assert_eq!(normalize("D/Abyss/Avalon.kdbx"), "D/Abyss/Avalon.kdbx");
        assert_eq!(snapshot_path("D/Abyss/Avalon.kdbx", true), r"D:\Abyss\Avalon.kdbx");
        assert_eq!(snapshot_path("D", true), r"D:\");
        assert_eq!(normalize("/private/tmp/src"), "private/tmp/src");
        assert_eq!(snapshot_path("private/tmp/src/a", false), "/private/tmp/src/a");
    }
}
