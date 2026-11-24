//! 還原畫面（設計 §5.2）：左快照表格，右搜尋框與目錄樹，選一項後還原到使用者選的資料夾。

use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::component::button::*;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::list::ListItem;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::table::*;
use gpui_kit::component::tree::*;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rustic_helper::paths::Layout;
use rustic_helper::rustic::explain_error;

use crate::applog;
use crate::model::query::{self, SnapshotInfo, human_size};
use crate::model::snapshot::{
    Node, SnapshotTree, build_tree, filter_tree, restore_name, restore_target, to_snapshot_path,
};
use crate::ui::error_panel::{ErrorPanel, error_panel};

#[derive(Debug, Clone, PartialEq)]
pub enum RestoreEvent {
    Back,
}

impl EventEmitter<RestoreEvent> for RestoreView {}

/// 錯誤面板的內容；面板需要 `Window`，在 render 時才建立。
struct Failure {
    text: String,
    panel: Option<Entity<ErrorPanel>>,
}

impl Failure {
    fn new(what: &str, err: &anyhow::Error) -> Self {
        let text = failure_text(what, err);
        applog::line(&format!("{what}：{err:#}"));
        Failure { text, panel: None }
    }

    fn panel(&mut self, window: &mut Window, cx: &mut App) -> Entity<ErrorPanel> {
        self.panel
            .get_or_insert_with(|| error_panel(&self.text, window, cx))
            .clone()
    }
}

/// 能翻成白話時，第一行是「{what}：白話」，空一行後接完整內容；否則直接「{what}：完整內容」。
fn failure_text(what: &str, err: &anyhow::Error) -> String {
    let detail = format!("{err:#}");
    match explain_error(err) {
        Some(reason) => format!("{what}：{reason}\n\n{detail}"),
        None => format!("{what}：{detail}"),
    }
}

enum Load<T> {
    Loading,
    Failed(Failure),
    Ready(T),
}

enum Status {
    Idle(SharedString),
    Working(SharedString),
    Failed(Failure),
    Done(PathBuf),
}

struct SnapshotTable {
    rows: Vec<[String; 4]>,
}

impl TableDelegate for SnapshotTable {
    fn columns_count(&self, _: &App) -> usize {
        4
    }

    fn rows_count(&self, _: &App) -> usize {
        self.rows.len()
    }

    fn column(&self, col_ix: usize, cx: &App) -> Column {
        let rem = cx.theme().font_size;
        match col_ix {
            0 => Column::new("time", "時間").width(rems(8.75) * rem),
            1 => Column::new("id", "ID").width(rems(5.625) * rem),
            2 => Column::new("files", "檔案數").width(rems(5.) * rem),
            _ => Column::new("size", "大小").width(rems(5.625) * rem),
        }
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        SharedString::from(self.rows[row_ix][col_ix].clone())
    }
}

fn table_row(s: &SnapshotInfo) -> [String; 4] {
    [
        s.local_time(),
        s.short_id().to_string(),
        s.files.map(|n| n.to_string()).unwrap_or_default(),
        s.bytes.map(human_size).unwrap_or_default(),
    ]
}

/// [`TreeItem`] 內含 `Rc`，不能跨執行緒；背景先做成這個，UI 執行緒只做最後的轉換。
struct ViewItem {
    id: SharedString,
    label: SharedString,
    expanded: bool,
    children: Vec<ViewItem>,
}

/// TreeItem id：`d`／`f` 表示資料夾／檔案，後接樹狀路徑。
fn item_id(n: &Node) -> String {
    format!("{}{}", if n.is_dir { 'd' } else { 'f' }, n.tree_path)
}

fn parse_item_id(id: &str) -> Option<(bool, &str)> {
    let mut chars = id.chars();
    let is_dir = match chars.next()? {
        'd' => true,
        'f' => false,
        _ => return None,
    };
    Some((is_dir, chars.as_str()))
}

/// 搜尋結果在這個節點數以內才全部展開。gpui-base 0.9.0 `TreeState::add_entry`
/// （src/tree.rs）對每個展開的項目 `item.clone()`，而 `TreeItem` 的 Clone 會連整棵子樹一起複製，
/// 全展開的成本是所有節點深度的總和，且在 UI 執行緒上。
const EXPAND_LIMIT: usize = 2000;

