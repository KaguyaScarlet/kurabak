//! 由描述檔產生 rustic 的設定檔與排除清單，並在寫檔前顯示 diff（DESIGN.md §9）。
//!
//! 產生物允許手改 —— 改了 rustic 照樣讀。唯一的問題是下次重新產生時會被靜默覆蓋，
//! 所以這裡的重點是「寫檔前先讓人看到自己改了什麼」。

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Serialize;

use crate::job::Job;
use crate::paths::{Layout, toml_path};
use crate::template::{BackendKind, RUSTIC_TOML_TEMPLATE, Template, exclude_list};

/// 一次 `apply` 要寫出的所有檔案。
#[derive(Debug, Clone)]
pub struct Plan {
    pub files: Vec<PlannedFile>,
}

#[derive(Debug, Clone)]
pub struct PlannedFile {
    pub path: PathBuf,
    pub content: String,
    /// 這個檔案是什麼，用於 diff 的標頭。
    pub label: String,
}

impl PlannedFile {
    /// 磁碟上現有的內容。不存在時為 `None`。
    pub fn existing(&self) -> Option<String> {
        std::fs::read_to_string(&self.path).ok()
    }

    /// 與磁碟上的內容有差異嗎？
    pub fn differs(&self) -> bool {
        self.existing().as_deref() != Some(self.content.as_str())
    }

    pub fn diff(&self) -> Option<String> {
        let old = self.existing().unwrap_or_default();
        unified_diff(&old, &self.content, &self.path.display().to_string())
    }

    pub fn write(&self) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("建立目錄 {} 失敗", parent.display()))?;
        }
        write_text(&self.path, &self.content)
    }
}

impl Plan {
    pub fn changed(&self) -> Vec<&PlannedFile> {
        self.files.iter().filter(|f| f.differs()).collect()
    }

    pub fn write_all(&self) -> Result<()> {
        for f in &self.files {
            f.write()?;
        }
        Ok(())
    }
}

/// 產生一個 job 的所有產生物。不碰磁碟上的既有檔案。
pub fn plan(job: &Job, template: &Template, layout: &Layout) -> Result<Plan> {
    let paths = layout.job(&job.name);
    let merged = merge_iglobs(job, template, layout)?;
    let rustic_toml = render_rustic_toml(job, template, layout, merged.is_some())?;

    let mut files = vec![PlannedFile {
        path: layout.rustic_profile(job.profile()),
        content: rustic_toml,
        label: "rustic 設定檔".to_string(),
    }];
    if let Some(content) = merged {
        files.push(PlannedFile {
            path: paths.merged_iglobs(),
            content,
            label: "合併後的排除清單".to_string(),
        });
    }
    Ok(Plan { files })
}

/// 組出 rustic 的 repository 字串（DESIGN.md §3.5、§13 防護 2）。
pub fn repository_string(job: &Job, template: &Template) -> Result<String> {
    let path = job.repo_path();
    match template.kind {
        BackendKind::Rclone => {
            let remote = job.remote.as_deref().unwrap_or_default();
            if remote.is_empty() {
                bail!(
                    "模板 {} 是 rclone 後端，job.toml 必須指定 remote",
                    template.name
                );
            }
            if remote.contains(':') {
                bail!("remote 名稱不可含冒號，收到 {remote:?}");
            }
            Ok(format!("rclone:{remote}:{path}"))
        }
        // rustic 判定本機路徑的條件是「冒號前只有一個字元，且整個字串不含正斜線」，
        // 否則就把冒號前的部分當 scheme。`C:/rustic/repo` 因此會被判成 scheme "C"
        // 而失敗（rustic_backend 0.7.0 util.rs 的 location_to_type_and_path，
        // 該 case 在它的測試裡標了 #[should_panic]）。一律轉成反斜線。
        BackendKind::Local => {
            if job.remote.is_some() {
                bail!("模板 {} 是本機後端，不該指定 remote", template.name);
            }
            let path = path.replace('/', "\\");
            // 由 name 推導出來的 `rustic\<name>` 是相對路徑，repo 會建在排程行程的
            // 當前目錄底下 —— 位置由誰啟動它決定。反斜線那一關擋不到這個。
            if !is_absolute_windows_path(&path) {
                bail!(
                    "本機 repo 路徑必須是絕對路徑，收到 {path:?}。\n\
                     在 job.toml 寫明 repo-path，例如 'E:\\rustic\\{}'。",
                    job.name
                );
            }
            Ok(path)
        }
        BackendKind::Rest => {
            if job.remote.is_some() {
                bail!("模板 {} 是 rest 後端，不該指定 remote", template.name);
            }
            Ok(format!("rest:{path}"))
        }
        BackendKind::Opendal => {
            if job.remote.is_some() {
                bail!(
                    "模板 {} 是 opendal 後端，服務參數請寫在 repo-path，不要用 remote",
                    template.name
                );
            }
            Ok(format!("opendal:{path}"))
        }
    }
}

