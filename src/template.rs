//! 模板：後端專屬環境變數、init 參數、預設繼承的排除清單（DESIGN.md §7）。
//!
//! 模板是資料檔而非程式裡的 `match`，新增一份模板不必動產生器。內建模板以
//! `include_str!` 編進 exe；`<root>\templates\<name>.toml` 存在時優先採用該檔。

use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;

use crate::paths::Layout;

/// 後端種類決定 repository 字串怎麼組（DESIGN.md §3.5）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BackendKind {
    /// `rclone:<remote>:<path>`
    Rclone,
    /// 本機路徑，**不可用正斜線**。
    Local,
    /// `rest:<url>`
    Rest,
    /// `opendal:<service>`
    Opendal,
}

/// 一個值，以及它為什麼是這個值。
///
/// `why` 會出現在產生物的註解裡 —— 那是這個工具一半的價值（DESIGN.md 決策 9）。
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Documented<T> {
    pub value: T,
    #[serde(default)]
    pub why: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnvVar {
    pub name: String,
    pub value: String,
    #[serde(default)]
    pub why: Option<String>,
}

/// init 時才能決定、之後不可改的參數（DESIGN.md §8）。
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct InitParams {
    #[serde(default)]
    pub chunk_size: Option<Documented<String>>,
    #[serde(default)]
    pub pack_size: Option<Documented<String>>,
    #[serde(default)]
    pub pack_growfactor: Option<Documented<u32>>,
    #[serde(default)]
    pub compression: Option<Documented<i32>>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
struct TemplateFile {
    description: String,
    kind: BackendKind,
    /// 這份模板的欄位在哪個 rustic 版本上驗證過（DESIGN.md §13 防護 3）。
    min_rustic_version: String,
    #[serde(default)]
    default_excludes: Vec<String>,
    #[serde(default)]
    init: InitParams,
    #[serde(default)]
    env: Vec<EnvVar>,
    /// 寫進產生物標頭的說明段落，每個元素一行。
    #[serde(default)]
    doc: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Template {
    pub name: String,
    pub description: String,
    pub kind: BackendKind,
    pub min_rustic_version: String,
    pub default_excludes: Vec<String>,
    pub init: InitParams,
    pub env: Vec<EnvVar>,
    pub doc: Vec<String>,
    /// 這份模板是從外部檔案讀來的嗎？`doctor` 會報告。
    pub external: bool,
}

const BUILTIN_TEMPLATES: &[(&str, &str)] = &[
    (
        "gdrive-media",
        include_str!("../templates/gdrive-media.toml"),
    ),
    (
        "gdrive-general",
        include_str!("../templates/gdrive-general.toml"),
    ),
    ("local", include_str!("../templates/local.toml")),
    ("default", include_str!("../templates/default.toml")),
];

const BUILTIN_EXCLUDES: &[(&str, &str)] = &[
    ("common", include_str!("../templates/excludes/common.iglobs")),
    (
        "dev-artifacts",
        include_str!("../templates/excludes/dev-artifacts.iglobs"),
    ),
    ("games", include_str!("../templates/excludes/games.iglobs")),
    (
        "vm-images",
        include_str!("../templates/excludes/vm-images.iglobs"),
    ),
];

/// 產生 rustic 設定檔的文字模板。
pub const RUSTIC_TOML_TEMPLATE: &str = include_str!("../templates/rustic.toml.tmpl");

impl Template {
    /// 讀取模板：外部檔案優先，其次內建。
    pub fn load(name: &str, layout: &Layout) -> Result<Self> {
        let external = layout.templates_dir().join(format!("{name}.toml"));
        if external.is_file() {
            let text = std::fs::read_to_string(&external)
                .with_context(|| format!("讀取模板 {} 失敗", external.display()))?;
            return Self::from_str(name, &text, true)
                .with_context(|| format!("模板 {} 有問題", external.display()));
        }
        let text = builtin_template(name).ok_or_else(|| {
            anyhow!(
                "找不到模板 {name:?}。內建模板：{}；也可放一份 {} 覆寫。",
                builtin_template_names().join("、"),
                external.display()
            )
        })?;
        Self::from_str(name, text, false)
            .with_context(|| format!("內建模板 {name} 有問題（這是 bug）"))
    }

    pub fn from_str(name: &str, text: &str, external: bool) -> Result<Self> {
        let f: TemplateFile = toml::from_str(text)?;
        Ok(Self {
            name: name.to_string(),
            description: f.description,
            kind: f.kind,
            min_rustic_version: f.min_rustic_version,
            default_excludes: f.default_excludes,
            init: f.init,
            env: f.env,
            doc: f.doc,
            external,
        })
    }
}

pub fn builtin_template(name: &str) -> Option<&'static str> {
    BUILTIN_TEMPLATES
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, t)| *t)
}

