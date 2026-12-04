//! 快照內容：`rustic ls --json` 的路徑轉換、目錄樹、搜尋與還原目的地。

use std::collections::HashMap;
use std::path::{MAIN_SEPARATOR, Path, PathBuf};

/// ls 的樹狀形式：`/` 分隔、無頭尾分隔符、磁碟代號無冒號（`D:\Abyss` → `D/Abyss`）。
pub fn to_tree_form(p: &str) -> String {
    let p = p.replace('\\', "/");
    let p = match p.as_bytes() {
        [d, b':', ..] if d.is_ascii_alphabetic() => format!("{}{}", *d as char, &p[2..]),
        _ => p,
    };
    p.trim_matches('/').to_string()
}

/// [`to_tree_form`] 的反向：樹狀路徑 → `restore <id>:<path>` 的路徑。
pub fn to_snapshot_path(tree: &str, windows: bool) -> String {
    if !windows {
        return format!("/{tree}");
    }
    let (drive, rest) = tree.split_once('/').unwrap_or((tree, ""));
    format!("{drive}:\\{}", rest.replace('/', "\\"))
}

/// 每個快照 source 是樹的一個根節點，根節點名稱為原始 source 字串。
pub struct SnapshotTree {
    pub roots: Vec<Node>,
}

impl SnapshotTree {
    /// 沒有任何來源出現在快照裡。來源是單一檔案時根節點本身就是內容（`is_dir` 為 false）。
    pub fn is_empty(&self) -> bool {
        self.roots.iter().all(|r| r.is_dir && r.children.is_empty())
    }
}

pub struct Node {
    pub name: String,
    pub tree_path: String,
    pub children: Vec<Node>,
    /// ls 只有路徑，底下有其他路徑者視為資料夾；空資料夾會被當成檔案。
    pub is_dir: bool,
}

/// ls 的路徑由 rustic_core 以 `PathBuf::join` 組成（rustic_core 0.13.0 `blob/tree.rs` 的
/// `NodeStreamer`），分隔符是執行 rustic 的平台的 [`MAIN_SEPARATOR`]，Windows 上為 `\`。
pub fn build_tree(sources: &[String], ls_json: &[u8]) -> anyhow::Result<SnapshotTree> {
    build_tree_with_sep(sources, ls_json, MAIN_SEPARATOR)
}

fn build_tree_with_sep(
    sources: &[String],
    ls_json: &[u8],
    sep: char,
) -> anyhow::Result<SnapshotTree> {
    let mut paths: Vec<String> = serde_json::from_slice(ls_json)?;
    if sep != '/' {
        for p in &mut paths {
            *p = p.replace(sep, "/");
        }
    }
    let roots: Vec<String> = sources.iter().map(|s| to_tree_form(s)).collect();
    let mut builders: Vec<Builder> = sources
        .iter()
        .zip(&roots)
        .map(|(src, tree)| Builder::new(src.clone(), tree.clone()))
        .collect();

    for p in &paths {
        let best = roots
            .iter()
            .enumerate()
            .filter(|(_, r)| {
                r.is_empty()
                    || p.strip_prefix(r.as_str())
                        .is_some_and(|x| x.starts_with('/'))
            })
            .max_by_key(|(_, r)| r.len());
        if let Some((i, _)) = best {
            builders[i].insert(p);
        }
        for (b, r) in builders.iter_mut().zip(&roots) {
            if r == p {
                b.root_listed = true;
            }
        }
    }
    Ok(SnapshotTree {
        roots: builders.into_iter().map(Builder::finish).collect(),
    })
}

/// 只保留路徑（不分大小寫）包含 query 的節點與其祖先。
pub fn filter_tree(t: &SnapshotTree, query: &str) -> SnapshotTree {
    let q = query.to_lowercase();
    if q.is_empty() {
        return SnapshotTree {
            roots: t.roots.iter().map(clone_node).collect(),
        };
    }
    SnapshotTree {
        roots: t.roots.iter().filter_map(|n| filter_node(n, &q)).collect(),
    }
}