/// 碟符開頭（`C:\…`）或 UNC（`\\server\share`）。
///
/// 在非 Windows 主機上產生給 Windows 用的設定是常態（測試、跨平台開發），所以不能
/// 用 `Path::is_absolute` —— 它在 macOS 上會說 `C:\rustic` 不是絕對路徑。
fn is_absolute_windows_path(path: &str) -> bool {
    if path.starts_with("\\\\") {
        return true;
    }
    let mut chars = path.chars();
    matches!(
        (chars.next(), chars.next(), chars.next()),
        (Some(c), Some(':'), Some('\\')) if c.is_ascii_alphabetic()
    )
}

#[derive(Serialize)]
struct EnvEntry {
    comment_lines: Vec<String>,
    name: String,
    value: String,
}

#[derive(Serialize)]
struct SnapshotEntry {
    sources: Vec<String>,
}

#[derive(Serialize)]
struct KeepEntry {
    field: String,
    value: i32,
}

#[derive(Serialize)]
struct OptionEntry {
    name: String,
    value: String,
}

#[derive(Serialize)]
struct RenderContext {
    header_lines: Vec<String>,
    profile: String,
    log_file: String,
    env: Vec<EnvEntry>,
    repository: String,
    repo_options: Vec<OptionEntry>,
    password_file: String,
    cache_dir: String,
    label: String,
    description: Option<String>,
    iglob_files: Vec<String>,
    snapshots: Vec<SnapshotEntry>,
    keep: Vec<KeepEntry>,
    keep_tags: Vec<String>,
}