pub fn builtin_template_names() -> Vec<&'static str> {
    BUILTIN_TEMPLATES.iter().map(|(n, _)| *n).collect()
}

pub fn builtin_exclude_names() -> Vec<&'static str> {
    BUILTIN_EXCLUDES.iter().map(|(n, _)| *n).collect()
}

/// 讀取一份排除清單：外部檔案優先，其次內建。
pub fn exclude_list(name: &str, layout: &Layout) -> Result<String> {
    let external = layout.external_excludes_dir().join(format!("{name}.iglobs"));
    if external.is_file() {
        return std::fs::read_to_string(&external)
            .with_context(|| format!("讀取排除清單 {} 失敗", external.display()));
    }
    BUILTIN_EXCLUDES
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, t)| (*t).to_string())
        .ok_or_else(|| {
            anyhow!(
                "找不到排除清單 {name:?}。內建清單：{}；也可放一份 {} 覆寫。",
                builtin_exclude_names().join("、"),
                external.display()
            )
        })
}

/// 內建與外部目錄裡所有可用的模板名稱。
pub fn available_template_names(layout: &Layout) -> Vec<String> {
    let mut names: Vec<String> = builtin_template_names()
        .into_iter()
        .map(str::to_string)
        .collect();
    names.extend(scan_dir(&layout.templates_dir(), "toml"));
    names.sort();
    names.dedup();
    names
}

/// 內建與外部目錄裡所有可用的排除清單名稱。
pub fn available_exclude_names(layout: &Layout) -> Vec<String> {
    let mut names: Vec<String> = builtin_exclude_names()
        .into_iter()
        .map(str::to_string)
        .collect();
    names.extend(scan_dir(&layout.external_excludes_dir(), "iglobs"));
    names.sort();
    names.dedup();
    names
}

fn scan_dir(dir: &Path, ext: &str) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            (path.extension()?.to_str()? == ext)
                .then(|| path.file_stem()?.to_str().map(str::to_string))?
        })
        .collect()
}

/// 把內建模板寫出來當自訂模板的起點。
pub fn export_builtin(name: &str, dest: &Path) -> Result<()> {
    let text = builtin_template(name)
        .or_else(|| {
            BUILTIN_EXCLUDES
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, t)| *t)
        })
        .ok_or_else(|| anyhow!("{name:?} 不是內建模板或排除清單"))?;
    if dest.exists() {
        bail!("{} 已存在，不覆寫", dest.display());
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    crate::generate::write_text(dest, text)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 內建模板編進 exe 之後就沒有第二次檢查的機會了。
    #[test]
    fn all_builtin_templates_parse() {
        for name in builtin_template_names() {
            let text = builtin_template(name).unwrap();
            let t = Template::from_str(name, text, false)
                .unwrap_or_else(|e| panic!("模板 {name} 解析失敗：{e:#}"));
            assert!(!t.description.is_empty(), "模板 {name} 沒有 description");
        }
    }

    /// 模板預設繼承的清單若打錯字，要到使用者建 job 時才會發現。
    #[test]
    fn builtin_templates_only_reference_builtin_exclude_lists() {
        let known = builtin_exclude_names();
        for name in builtin_template_names() {
            let t = Template::from_str(name, builtin_template(name).unwrap(), false).unwrap();
            for ex in &t.default_excludes {
                assert!(
                    known.contains(&ex.as_str()),
                    "模板 {name} 引用了不存在的排除清單 {ex:?}"
                );
            }
        }
    }

    #[test]
    fn rejects_unknown_field_in_template() {
        let text = r#"
description = "x"
kind = "local"
min-rustic-version = "0.11.4"
typo-here = 1
"#;
        assert!(Template::from_str("x", text, false).is_err());
    }
}