struct Filtered {
    items: Vec<ViewItem>,
    /// 根節點以外、留在結果裡的節點數
    matched: usize,
    /// 有搜尋但結果超過 [`EXPAND_LIMIT`]，只展開根節點
    too_many: bool,
}

/// 沒有搜尋或結果太多時只展開根節點；否則全部展開。資料夾排在檔案前面。
fn view_items(tree: &SnapshotTree, query: &str) -> Filtered {
    fn convert(n: &Node, depth: usize, expand_all: bool) -> ViewItem {
        let mut kids: Vec<&Node> = n.children.iter().collect();
        kids.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.cmp(&b.name)));
        ViewItem {
            id: item_id(n).into(),
            label: n.name.clone().into(),
            expanded: expand_all || depth == 0,
            children: kids
                .into_iter()
                .map(|c| convert(c, depth + 1, expand_all))
                .collect(),
        }
    }
    fn count(n: &Node) -> usize {
        n.children.iter().map(|c| 1 + count(c)).sum()
    }
    let query = query.trim();
    let filtered = filter_tree(tree, query);
    let matched: usize = filtered.roots.iter().map(count).sum();
    let too_many = !query.is_empty() && matched > EXPAND_LIMIT;
    let expand_all = !query.is_empty() && !too_many;
    Filtered {
        items: filtered
            .roots
            .iter()
            .map(|r| convert(r, 0, expand_all))
            .collect(),
        matched,
        too_many,
    }
}

fn into_tree_item(v: ViewItem) -> TreeItem {
    TreeItem::new(v.id, v.label)
        .children(v.children.into_iter().map(into_tree_item))
        .expanded(v.expanded)
}

struct Selection {
    source: String,
    name: String,
    is_dir: bool,
    label: SharedString,
}

pub struct RestoreView {
    layout: Layout,
    job: String,
    snapshots: Load<Vec<SnapshotInfo>>,
    table: Entity<TableState<SnapshotTable>>,
    current: Option<usize>,
    /// 換快照時遞增，丟掉前一個快照晚到的 ls 結果
    tree_seq: u64,
    tree: Option<Load<Arc<SnapshotTree>>>,
    /// 每次重新篩選時遞增，丟掉較早送出、較晚完成的篩選結果
    filter_seq: u64,
    filtering: bool,
    shown_empty: bool,
    /// 搜尋結果太多未自動展開時的符合筆數
    too_many: Option<usize>,
    tree_state: Entity<TreeState>,
    search: Entity<InputState>,
    restoring: bool,
    status: Status,
    _subscriptions: Vec<Subscription>,
}