/// 產生 `%APPDATA%\rustic\config\<name>.toml` 的內容。
pub fn render_rustic_toml(
    job: &Job,
    template: &Template,
    layout: &Layout,
    has_merged_iglobs: bool,
) -> Result<String> {
    let paths = layout.job(&job.name);

    let mut header_lines = vec![
        format!("此檔由 rustic-helper 產生，來源：{}", paths.descriptor().display()),
        "直接修改本檔可以生效，但下次 apply 會顯示差異並詢問是否覆寫。".to_string(),
        "要讓改動長久生效，請改 job.toml。".to_string(),
        String::new(),
        format!("模板：{}（{}）", template.name, template.description),
    ];
    header_lines.extend(template.doc.iter().cloned());

    let mut env: Vec<EnvEntry> = Vec::new();

    // rclone 以登入使用者身分執行時本來就找得到 rclone.conf，寫絕對路徑是為了讓這份
    // 設定自我描述：換使用者或改以其他身分執行時會直接報錯，而不是靜默用到別份設定
    // （DESIGN.md §3.3）。
    if template.kind == BackendKind::Rclone {
        if let Some(conf) = rclone_config_path() {
            env.push(EnvEntry {
                comment_lines: vec![
                    "rclone 設定檔的絕對路徑。RCLONE_CONFIG 是取代預設搜尋，不是追加。".to_string(),
                ],
                name: "RCLONE_CONFIG".to_string(),
                value: toml_literal(&toml_path(&conf)),
            });
        }
    }

    for e in &template.env {
        env.push(EnvEntry {
            comment_lines: comment_lines(e.why.as_deref()),
            name: e.name.clone(),
            value: toml_literal(&e.value),
        });
    }

    if let Some(bw) = &job.bw_limit {
        env.push(EnvEntry {
            comment_lines: vec!["上行頻寬上限，由 job.toml 的 bw-limit 指定。".to_string()],
            name: "RCLONE_BWLIMIT".to_string(),
            value: toml_literal(bw),
        });
    }

    // [extra-env] 放最後，這樣它蓋得掉模板的同名設定。
    for (name, value) in &job.extra_env {
        env.retain(|e| &e.name != name);
        env.push(EnvEntry {
            comment_lines: vec!["來自 job.toml 的 [extra-env]。".to_string()],
            name: name.clone(),
            value: toml_literal(value),
        });
    }

    let ctx = RenderContext {
        header_lines,
        profile: job.profile().to_string(),
        log_file: toml_literal(&toml_path(&paths.log_file())),
        env,
        repository: toml_literal(&repository_string(job, template)?),
        repo_options: job
            .repo_options
            .iter()
            .map(|(name, value)| OptionEntry {
                name: name.clone(),
                value: toml_literal(value),
            })
            .collect(),
        password_file: toml_literal(&toml_path(&paths.password_file())),
        cache_dir: toml_literal(&toml_path(&paths.cache_dir())),
        label: toml_literal(job.label()),
        description: (!job.description.is_empty()).then(|| toml_literal(&job.description)),
        iglob_files: if has_merged_iglobs {
            vec![toml_literal(&toml_path(&paths.merged_iglobs()))]
        } else {
            Vec::new()
        },
        snapshots: vec![SnapshotEntry {
            // [backup] 頂層放 sources 會被 rustic 拒絕（BackupCmd::validate），
            // 來源一定要放進 [[backup.snapshots]]。
            sources: job.sources.iter().map(|s| toml_literal(s)).collect(),
        }],
        keep: job
            .keep_fields()
            .into_iter()
            .map(|(field, value)| KeepEntry { field, value })
            .collect(),
        keep_tags: job.keep_tags.iter().map(|t| toml_literal(t)).collect(),
    };

    let mut env_engine = minijinja::Environment::new();
    env_engine
        .add_template("rustic", RUSTIC_TOML_TEMPLATE)
        .context("內建的 rustic.toml 模板有語法錯誤（這是 bug）")?;
    let tmpl = env_engine.get_template("rustic")?;
    let rendered = tmpl
        .render(minijinja::Value::from_serialize(&ctx))
        .context("套用 rustic.toml 模板失敗")?;
    Ok(tidy(&rendered))
}

/// 合併所有排除清單。沒有任何清單要合併時回傳 `None`。
pub fn merge_iglobs(job: &Job, template: &Template, layout: &Layout) -> Result<Option<String>> {
    let paths = layout.job(&job.name);
    let names: Vec<String> = match &job.excludes {
        Some(list) => list.clone(),
        None => template.default_excludes.clone(),
    };

    let custom = match &job.custom_iglobs {
        Some(filename) => {
            let path = paths.custom_iglobs(filename);
            let text = std::fs::read_to_string(&path)
                .with_context(|| format!("讀取自訂排除清單 {} 失敗", path.display()))?;
            Some((path, text))
        }
        None => None,
    };

    if names.is_empty() && custom.is_none() {
        return Ok(None);
    }

    let mut out = String::new();
    out.push_str(&format!(
        "# 此檔由 rustic-helper 產生，來源：{}\n",
        paths.descriptor().display()
    ));
    out.push_str("# 直接修改本檔可以生效，但下次 apply 會顯示差異並詢問是否覆寫。\n");
    out.push_str("# 要讓改動長久生效，請改 job.toml 的 excludes，或改自訂清單本身。\n");

    for name in &names {
        let text = exclude_list(name, layout)?;
        validate_iglobs(&text, &format!("清單庫 {name}"))?;
        out.push_str(&format!("\n# ── 繼承自清單庫：{name} ──\n"));
        out.push_str(text.trim_end_matches('\n'));
        out.push('\n');
    }

    if let Some((path, text)) = &custom {
        validate_iglobs(text, &path.display().to_string())?;
        out.push_str(&format!("\n# ── 本 job 自訂：{} ──\n", path.display()));
        out.push_str(text.trim_end_matches('\n'));
        out.push('\n');
    }

    Ok(Some(out))
}

