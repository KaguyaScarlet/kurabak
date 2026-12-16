//! 內建模板與排除清單庫（DESIGN.md §7）。
//!
//! 每份模板是兩個文字檔：帶註解的 rustic profile 與 `kurabak.toml`。`new` 把
//! `{{…}}` 佔位符換成這個 job 的值後原樣寫出，之後由使用者直接編輯。

use std::path::Path;

use anyhow::{anyhow, bail, Result};

use crate::job::{InitParams, Job};
use crate::paths::{toml_path, write_text, Layout};

pub struct Template {
    pub name: &'static str,
    pub rustic: &'static str,
    pub helper: &'static str,
}

macro_rules! builtin {
    ($name:literal) => {
        Template {
            name: $name,
            rustic: include_str!(concat!("../templates/", $name, "/rustic.toml")),
            helper: include_str!(concat!("../templates/", $name, "/kurabak.toml")),
        }
    };
}

pub const TEMPLATES: &[Template] = &[
    builtin!("gdrive-media"),
    builtin!("gdrive-general"),
    builtin!("local"),
    builtin!("default"),
];

pub const EXCLUDES: &[(&str, &str)] = &[
    (
        "common",
        include_str!("../templates/excludes/common.iglobs"),
    ),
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

impl Template {
    pub fn find(name: &str) -> Result<&'static Template> {
        TEMPLATES.iter().find(|t| t.name == name).ok_or_else(|| {
            anyhow!(
                "找不到模板 {name:?}。可用：{}",
                TEMPLATES
                    .iter()
                    .map(|t| t.name)
                    .collect::<Vec<_>>()
                    .join("、")
            )
        })
    }

    /// profile 第一行 `# 模板 <name>：<說明>` 的說明部分。
    pub fn description(&self) -> &'static str {
        let first = self.rustic.lines().next().unwrap_or_default();
        first.split_once('：').map(|(_, d)| d).unwrap_or(first)
    }

    /// rclone 後端的模板要問 remote。
    pub fn needs_remote(&self) -> bool {
        self.rustic.contains("{{remote}}")
    }

    /// 模板 kurabak.toml 的 `[init]` 與 `[prune].max-unused`（排程佔位符以固定值代入後解析）。
    pub fn helper_defaults(&self) -> (InitParams, String) {
        let text = self
            .helper
            .replace("{{profile}}", "x.toml")
            .replace("{{backup}}", "daily 02:00")
            .replace("{{maintain}}", "weekly sun 04:00");
        let job = Job::parse(&text, "x").expect("內建模板的 kurabak.toml 必須能解析");
        (job.init, job.prune.max_unused)
    }
}

/// 一個 job 要填進模板的值。
pub struct Vars {
    pub name: String,
    pub sources: Vec<String>,
    pub remote: String,
    pub repo_path: String,
    pub backup: String,
    pub maintain: String,
    pub layout: Layout,
}