/// 還原目的地：資料夾 → dest/<name>；檔案 → dest（rustic 會放進既有資料夾）。
pub fn restore_target(dest_dir: &Path, node_name: &str, is_dir: bool) -> PathBuf {
    if is_dir {
        dest_dir.join(node_name)
    } else {
        dest_dir.to_path_buf()
    }
}

/// 節點在目的地的名稱：樹狀路徑的最後一段。根節點的 `name` 是 source 原字串
/// （`D:\`、`/home/a`），不能直接當資料夾名稱；整顆磁碟取磁碟代號，Unix 根目錄取 `root`。
pub fn restore_name(tree_path: &str) -> &str {
    match tree_path.rsplit('/').next() {
        Some(n) if !n.is_empty() => n,
        _ => "root",
    }
}

pub struct RestoreSummary {
    pub to_restore: u64,
    pub to_modify: u64,
    pub additional: u64,
}

/// 解析 dry-run stderr 的 `Files:` 行。
pub fn parse_restore_summary(stderr: &str) -> Option<RestoreSummary> {
    let line = stderr
        .lines()
        .find_map(|l| l.trim_start().strip_prefix("Files:"))?;
    let (mut to_restore, mut to_modify, mut additional) = (None, None, None);
    for part in line.split(',') {
        let mut it = part.split_whitespace();
        let Some(n) = it.next().and_then(|n| n.parse::<u64>().ok()) else {
            continue;
        };
        match it.collect::<Vec<_>>().join(" ").as_str() {
            "to restore" => to_restore = Some(n),
            "to modify" => to_modify = Some(n),
            "additional" => additional = Some(n),
            _ => {}
        }
    }
    Some(RestoreSummary {
        to_restore: to_restore?,
        to_modify: to_modify?,
        additional: additional?,
    })
}

fn clone_node(n: &Node) -> Node {
    Node {
        name: n.name.clone(),
        tree_path: n.tree_path.clone(),
        children: n.children.iter().map(clone_node).collect(),
        is_dir: n.is_dir,
    }
}

fn filter_node(n: &Node, q: &str) -> Option<Node> {
    let children: Vec<Node> = n
        .children
        .iter()
        .filter_map(|c| filter_node(c, q))
        .collect();
    if children.is_empty() && !n.tree_path.to_lowercase().contains(q) {
        return None;
    }
    Some(Node {
        name: n.name.clone(),
        tree_path: n.tree_path.clone(),
        children,
        is_dir: n.is_dir,
    })
}

struct Slot {
    name: String,
    tree_path: String,
    children: Vec<usize>,
}

/// 以陣列存放節點，依路徑查表接到父節點，建 N 筆路徑為 O(N)。
struct Builder {
    slots: Vec<Slot>,
    index: HashMap<String, usize>,
    /// ls 輸出裡有根節點本身的路徑
    root_listed: bool,
}

impl Builder {
    fn new(name: String, tree_path: String) -> Self {
        let mut index = HashMap::new();
        index.insert(tree_path.clone(), 0);
        Builder {
            slots: vec![Slot {
                name,
                tree_path,
                children: Vec::new(),
            }],
            index,
            root_listed: false,
        }
    }

    /// 呼叫端保證 `path` 位於根之下；缺少的祖先會一併補上。
    fn insert(&mut self, path: &str) -> usize {
        if let Some(&i) = self.index.get(path) {
            return i;
        }
        let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
        let parent = self.insert(parent);
        let i = self.slots.len();
        self.slots.push(Slot {
            name: name.to_string(),
            tree_path: path.to_string(),
            children: Vec::new(),
        });
        self.slots[parent].children.push(i);
        self.index.insert(path.to_string(), i);
        i
    }