impl RestoreView {
    pub fn new(layout: Layout, job: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let table = cx.new(|cx| TableState::new(SnapshotTable { rows: vec![] }, window, cx));
        let tree_state = cx.new(|cx| TreeState::new(cx));
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("搜尋檔案或資料夾名稱"));
        let subscriptions = vec![
            cx.subscribe(&table, |this, _, ev: &TableEvent, cx| {
                if let TableEvent::SelectRow(ix) = ev {
                    this.load_tree(*ix, cx);
                }
            }),
            cx.subscribe(&search, |this, _, ev: &InputEvent, cx| {
                if let InputEvent::Change = ev {
                    this.apply_filter(cx);
                }
            }),
            cx.observe(&tree_state, |_, _, cx| cx.notify()),
        ];
        let mut this = Self {
            layout,
            job,
            snapshots: Load::Loading,
            table,
            current: None,
            tree_seq: 0,
            tree: None,
            filter_seq: 0,
            filtering: false,
            shown_empty: false,
            too_many: None,
            tree_state,
            search,
            restoring: false,
            status: Status::Idle("請選取左側的快照，再於右側選取檔案或資料夾".into()),
            _subscriptions: subscriptions,
        };
        this.load_snapshots(cx);
        this
    }

    fn load_snapshots(&mut self, cx: &mut Context<Self>) {
        self.snapshots = Load::Loading;
        let (layout, job) = (self.layout.clone(), self.job.clone());
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_spawn(async move { query::snapshots(&layout, &job) })
                .await;
            this.update(cx, |this, cx| {
                let rows = match &res {
                    Ok(s) => s.iter().map(table_row).collect(),
                    Err(_) => vec![],
                };
                this.table.update(cx, |t, cx| {
                    t.delegate_mut().rows = rows;
                    t.refresh(cx);
                });
                this.snapshots = match res {
                    Ok(s) => Load::Ready(s),
                    Err(e) => Load::Failed(Failure::new("讀取快照清單失敗", &e)),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn load_tree(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Load::Ready(snaps) = &self.snapshots else {
            return;
        };
        let Some(snap) = snaps.get(ix) else {
            return;
        };
        if self.current == Some(ix) && !matches!(self.tree, Some(Load::Failed(_))) {
            return;
        }
        let (id, paths) = (snap.id.clone(), snap.paths.clone());
        self.current = Some(ix);
        self.tree_seq += 1;
        self.filter_seq += 1;
        self.filtering = false;
        self.too_many = None;
        let seq = self.tree_seq;
        self.tree = Some(Load::Loading);
        self.tree_state
            .update(cx, |t, cx| t.set_items(Vec::<TreeItem>::new(), cx));
        cx.notify();

        let (layout, job) = (self.layout.clone(), self.job.clone());
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_spawn(async move {
                    let raw = query::ls(&layout, &job, &id)?;
                    build_tree(&paths, &raw)
                })
                .await;
            this.update(cx, |this, cx| {
                if this.tree_seq != seq {
                    return;
                }
                match res {
                    Ok(t) => {
                        this.tree = Some(Load::Ready(Arc::new(t)));
                        this.apply_filter(cx);
                    }
                    Err(e) => this.tree = Some(Load::Failed(Failure::new("讀取快照內容失敗", &e))),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn apply_filter(&mut self, cx: &mut Context<Self>) {
        let Some(Load::Ready(tree)) = &self.tree else {
            return;
        };
        let tree = tree.clone();
        self.filter_seq += 1;
        let seq = self.filter_seq;
        self.filtering = true;
        let query = self.search.read(cx).value().to_string();
        cx.spawn(async move |this, cx| {
            let f = cx
                .background_spawn(async move { view_items(&tree, &query) })
                .await;
            this.update(cx, |this, cx| {
                if this.filter_seq != seq {
                    return;
                }
                this.filtering = false;
                this.shown_empty = f.items.is_empty();
                this.too_many = f.too_many.then_some(f.matched);
                let items: Vec<TreeItem> = f.items.into_iter().map(into_tree_item).collect();
                this.tree_state.update(cx, |t, cx| t.set_items(items, cx));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn selection(&self, cx: &App) -> Option<Selection> {
        let Load::Ready(snaps) = &self.snapshots else {
            return None;
        };
        let snap = snaps.get(self.current?)?;
        let item = self.tree_state.read(cx).selected_item()?;
        let (is_dir, tree_path) = parse_item_id(&item.id)?;
        Some(Selection {
            source: format!(
                "{}:{}",
                snap.id,
                to_snapshot_path(tree_path, snap.is_windows())
            ),
            name: restore_name(tree_path).to_string(),
            is_dir,
            label: item.label.clone(),
        })
    }

    /// 還原前的 dry-run、覆寫確認或還原本身正在進行
    pub fn is_restoring(&self) -> bool {
        self.restoring
    }

    fn set_status(&mut self, status: Status, cx: &mut Context<Self>) {
        self.status = status;
        cx.notify();
    }

    fn restore_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.restoring {
            return;
        }
        let Some(sel) = self.selection(cx) else {
            return self.set_status(Status::Idle("請先於右側選取檔案或資料夾".into()), cx);
        };
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("還原至此資料夾".into()),
        });
        let (layout, job) = (self.layout.clone(), self.job.clone());
        cx.spawn_in(window, async move |this, cx| {
            let dest = match picked.await {
                Ok(Ok(Some(dirs))) => dirs.into_iter().next(),
                Ok(Err(e)) => {
                    let msg = format!("無法開啟資料夾選擇視窗：{e:#}");
                    applog::line(&msg);
                    let _ =
                        this.update(cx, |this, cx| this.set_status(Status::Idle(msg.into()), cx));
                    None
                }
                _ => None,
            };
            let Some(dest) = dest else {
                return;
            };
            let target = restore_target(&dest, &sel.name, sel.is_dir);
            applog::line(&format!(
                "{job}：還原 {} → {}",
                sel.source,
                target.display()
            ));
            let started = this.update(cx, |this, cx| {
                if this.restoring {
                    return false;
                }
                this.restoring = true;
                this.set_status(
                    Status::Working("正在檢查目的地是否有將被覆寫的檔案…".into()),
                    cx,
                );
                true
            });
            if !matches!(started, Ok(true)) {
                return;
            }

            let check = cx
                .background_spawn({
                    let (layout, job, source, target) = (
                        layout.clone(),
                        job.clone(),
                        sel.source.clone(),
                        target.clone(),
                    );
                    async move { query::restore_dry_run(&layout, &job, &source, &target) }
                })
                .await;
            let summary = match check {
                Ok(s) => s,
                Err(e) => {
                    this.update(cx, |this, cx| {
                        this.restoring = false;
                        this.set_status(Status::Failed(Failure::new("還原預檢失敗", &e)), cx);
                    })
                    .ok();
                    return;
                }
            };

            if summary.to_modify > 0 {
                let message = format!("目的地有 {} 個檔案將被覆寫，是否繼續？", summary.to_modify);
                let detail = target.display().to_string();
                let answer = cx
                    .prompt(
                        PromptLevel::Warning,
                        &message,
                        Some(&detail),
                        &["繼續", "取消"],
                    )
                    .await;
                if answer != Ok(0) {
                    applog::line(&format!("{job}：使用者取消覆寫，未還原"));
                    this.update(cx, |this, cx| {
                        this.restoring = false;
                        this.set_status(Status::Idle("已取消，未還原任何檔案".into()), cx);
                    })
                    .ok();
                    return;
                }
            }

            this.update(cx, |this, cx| {
                let text = format!("還原中：{} → {}", sel.label, target.display());
                this.set_status(Status::Working(text.into()), cx);
            })
            .ok();
            let res = cx
                .background_spawn({
                    let (source, target) = (sel.source.clone(), target.clone());
                    async move { query::restore(&layout, &job, &source, &target) }
                })
                .await;
            this.update(cx, |this, cx| {
                this.restoring = false;
                let status = match res {
                    Ok(()) => Status::Done(target),
                    Err(e) => Status::Failed(Failure::new("還原失敗", &e)),
                };
                this.set_status(status, cx);
            })
            .ok();
        })
        .detach();
    }

    fn open_folder(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if let Err(e) = super::open_path(&path) {
            let msg = format!("無法開啟 {}：{e}", path.display());
            applog::line(&msg);
            self.set_status(Status::Idle(msg.into()), cx);
        }
    }

    fn render_snapshots(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        match &mut self.snapshots {
            Load::Loading => loading("正在讀取快照清單…").into_any_element(),
            Load::Failed(f) => div().p_2().child(f.panel(window, cx)).into_any_element(),
            Load::Ready(s) if s.is_empty() => div()
                .p_3()
                .text_color(muted)
                .child("此 repo 尚無快照")
                .into_any_element(),
            Load::Ready(_) => DataTable::new(&self.table).into_any_element(),
        }
    }

    fn render_tree(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let text = |t: String| div().p_3().text_color(muted).child(t).into_any_element();
        match &mut self.tree {
            None => text("請選取左側的快照".into()),
            Some(Load::Loading) => loading("正在讀取快照內容…").into_any_element(),
            Some(Load::Failed(f)) => div().p_2().child(f.panel(window, cx)).into_any_element(),
            Some(Load::Ready(t)) if t.is_empty() => text("此快照沒有檔案".into()),
            Some(Load::Ready(_)) if self.shown_empty && !self.filtering => {
                let q = self.search.read(cx).value();
                text(format!("沒有符合「{}」的項目", q.trim()))
            }
            Some(Load::Ready(_)) => tree(&self.tree_state, |ix, entry, _selected, _, _| {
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
                            .min_w_0()
                            .child(Icon::new(icon).flex_shrink_0())
                            .child(div().min_w_0().truncate().child(entry.item().label.clone())),
                    )
            })
            .into_any_element(),
        }
    }

    fn render_status(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        match &mut self.status {
            Status::Idle(t) => div()
                .min_w_0()
                .text_sm()
                .text_color(muted)
                .child(t.clone())
                .into_any_element(),
            Status::Working(t) => loading(t.clone()).into_any_element(),
            Status::Failed(f) => f.panel(window, cx).into_any_element(),
            Status::Done(path) => {
                let path = path.clone();
                h_flex()
                    .gap_2()
                    .min_w_0()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .text_color(cx.theme().success)
                            .child(format!("✔ 已還原至 {}", path.display())),
                    )
                    .child(
                        Button::new("open-dest")
                            .flex_shrink_0()
                            .small()
                            .label("開啟資料夾")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_folder(path.clone(), cx)
                            })),
                    )
                    .into_any_element()
            }
        }
    }
}

fn loading(text: impl Into<SharedString>) -> impl IntoElement {
    h_flex()
        .gap_2()
        .p_3()
        .min_w_0()
        .child(Spinner::new().small())
        .child(div().min_w_0().text_sm().child(text.into()))
}

impl Render for RestoreView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let border = cx.theme().border;
        let selection = self.selection(cx);
        let restoring = self.restoring;
        let picked: SharedString = match &selection {
            Some(s) => format!("已選取：{}", s.label).into(),
            None => "尚未選取".into(),
        };

        let bar = h_flex()
            .gap_2()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(border)
            .child(
                Button::new("back")
                    .flex_shrink_0()
                    .small()
                    .label("← 返回")
                    .disabled(restoring)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(RestoreEvent::Back))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::BOLD)
                    .child(format!("{}：還原檔案", self.job)),
            );

        let left = div()
            .w(rems(26.25))
            .flex_shrink_0()
            .h_full()
            .border_r_1()
            .border_color(border)
            .child(self.render_snapshots(window, cx));

        let right =
            v_flex()
                .flex_1()
                .min_w_0()
                .h_full()
                .p_2()
                .gap_2()
                .child(Input::new(&self.search))
                .when_some(self.too_many.filter(|_| !self.filtering), |col, n| {
                    col.child(
                        div()
                            .min_w_0()
                            .text_sm()
                            .text_color(cx.theme().warning)
                            .child(format!(
                                "符合 {n} 筆，結果過多未自動展開；請縮小搜尋範圍或手動展開"
                            )),
                    )
                })
                .child(div().flex_1().min_h_0().child(self.render_tree(window, cx)))
                .child(
                    h_flex()
                        .gap_2()
                        .min_w_0()
                        .child(div().flex_1().min_w_0().truncate().text_sm().child(picked))
                        .child(
                            Button::new("restore")
                                .flex_shrink_0()
                                .primary()
                                .label("還原至…")
                                .disabled(selection.is_none() || restoring)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.restore_selected(window, cx)
                                })),
                        ),
                );

        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(bar)
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_start()
                    .child(left)
                    .child(right),
            )
            .child(
                div()
                    .id("restore-status")
                    .flex_shrink_0()
                    .max_h(rems(18.75))
                    .overflow_y_scroll()
                    .px_3()
                    .py_2()
                    .border_t_1()
                    .border_color(border)
                    .child(self.render_status(window, cx)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> SnapshotTree {
        let ls = "[\"src\",\"src/文件\",\"src/文件/報告\",\"src/文件/報告/年度報告.docx\",\"src/文件/筆記.txt\",\"src/a.txt\"]";
        build_tree(&["/src".into()], ls.as_bytes()).unwrap()
    }

    /// 失敗代表還原錯誤的白話原因或完整內容沒有出現在錯誤框裡。
    #[::core::prelude::v1::test]
    fn failure_text_keeps_reason_and_detail() {
        let detail = "rustic snapshots 失敗\nFatal: wrong password";
        let t = failure_text("讀取快照清單失敗", &anyhow::anyhow!(detail));
        assert_eq!(t, format!("讀取快照清單失敗：repo 密碼錯誤\n\n{detail}"));
        assert_eq!(
            failure_text("還原失敗", &anyhow::anyhow!("x 壞了")),
            "還原失敗：x 壞了"
        );
    }

    /// 失敗代表選取項目換不回樹狀路徑或資料夾判斷，還原會指到錯的路徑或把資料夾內容攤開。
    #[::core::prelude::v1::test]
    fn item_id_round_trip() {
        let t = sample();
        let docs = &t.roots[0].children[0];
        assert_eq!(parse_item_id(&item_id(docs)), Some((true, "src/文件")));
        let f = &docs.children[1];
        assert_eq!(
            parse_item_id(&item_id(f)),
            Some((false, "src/文件/筆記.txt"))
        );
        assert_eq!(parse_item_id("x"), None);
    }

    /// 失敗代表樹的顯示順序或展開規則錯了：資料夾要在檔案前面，
    /// 沒搜尋時只展開根節點，搜尋時結果要全部展開才看得到。
    #[::core::prelude::v1::test]
    fn view_items_sort_and_expand() {
        let t = sample();
        let v = view_items(&t, "").items;
        assert!(v[0].expanded);
        let labels: Vec<&str> = v[0].children.iter().map(|c| c.label.as_ref()).collect();
        assert_eq!(labels, ["文件", "a.txt"]);
        assert!(!v[0].children[0].expanded);

        let f = view_items(&t, " 報告 ");
        assert!(!f.too_many);
        let docs = &f.items[0].children[0];
        assert!(docs.expanded && docs.children[0].expanded);
        assert_eq!(docs.children.len(), 1);
        assert_eq!(docs.children[0].children[0].label.as_ref(), "年度報告.docx");
    }

    /// 10 萬個檔案、每 100 個一個資料夾的 Windows 快照。
    fn big_tree() -> SnapshotTree {
        let mut paths = vec!["\"D\"".to_string()];
        for i in 0..100_000 {
            paths.push(format!("\"D/dir{}/file{i}.bin\"", i / 100));
        }
        let json = format!("[{}]", paths.join(","));
        build_tree(&[r"D:\".into()], json.as_bytes()).unwrap()
    }

    /// 失敗代表搜尋結果很多時仍全部展開（UI 執行緒會複製整棵子樹而卡住），
    /// 或結果不多時沒有自動展開。
    #[::core::prelude::v1::test]
    fn search_expands_only_small_results() {
        let t = big_tree();
        let f = view_items(&t, "file");
        assert!(f.too_many);
        assert_eq!(f.matched, 101_000);
        assert!(f.items[0].expanded);
        assert!(f.items[0].children.iter().all(|d| !d.expanded));

        let f = view_items(&t, "dir7/");
        assert!(!f.too_many);
        assert_eq!(f.matched, 1 + 100);
        assert!(f.items[0].children[0].expanded);
    }

    /// 失敗代表 UI 執行緒上把 10 萬筆項目轉成 TreeItem 太慢，打開大快照時畫面會卡住。
    /// `TreeState::set_items` 的耗時由 `tests/tree_timing.rs` 量。
    #[::core::prelude::v1::test]
    fn tree_item_conversion_100k_under_budget() {
        let f = view_items(&big_tree(), "");
        let start = std::time::Instant::now();
        let items: Vec<TreeItem> = f.items.into_iter().map(into_tree_item).collect();
        let elapsed = start.elapsed();

        assert_eq!(items[0].children.len(), 1000);
        let budget = if cfg!(debug_assertions) { 1.0 } else { 0.2 };
        assert!(elapsed.as_secs_f64() < budget, "耗時 {elapsed:?}");
        eprintln!("100k TreeItem conversion: {elapsed:?}");
    }
}