/// 每一行都必須以 `!` 開頭（DESIGN.md §13 防護 7）。
///
/// rustic 把清單的每一行原封不動送進 `ignore` crate 的 `OverrideBuilder::add()`。
/// 在 override 的語意裡 `!` 開頭是排除，不帶 `!` 的是「只包含這些」；而
/// `Override::matched()` 在「存在任何不帶 `!` 的 glob」時，會把未匹配的檔案一律
/// 判定為 ignore（ignore 0.4.33 overrides.rs：`num_whitelists()` 回傳的其實是
/// `self.0.num_ignores()`，也就是不帶 `!` 的數量）。
///
/// 也就是說，清單裡混進**一行**不帶 `!` 的 pattern，整顆碟就只剩那一行匹配到的檔案
/// 會被備份。這個錯誤不會有任何報錯，只會讓快照突然變小。
///
/// 空行與**頂格**的 `#` 開頭會被 `GitignoreBuilder::add_line()` 跳過，是安全的；
/// 縮排過的 `#` 不會被跳過，所以註解必須頂格。
pub fn validate_iglobs(text: &str, source: &str) -> Result<()> {
    for (i, line) in text.lines().enumerate() {
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        if !line.starts_with('!') {
            bail!(
                "{source} 第 {} 行沒有以 '!' 開頭：{line:?}\n\
                 這一行會讓整份清單翻轉成白名單，其餘檔案全部不會進快照。\n\
                 （註解必須頂格寫 '#'，縮排過的 '#' 會被當成 pattern。）",
                i + 1
            );
        }
    }
    Ok(())
}

/// 寫檔：無 BOM、行尾一律 `\n`（DESIGN.md §13 防護 6）。
pub fn write_text(path: &Path, text: &str) -> Result<()> {
    std::fs::write(path, text.replace("\r\n", "\n"))
        .with_context(|| format!("寫入 {} 失敗", path.display()))
}