    fn finish(self) -> Node {
        let mut slots: Vec<Option<Slot>> = self.slots.into_iter().map(Some).collect();
        fn take(slots: &mut [Option<Slot>], i: usize) -> Node {
            let s = slots[i].take().expect("每個節點只有一個父節點");
            let children: Vec<Node> = s.children.iter().map(|&c| take(slots, c)).collect();
            Node {
                name: s.name,
                tree_path: s.tree_path,
                is_dir: !children.is_empty(),
                children,
            }
        }
        let mut root = take(&mut slots, 0);
        // 有列出、底下卻沒有東西的根節點是單一檔案來源（空資料夾同樣會被當成檔案，見 Node::is_dir）
        root.is_dir = !root.children.is_empty() || !self.root_listed;
        root
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn names(nodes: &[Node]) -> Vec<&str> {
        nodes.iter().map(|n| n.name.as_str()).collect()
    }

    /// 失敗代表 Windows 上還原會報 `Node D not found in tree`。
    #[test]
    fn windows_paths_round_trip() {
        assert_eq!(to_tree_form(r"D:\"), "D");
        assert_eq!(to_tree_form(r"D:\Abyss"), "D/Abyss");
        assert_eq!(
            to_snapshot_path("D/Abyss/Avalon.kdbx", true),
            r"D:\Abyss\Avalon.kdbx"
        );
        assert_eq!(to_snapshot_path("D", true), r"D:\");
        assert_eq!(to_tree_form("/private/tmp/src"), "private/tmp/src");
        assert_eq!(
            to_snapshot_path("private/tmp/src/a", false),
            "/private/tmp/src/a"
        );
    }

    /// 失敗代表多來源快照只顯示第一個來源。
    #[test]
    fn build_tree_groups_by_source() {
        let ls = br#"["D","D/Abyss","D/Abyss/a.txt","E","E/shared","E/shared/b.txt"]"#;
        let t = build_tree(&[r"D:\".into(), r"E:\shared".into()], ls).unwrap();
        assert_eq!(t.roots.len(), 2);
        assert_eq!(t.roots[0].name, r"D:\");
        assert_eq!(t.roots[0].children[0].name, "Abyss");
        assert_eq!(t.roots[1].children[0].tree_path, "E/shared/b.txt");
    }

    /// 失敗代表 Windows 上 ls 輸出的 `\` 路徑沒有轉換，整顆磁碟的快照只顯示 `D:\`
    /// 而底下沒有任何項目，或資料夾來源的快照被當成沒有檔案。
    #[test]
    fn build_tree_accepts_backslash_ls_paths() {
        let ls = br#"["D","D\\Abyss","D\\Abyss\\a.txt","E","E\\shared","E\\shared\\b.txt"]"#;
        let t = build_tree_with_sep(&[r"D:\".into(), r"E:\shared".into()], ls, '\\').unwrap();
        assert!(!t.is_empty());
        assert_eq!(names(&t.roots[0].children), ["Abyss"]);
        assert_eq!(
            t.roots[0].children[0].children[0].tree_path,
            "D/Abyss/a.txt"
        );
        assert_eq!(names(&t.roots[1].children), ["b.txt"]);
    }

    /// 失敗代表來源是單一檔案的快照被顯示成「這個快照沒有任何檔案」，
    /// 或 ls 裡根本沒有來源路徑時沒有被當成空快照。
    #[test]
    fn file_source_is_not_an_empty_snapshot() {
        let ls = br#"["private","private/tmp","private/tmp/a.txt"]"#;
        let t = build_tree(&["/private/tmp/a.txt".into()], ls).unwrap();
        assert!(!t.roots[0].is_dir);
        assert!(!t.is_empty());
        let t = build_tree(&["/private/tmp/a.txt".into()], br#"["private"]"#).unwrap();
        assert!(t.is_empty());
    }

    /// 失敗代表來源的祖先目錄（`private`、`private/tmp`）變成根節點的子項，
    /// 或資料夾／檔案判斷錯誤。
    #[test]
    fn build_tree_skips_source_ancestors_and_marks_dirs() {
        let ls = br#"["private","private/tmp","private/tmp/src","private/tmp/src/d","private/tmp/src/d/f.txt","private/tmp/src/g.txt"]"#;
        let t = build_tree(&["/private/tmp/src".into()], ls).unwrap();
        let root = &t.roots[0];
        assert_eq!(root.name, "/private/tmp/src");
        assert!(root.is_dir);
        assert_eq!(names(&root.children), ["d", "g.txt"]);
        assert!(root.children[0].is_dir);
        assert!(!root.children[1].is_dir);
        assert_eq!(
            root.children[0].children[0].tree_path,
            "private/tmp/src/d/f.txt"
        );
    }

    /// 失敗代表搜尋區分大小寫，或結果漏掉祖先／帶入無關節點。
    #[test]
    fn filter_keeps_ancestors_case_insensitive() {
        let ls = "[\"src\",\"src/文件\",\"src/文件/年度報告.docx\",\"src/文件/季報告Q3.xlsx\",\"src/文件/照片.jpg\",\"src/音樂\",\"src/音樂/a.mp3\"]";
        let t = build_tree(&["/src".into()], ls.as_bytes()).unwrap();

        let f = filter_tree(&t, "年度報告");
        assert_eq!(f.roots.len(), 1);
        let docs = &f.roots[0].children;
        assert_eq!(names(docs), ["文件"]);
        assert_eq!(names(&docs[0].children), ["年度報告.docx"]);

        let f = filter_tree(&t, "q3");
        assert_eq!(names(&f.roots[0].children[0].children), ["季報告Q3.xlsx"]);

        assert!(filter_tree(&t, "不存在").roots.is_empty());
    }

    /// 失敗代表還原資料夾時內容散進使用者選的資料夾。
    #[test]
    fn restore_target_appends_folder_name() {
        assert_eq!(
            restore_target(Path::new("/dl"), "文件", true),
            Path::new("/dl/文件")
        );
        assert_eq!(
            restore_target(Path::new("/dl"), "a.txt", false),
            Path::new("/dl")
        );
    }

    /// 失敗代表還原整個來源時，目的地資料夾名稱是 `D:\` 或空字串，內容散進使用者選的資料夾。
    #[test]
    fn restore_name_for_roots() {
        assert_eq!(restore_name("D"), "D");
        assert_eq!(restore_name("private/tmp/src"), "src");
        assert_eq!(restore_name("D/文件/a.txt"), "a.txt");
        assert_eq!(restore_name(""), "root");
    }

    /// 失敗代表覆寫前的確認永遠不會出現。
    #[test]
    fn parse_restore_summary_reads_to_modify() {
        let s = "[WARN] Note: additional entries exist in destination\nFiles:  0 to restore, 3 unchanged, 0 verified, 1 to modify, 1 additional\nDirs:   0 to restore, 1 to modify, 0 additional\n";
        let r = parse_restore_summary(s).unwrap();
        assert_eq!((r.to_restore, r.to_modify, r.additional), (0, 1, 1));
        assert!(parse_restore_summary("nothing").is_none());
    }

    /// 失敗代表整顆磁碟的快照會讓畫面凍結。
    #[test]
    fn tree_build_100k_entries_under_budget() {
        let mut paths = vec!["\"D\"".to_string()];
        for i in 0..100_000 {
            paths.push(format!("\"D/dir{}/file{i}.bin\"", i / 100));
        }
        for d in 0..1000 {
            paths.push(format!("\"D/dir{d}\""));
        }
        let json = format!("[{}]", paths.join(","));

        let start = std::time::Instant::now();
        let t = build_tree(&[r"D:\".into()], json.as_bytes()).unwrap();
        let f = filter_tree(&t, "file9");
        let elapsed = start.elapsed();

        assert_eq!(t.roots[0].children.len(), 1000);
        assert!(!f.roots.is_empty());
        let budget = if cfg!(debug_assertions) { 5 } else { 1 };
        assert!(elapsed.as_secs_f64() < budget as f64, "耗時 {elapsed:?}");
        eprintln!("100k build+filter: {elapsed:?}");
    }
}
