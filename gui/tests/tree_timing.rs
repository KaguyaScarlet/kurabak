//! 量 `TreeState::set_items` 在 UI 執行緒上的耗時（還原畫面每次換快照或搜尋都會呼叫）。
//!
//! 需要真的 gpui `Application`（`TreeState::new` 要 `&mut App`），macOS 上只能在主執行緒啟動，
//! 所以用 `harness = false` 自己寫 main。只在 `RUSTIC_HELPER_IT=1` 時執行。
//!
//! 樹的形狀對應 `src/ui/restore.rs` 的 `view_items`：沒有搜尋或結果太多時只展開根節點；
//! 結果在 `EXPAND_LIMIT`（2000）以內才全部展開。
//!
//! 失敗代表打開 10 萬筆的快照、或上限內的搜尋結果全部展開時，UI 執行緒卡超過 200 ms。

use std::time::Instant;

use gpui_kit::AppContext as _;
use gpui_kit::component::tree::{TreeItem, TreeState};

const BUDGET_MS: f64 = 200.0;

/// 名稱、建樹函式、預期的列數
type Case = (&'static str, fn() -> Vec<TreeItem>, usize);

fn leaf(path: &str) -> TreeItem {
    TreeItem::new(
        format!("f{path}"),
        path.rsplit('/').next().unwrap().to_string(),
    )
}

/// 根節點展開，1000 個資料夾不展開，各 100 個檔案。
fn collapsed_100k() -> Vec<TreeItem> {
    let dirs = (0..1000).map(|d| {
        TreeItem::new(format!("dD/dir{d}"), format!("dir{d}"))
            .children((0..100).map(|i| leaf(&format!("D/dir{d}/file{}", d * 100 + i))))
    });
    vec![TreeItem::new("dD", r"D:\").children(dirs).expanded(true)]
}

/// 全部展開、共 2000 個節點：20 個資料夾各 99 個檔案。
fn expanded_flat_2000() -> Vec<TreeItem> {
    let dirs = (0..20).map(|d| {
        TreeItem::new(format!("dD/dir{d}"), format!("dir{d}"))
            .children((0..99).map(|i| leaf(&format!("D/dir{d}/f{i}"))))
            .expanded(true)
    });
    vec![TreeItem::new("dD", r"D:\").children(dirs).expanded(true)]
}

/// 全部展開、共約 2000 個節點，檔案在 12 層深的資料夾裡（展開項目的複製成本與深度成正比）。
fn expanded_deep_2000() -> Vec<TreeItem> {
    fn chain(prefix: String, level: usize, branch: usize) -> TreeItem {
        let path = format!("{prefix}/l{level}b{branch}");
        let item = TreeItem::new(format!("d{path}"), format!("l{level}b{branch}")).expanded(true);
        if level == 12 {
            item.children((0..150).map(|i| leaf(&format!("{path}/f{i}"))))
        } else {
            item.child(chain(path, level + 1, branch))
        }
    }
    let branches = (0..12).map(|b| chain("D".into(), 1, b));
    vec![
        TreeItem::new("dD", r"D:\")
            .children(branches)
            .expanded(true),
    ]
}

fn main() {
    if std::env::var("RUSTIC_HELPER_IT").as_deref() != Ok("1") {
        println!("tree_timing: skipped（設定 RUSTIC_HELPER_IT=1 才執行）");
        return;
    }
    gpui_kit::application().run(|cx| {
        let cases: [Case; 3] = [
            ("100k collapsed", collapsed_100k, 1 + 1000),
            ("2000 expanded, flat", expanded_flat_2000, 1 + 20 * 100),
            (
                "~2000 expanded, depth 12",
                expanded_deep_2000,
                1 + 12 * (12 + 150),
            ),
        ];
        let mut failed = false;
        for (name, build, rows) in cases {
            let items = build();
            let state = cx.new(|cx| TreeState::new(cx));
            let start = Instant::now();
            state.update(cx, |t, cx| t.set_items(items, cx));
            let ms = start.elapsed().as_secs_f64() * 1000.0;
            let got = state.read_with(cx, |t, _| {
                (0..).take_while(|&i| t.entry(i).is_some()).count()
            });
            let ok = ms < BUDGET_MS && got == rows;
            failed |= !ok;
            println!(
                "{} {name}: set_items {ms:.1} ms, {got} 列（預期 {rows}）",
                if ok { "ok  " } else { "FAIL" }
            );
        }
        std::process::exit(if failed { 1 } else { 0 });
    });
}