/// 把字串寫成 TOML 字面值（含引號）。
///
/// 優先用 literal string（單引號，不做跳脫），這樣 `D:\` 這種反斜線結尾的路徑不會
/// 被讀成跳脫序列（DESIGN.md §13 防護 8）。字串本身含單引號或控制字元時才退回
/// basic string。
pub fn toml_literal(s: &str) -> String {
    let needs_escaping = s.contains('\'') || s.chars().any(|c| c.is_control());
    if !needs_escaping {
        return format!("'{s}'");
    }
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// 產生 unified diff。兩邊相同時回傳 `None`。
pub fn unified_diff(old: &str, new: &str, label: &str) -> Option<String> {
    if old == new {
        return None;
    }
    let diff = similar::TextDiff::from_lines(old, new);
    let mut out = diff
        .unified_diff()
        .context_radius(3)
        .header(&format!("{label}（磁碟上）"), &format!("{label}（將寫入）"))
        .to_string();
    if !out.ends_with('\n') {
        out.push('\n');
    }
    Some(out)
}

/// 逐行摘要：只列出增減的行，供 `apply` 的預設輸出（DESIGN.md §9）。
pub fn diff_summary(old: &str, new: &str, max_lines: usize) -> String {
    let diff = similar::TextDiff::from_lines(old, new);
    let mut lines = Vec::new();
    let mut truncated = 0usize;
    for change in diff.iter_all_changes() {
        let sign = match change.tag() {
            similar::ChangeTag::Delete => '-',
            similar::ChangeTag::Insert => '+',
            similar::ChangeTag::Equal => continue,
        };
        if lines.len() >= max_lines {
            truncated += 1;
            continue;
        }
        lines.push(format!("  {sign} {}", change.value().trim_end()));
    }
    if truncated > 0 {
        lines.push(format!("  … 另有 {truncated} 行差異，用 (d) 看完整 diff"));
    }
    lines.join("\n")
}

/// 產生 wizard 要寫出的 `job.toml`，把推導理由寫成註解（DESIGN.md §6）。
///
/// 產生物是一般的 TOML 檔，之後由人手改；這裡只負責第一份。
pub fn render_job_toml(job: &Job, template: &Template) -> String {
    let mut out = String::new();
    let push_why = |out: &mut String, why: &Option<String>| {
        if let Some(w) = why {
            for line in w.trim().lines() {
                out.push_str(&format!("# {}\n", line.trim_end()));
            }
        }
    };

    out.push_str("# rustic-helper 的備份工作描述檔。這是整組設定的唯一真實來源：\n");
    out.push_str("# rustic 的設定檔與排除清單都由它產生，改完請執行 `rustic-helper apply`。\n");
    out.push_str("#\n");
    out.push_str("# 打錯的 key 會直接報錯而不是被忽略，所以放心改。\n\n");

    out.push_str("# ── 身分 ──────────────────────────────────────\n");
    out.push_str(&format!("name        = {}\n", toml_literal(&job.name)));
    out.push_str(&format!(
        "description = {}\n\n",
        toml_literal(&job.description)
    ));

    out.push_str("# ── 來源 ──────────────────────────────────────\n");
    out.push_str("# 反斜線結尾必須用單引號（TOML literal string，不做轉義）。\n");
    out.push_str("# 雙引號要寫成 \"D:\\\\\"。\n");
    out.push_str("sources = [");
    for (i, s) in job.sources.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push_str(&toml_literal(s));
    }
    out.push_str("]\n\n");

    out.push_str("# ── 目的地 ────────────────────────────────────\n");
    out.push_str(&format!(
        "backend   = {:<20} # {}\n",
        toml_literal(&job.backend),
        template.description
    ));
    if let Some(remote) = &job.remote {
        out.push_str(&format!(
            "remote    = {:<20} # rclone remote 名稱\n",
            toml_literal(remote)
        ));
    }
    // 省略時由 name 推導。產生器不得把推導結果寫成明確的值：那會讓同一個值同時
    // 存在 name 與 repo-path 兩處，改了 name 之後 repo 仍指向舊路徑。
    match &job.repo_path {
        Some(p) => out.push_str(&format!("repo-path = {}\n\n", toml_literal(p))),
        None => out.push_str(&format!(
            "# repo-path = {}   # 省略時由 name 推導成這個值\n\n",
            toml_literal(&job.repo_path())
        )),
    }

    out.push_str("# ── 排除（順序即優先序）────────────────────────\n");
    out.push_str("# 整行刪掉會沿用模板預設；寫成 excludes = [] 則一份都不繼承。\n");
    out.push_str("excludes = [");
    for (i, e) in job.excludes.iter().flatten().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push_str(&toml_literal(e));
    }
    out.push_str("]\n");
    match &job.custom_iglobs {
        Some(f) => out.push_str(&format!(
            "custom-iglobs = {} # 相對於 job 目錄\n\n",
            toml_literal(f)
        )),
        None => out.push_str("# custom-iglobs = 'custom.iglobs'  # 本 job 自訂的排除，相對於 job 目錄\n\n"),
    }

    out.push_str("# ── init 參數（init 之後不可改）────────────────\n");
    out.push_str("# 改了只會影響新資料，舊 pack 要全量 repack 等於重傳整個 repo。\n");
    if let Some(size) = &job.estimated_size {
        out.push_str(&format!("estimated-size = {}\n", toml_literal(size)));
    }
    if let Some(v) = &job.chunk_size {
        push_why(&mut out, &template.init.chunk_size.as_ref().and_then(|d| d.why.clone()));
        out.push_str(&format!("chunk-size     = {}\n", toml_literal(v)));
    }
    if let Some(v) = job.compression {
        push_why(&mut out, &template.init.compression.as_ref().and_then(|d| d.why.clone()));
        out.push_str(&format!("compression    = {v}\n"));
    }
    if let Some(v) = &job.pack_size {
        push_why(&mut out, &template.init.pack_size.as_ref().and_then(|d| d.why.clone()));
        out.push_str(&format!("pack-size      = {}\n", toml_literal(v)));
    }
    out.push('\n');

    out.push_str("# ── 排程 ──────────────────────────────────────\n");
    out.push_str(&format!(
        "backup-at = {}\n\n",
        toml_literal(&job.backup_at)
    ));

    if let Some(bw) = &job.bw_limit {
        out.push_str("# ── 頻寬（per-job 自行管理）────────────────────\n");
        out.push_str(&format!("bw-limit = {}\n\n", toml_literal(bw)));
    }

    out.push_str("# ── 保留策略 ──────────────────────────────────\n");
    if !job.keep_tags.is_empty() {
        out.push_str("# 帶這些 tag 的快照永久保留，用 `rustic tag --add keep <id>` 標記。\n");
        out.push_str("keep-tags = [");
        for (i, t) in job.keep_tags.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            out.push_str(&toml_literal(t));
        }
        out.push_str("]\n");
    }
    out.push('\n');

    out.push_str("# ⚠ 以下都是 TOML table。table 標頭之後的裸 key 都屬於那個 table，\n");
    out.push_str("#   所以新增頂層設定要加在這一行之上。\n");
    out.push_str("[keep]\n");
    for (field, value) in job.keep_fields() {
        let name = field.trim_start_matches("keep-");
        out.push_str(&format!("{name:<7} = {value}\n"));
    }
    out.push('\n');

    out.push_str("[maintain-at]\n");
    out.push_str(&format!("day  = {}\n", toml_literal(&job.maintain_at.day)));
    out.push_str(&format!("time = {}\n", toml_literal(&job.maintain_at.time)));
    out.push('\n');

    if !job.repo_options.is_empty() {
        out.push_str("# 後端專屬參數，寫進 rustic 的 [repository.options]。\n");
        out.push_str("[repo-options]\n");
        for (k, v) in &job.repo_options {
            out.push_str(&format!("{k} = {}\n", toml_literal(v)));
        }
        out.push('\n');
    }

    out.push_str("# 逃生口：任意環境變數覆寫，會蓋掉模板的同名值。\n");
    out.push_str("[extra-env]\n");
    for (k, v) in &job.extra_env {
        out.push_str(&format!("{k} = {}\n", toml_literal(v)));
    }

    out
}