impl Vars {
    /// 代換所有佔位符。路徑寫成正斜線，因為模板把它們放在 TOML 字串裡
    /// （`repository` 例外，見 [`crate::profile::check_repository`]）。
    pub fn render(&self, text: &str) -> Result<String> {
        let paths = self.layout.job(&self.name);
        let rclone_config = crate::paths::rclone_config_path()
            .map(|p| toml_path(&p))
            .unwrap_or_default();
        let sources = self
            .sources
            .iter()
            .map(|s| toml_literal(s))
            .collect::<Vec<_>>()
            .join(", ");
        let pairs = [
            ("{{name}}", self.name.clone()),
            ("{{job_dir}}", toml_path(paths.dir())),
            ("{{excludes_dir}}", toml_path(&self.layout.excludes_dir())),
            (
                "{{profile}}",
                self.layout.rustic_profile(&self.name).display().to_string(),
            ),
            ("{{rclone_config}}", rclone_config),
            ("{{remote}}", self.remote.clone()),
            ("{{repo_path}}", self.repo_path.clone()),
            ("{{backup}}", self.backup.clone()),
            ("{{maintain}}", self.maintain.clone()),
            ("{{sources}}", sources),
        ];
        let mut out = text.to_string();
        for (k, v) in pairs {
            out = out.replace(k, &v);
        }
        if let Some(i) = out.find("{{") {
            let rest = &out[i..];
            bail!(
                "模板裡有不認得的佔位符 {}（這是 bug）",
                rest.split("}}").next().unwrap_or(rest)
            );
        }
        Ok(out)
    }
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

/// 把內建排除清單寫進清單庫目錄。已存在的一律不動 —— 那可能是使用者改過的版本。
pub fn install_excludes(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    for (name, text) in EXCLUDES {
        let path = dir.join(format!("{name}.iglobs"));
        if !path.exists() {
            write_text(&path, text)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::os::Os;
    use crate::profile::{check_repository_for, validate_iglobs, Profile};

    fn vars(t: &Template) -> Vars {
        let local = !t.needs_remote();
        Vars {
            name: "d-drive".to_string(),
            sources: vec![r"D:\".to_string(), r"E:\it's".to_string()],
            remote: "gdrive".to_string(),
            repo_path: if local {
                r"E:\rustic\d-drive"
            } else {
                "rustic/d-drive"
            }
            .to_string(),
            backup: "daily 02:00".to_string(),
            maintain: "weekly sun 04:00".to_string(),
            layout: Layout::new(r"C:\rustic", r"C:\Users\u\AppData\Roaming\rustic\config"),
        }
    }

    /// 模板編進 exe 之後就沒有第二次檢查的機會了：代換後的兩個檔都必須讀得回來，
    /// 且通過 doctor 會做的檢查。
    #[test]
    fn every_template_renders_into_files_the_tool_accepts() {
        for t in TEMPLATES {
            let v = vars(t);
            let profile = v.render(t.rustic).unwrap();
            let p = Profile::parse(Path::new("x.toml"), &profile)
                .unwrap_or_else(|e| panic!("模板 {}：{e:#}\n---\n{profile}", t.name));
            p.check_labels("d-drive").unwrap();
            p.check_password_file(&v.layout.job("d-drive").password_file())
                .unwrap();
            check_repository_for(p.repository().unwrap(), Os::Windows).unwrap();
            assert_eq!(p.sources(), v.sources, "模板 {}", t.name);

            let helper = v.render(t.helper).unwrap();
            Job::parse(&helper, "d-drive").unwrap_or_else(|e| {
                panic!("模板 {} 的 kurabak.toml：{e:#}\n---\n{helper}", t.name)
            });
        }
    }

    #[test]
    fn every_template_has_a_description() {
        for t in TEMPLATES {
            assert_ne!(
                t.description(),
                t.rustic.lines().next().unwrap(),
                "模板 {}",
                t.name
            );
        }
    }

    #[test]
    fn unknown_placeholder_is_an_error() {
        let v = vars(&TEMPLATES[0]);
        assert!(v.render("x = '{{typo}}'").is_err());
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

    /// 所有內建清單都得通過自己的規則，否則出貨的 exe 一用就爆。
    #[test]
    fn all_builtin_exclude_lists_are_valid() {
        for (name, text) in EXCLUDES {
            validate_iglobs(text, name).unwrap_or_else(|e| panic!("內建清單 {name} 不合法：{e:#}"));
        }
    }

    /// 模板引用的清單若打錯字，要到使用者第一次備份才會發現。
    #[test]
    fn templates_only_reference_builtin_exclude_lists() {
        for t in TEMPLATES {
            for line in t.rustic.lines().filter(|l| l.contains("{{excludes_dir}}/")) {
                let file = line.split("{{excludes_dir}}/").nth(1).unwrap();
                let name = file.split(".iglobs").next().unwrap();
                assert!(
                    EXCLUDES.iter().any(|(n, _)| *n == name),
                    "模板 {} 引用了不存在的排除清單 {name:?}",
                    t.name
                );
            }
        }
    }

    /// 失敗代表模板改了 [init] 而精靈顯示的預設沒跟上，或某份模板的 kurabak.toml 解析不了。
    #[test]
    fn helper_defaults_match_template_files() {
        for t in TEMPLATES {
            let (_init, max_unused) = t.helper_defaults();
            assert!(!max_unused.is_empty(), "模板 {}", t.name);
        }
        let (init, _) = Template::find("local").unwrap().helper_defaults();
        assert_eq!(init.chunk_size.as_deref(), Some("1MiB"));
        assert_eq!(init.compression, Some(6));
        let (init, _) = Template::find("gdrive-media").unwrap().helper_defaults();
        assert_eq!(init.chunk_size.as_deref(), Some("2MiB"));
    }
}