fn comment_lines(why: Option<&str>) -> Vec<String> {
    why.map(|w| w.trim().lines().map(|l| l.trim_end().to_string()).collect())
        .unwrap_or_default()
}

/// rclone 設定檔的預設位置。
pub fn rclone_config_path() -> Option<PathBuf> {
    if let Some(v) = std::env::var_os("RCLONE_CONFIG") {
        return Some(PathBuf::from(v));
    }
    // rclone 在 Windows 上讀 %APPDATA%\rclone\rclone.conf。
    if let Some(appdata) = std::env::var_os("APPDATA") {
        return Some(PathBuf::from(appdata).join("rclone").join("rclone.conf"));
    }
    directories::BaseDirs::new().map(|d| d.config_dir().join("rclone").join("rclone.conf"))
}

/// 收掉模板留下的多餘空行與行尾空白，讓 diff 只反映真正的設定差異。
fn tidy(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    // 空行延後到確定後面還有內容時才寫出，這樣開頭與結尾都不會留空行。
    let mut pending_blank = false;
    for line in text.lines() {
        let line = line.trim_end();
        if line.is_empty() {
            pending_blank = !out.is_empty();
        } else {
            if pending_blank {
                out.push('\n');
                pending_blank = false;
            }
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::template::Template;

    fn job(extra: &str) -> Job {
        let text = format!(
            r#"
name = "d-drive"
description = "D 碟全碟備份"
sources = ['D:\']
backend = "gdrive-media"
remote = "gdrive"
backup-at = "02:00"
bw-limit = "8M"
keep-tags = ["keep", "archive"]
{extra}

[keep]
last = 3
daily = 14

[maintain-at]
day = "Sunday"
time = "04:00"
"#
        );
        Job::parse(&text).unwrap()
    }

    fn template(name: &str) -> Template {
        Template::from_str(name, crate::template::builtin_template(name).unwrap(), false).unwrap()
    }

    fn layout() -> Layout {
        Layout::new(r"C:\rustic", r"C:\Users\u\AppData\Roaming\rustic\config")
    }

    /// 反斜線結尾的來源路徑用雙引號寫是 TOML 語法錯誤，寫進 basic string 則 `\t`
    /// 之類會被當成跳脫序列。
    #[test]
    fn paths_are_written_as_toml_literal_strings() {
        assert_eq!(toml_literal(r"D:\"), r"'D:\'");
        assert_eq!(toml_literal(r"D:\temp"), r"'D:\temp'");
        // 單引號無法出現在 literal string 裡，只能退回 basic string。
        assert_eq!(toml_literal(r"D:\it's"), r#""D:\\it's""#);
    }

    /// 產生物必須能被 toml 解析 —— 這是最基本的一關，型別層級的驗證在
    /// tests/templates.rs 用 rustic 自己的 RusticConfig 做。
    #[test]
    fn generated_config_is_valid_toml() {
        let out =
            render_rustic_toml(&job(""), &template("gdrive-media"), &layout(), true).unwrap();
        let parsed: toml::Value = toml::from_str(&out).unwrap_or_else(|e| panic!("{e}\n---\n{out}"));
        assert!(parsed.get("backup").is_some());
    }

    /// 來源放在 [backup] 頂層會被 rustic 的 BackupCmd::validate 拒絕。
    #[test]
    fn sources_go_into_backup_snapshots_not_backup() {
        let out =
            render_rustic_toml(&job(""), &template("gdrive-media"), &layout(), true).unwrap();
        let parsed: toml::Value = toml::from_str(&out).unwrap();
        let backup = parsed.get("backup").unwrap();
        assert!(
            backup.get("sources").is_none(),
            "[backup] 頂層不可以有 sources"
        );
        let snapshots = backup.get("snapshots").unwrap().as_array().unwrap();
        assert_eq!(snapshots.len(), 1);
        assert_eq!(
            snapshots[0].get("sources").unwrap().as_array().unwrap()[0]
                .as_str()
                .unwrap(),
            r"D:\"
        );
    }

    #[test]
    fn rclone_repository_string() {
        let out = repository_string(&job(""), &template("gdrive-media")).unwrap();
        assert_eq!(out, "rclone:gdrive:rustic/d-drive");
    }

    /// `C:/rustic/repo` 會被 rustic 判成 scheme "C"。
    #[test]
    fn local_repository_string_never_contains_forward_slashes() {
        let text = r#"
name = "usb"
sources = ['D:\']
backend = "local"
repo-path = "E:/backups/usb"
backup-at = "02:00"

[keep]
last = 3

[maintain-at]
day = "Sunday"
time = "04:00"
"#;
        let j = Job::parse(text).unwrap();
        let out = repository_string(&j, &template("local")).unwrap();
        assert_eq!(out, r"E:\backups\usb");
        assert!(!out.contains('/'));
    }

    /// 由 name 推導出來的 `rustic\usb` 是相對路徑，repo 會建在啟動行程的當前目錄下
    /// —— 位置由「誰啟動它」決定。這比正斜線那個陷阱更難察覺。
    #[test]
    fn local_backend_rejects_a_relative_repo_path() {
        let text = r#"
name = "usb"
sources = ['D:\']
backend = "local"
backup-at = "02:00"

[keep]
last = 3

[maintain-at]
day = "Sunday"
time = "04:00"
"#;
        let j = Job::parse(text).unwrap();
        let err = repository_string(&j, &template("local")).unwrap_err().to_string();
        assert!(err.contains("絕對路徑"), "{err}");
    }

    #[test]
    fn absolute_windows_paths_are_recognised_on_any_host() {
        assert!(is_absolute_windows_path(r"C:\rustic\repo"));
        assert!(is_absolute_windows_path(r"\\nas\backup\repo"));
        assert!(!is_absolute_windows_path(r"rustic\usb"));
        assert!(!is_absolute_windows_path("C:"));
        assert!(!is_absolute_windows_path(""));
    }

    /// opendal 後端沒有這一段就沒有任何服務參數可用（DESIGN.md §3.5）。
    #[test]
    fn repo_options_land_in_the_repository_options_table() {
        let j = job("[repo-options]\nbucket = \"backups\"\nendpoint = \"https://s3.example\"");
        let out = render_rustic_toml(&j, &template("gdrive-media"), &layout(), true).unwrap();
        let parsed: toml::Value = toml::from_str(&out).unwrap();
        let opts = parsed
            .get("repository")
            .unwrap()
            .get("options")
            .expect("缺少 [repository.options]");
        assert_eq!(opts.get("bucket").unwrap().as_str(), Some("backups"));
    }

    #[test]
    fn rclone_backend_requires_a_remote() {
        let text = r#"
name = "x"
sources = ['D:\']
backend = "gdrive-media"
backup-at = "02:00"

[keep]
last = 3

[maintain-at]
day = "Sunday"
time = "04:00"
"#;
        let j = Job::parse(text).unwrap();
        let err = repository_string(&j, &template("gdrive-media"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("remote"), "{err}");
    }

    /// [extra-env] 是逃生口，它必須贏過模板。
    #[test]
    fn extra_env_overrides_the_template() {
        let j = job("[extra-env]\nRCLONE_TRANSFERS = \"1\"");
        let out = render_rustic_toml(&j, &template("gdrive-media"), &layout(), true).unwrap();
        let parsed: toml::Value = toml::from_str(&out).unwrap();
        let env = parsed
            .get("global")
            .unwrap()
            .get("env")
            .unwrap()
            .as_table()
            .unwrap();
        assert_eq!(env.get("RCLONE_TRANSFERS").unwrap().as_str(), Some("1"));
    }

    #[test]
    fn bw_limit_becomes_an_rclone_env_var() {
        let out = render_rustic_toml(&job(""), &template("gdrive-media"), &layout(), true).unwrap();
        let parsed: toml::Value = toml::from_str(&out).unwrap();
        let env = parsed.get("global").unwrap().get("env").unwrap();
        assert_eq!(env.get("RCLONE_BWLIMIT").unwrap().as_str(), Some("8M"));
    }

    /// 一行不帶 '!' 就會讓整份清單翻轉成白名單。
    #[test]
    fn iglobs_validation_rejects_a_line_without_bang() {
        let err = validate_iglobs("!**/node_modules\n**/target\n", "測試").unwrap_err();
        assert!(err.to_string().contains("第 2 行"), "{err}");
    }

    #[test]
    fn iglobs_validation_accepts_comments_and_blank_lines() {
        validate_iglobs("# 註解\n\n!**/node_modules\n", "測試").unwrap();
    }

    /// 縮排的 '#' 不會被 ignore crate 當成註解，會變成一個 pattern。
    #[test]
    fn iglobs_validation_rejects_indented_comments() {
        assert!(validate_iglobs("  # 縮排註解\n!**/x\n", "測試").is_err());
    }

    /// `\!` 會被解成字面的 '!' 開頭，且不是 whitelist —— 一樣會翻轉整份清單。
    #[test]
    fn iglobs_validation_rejects_escaped_bang() {
        assert!(validate_iglobs(r"\!literal-bang", "測試").is_err());
    }

    /// 所有內建清單都得通過自己的規則，否則出貨的 exe 一用就爆。
    #[test]
    fn all_builtin_exclude_lists_are_valid() {
        let layout = layout();
        for name in crate::template::builtin_exclude_names() {
            let text = exclude_list(name, &layout).unwrap();
            validate_iglobs(&text, name)
                .unwrap_or_else(|e| panic!("內建清單 {name} 不合法：{e:#}"));
        }
    }

    /// wizard 寫出來的檔案自己讀不回來，是最難發現也最難堪的 bug。
    #[test]
    fn generated_job_toml_round_trips() {
        let original = job("custom-iglobs = 'custom.iglobs'\nchunk-size = \"2MiB\"\ncompression = 1\nestimated-size = \"10TB\"\nexcludes = [\"common\", \"dev-artifacts\"]\n\n[extra-env]\nRCLONE_TPSLIMIT = \"10\"");
        let text = render_job_toml(&original, &template("gdrive-media"));
        let parsed = Job::parse(&text)
            .unwrap_or_else(|e| panic!("產生的 job.toml 自己讀不回來：{e:#}\n---\n{text}"));
        assert_eq!(parsed, original);
    }

    /// 省略 excludes 與明確寫成空陣列的意思不同，round-trip 不可以把前者變成後者。
    #[test]
    fn generated_job_toml_keeps_explicit_empty_excludes() {
        let j = job("excludes = []");
        let parsed = Job::parse(&render_job_toml(&j, &template("gdrive-media"))).unwrap();
        assert_eq!(parsed.excludes, Some(Vec::new()));
    }

    #[test]
    fn diff_is_none_when_nothing_changed() {
        assert!(unified_diff("a\n", "a\n", "x").is_none());
        assert!(unified_diff("a\n", "b\n", "x").is_some());
    }

    #[test]
    fn tidy_collapses_blank_lines() {
        assert_eq!(tidy("\n\na\n\n\n\nb  \n\n"), "a\n\nb\n");
    }
}
