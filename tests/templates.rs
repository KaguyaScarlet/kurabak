//! 每份模板 × 每個後端 → 餵給 rustic 自己的 `RusticConfig` 反序列化（DESIGN.md §14）。
//!
//! 這是選擇 Rust 的主要理由：欄位名打錯、巢狀層級放錯、型別不符，全部在這裡爆掉，
//! 而不是在半夜的排程裡爆。`rustic-rs` 只是 dev-dependency，它不是公開 API，
//! 跨版本壞掉是 CI 紅燈而不是使用者的事。

use rustic_helper::generate::render_rustic_toml;
use rustic_helper::job::Job;
use rustic_helper::paths::Layout;
use rustic_helper::template::{Template, builtin_template, builtin_template_names};
use rustic_rs::RusticConfig;

fn layout() -> Layout {
    Layout::new(r"C:\rustic", r"C:\Users\u\AppData\Roaming\rustic\config")
}

/// 一份用得上所有欄位的描述檔。`remote` 只有 rclone 後端要。
fn job_for(backend: &str, with_remote: bool) -> Job {
    let remote = if with_remote {
        "remote = \"gdrive\""
    } else {
        ""
    };
    let repo_path = if with_remote {
        "rustic/d-drive"
    } else {
        r"E:\backups\d-drive"
    };
    let text = format!(
        r#"
name = "d-drive"
description = "D 碟全碟備份"
sources = ['D:\', 'E:\shared']
backend = "{backend}"
{remote}
repo-path = '{repo_path}'
backup-at = "02:00"
bw-limit = "8M"
keep-tags = ["keep", "archive"]

[keep]
last = 3
daily = 14
weekly = 8
monthly = 12
yearly = 5

[maintain-at]
day = "Sunday"
time = "04:00"

[extra-env]
RCLONE_TPSLIMIT = "10"
"#
    );
    Job::parse(&text).unwrap_or_else(|e| panic!("測試用的描述檔本身有問題：{e:#}"))
}

fn template(name: &str) -> Template {
    Template::from_str(name, builtin_template(name).unwrap(), false).unwrap()
}

/// 產生物有任何一個欄位名或巢狀層級寫錯，rustic 啟動時就會直接報錯
/// —— `RusticConfig` 及其所有子結構都標了 `deny_unknown_fields`。
#[test]
fn every_builtin_template_produces_a_config_rustic_accepts() {
    for name in builtin_template_names() {
        let t = template(name);
        let with_remote = matches!(t.kind, rustic_helper::template::BackendKind::Rclone);
        let job = job_for(name, with_remote);
        let rendered = render_rustic_toml(&job, &t, &layout(), true)
            .unwrap_or_else(|e| panic!("模板 {name} 產生失敗：{e:#}"));

        let _: RusticConfig = toml::from_str(&rendered)
            .unwrap_or_else(|e| panic!("模板 {name} 的產生物 rustic 不接受：{e}\n---\n{rendered}"));
    }
}

/// 上面那個測試要有鑑別力，前提是 `RusticConfig` 真的會拒絕未知欄位。
/// 如果哪天 rustic 拿掉 `deny_unknown_fields`，這個測試會失敗，提醒我們
/// §14 的整套驗證策略已經失效。
#[test]
fn rustic_config_really_rejects_unknown_fields() {
    let bad = "[backup]\nlabell = \"typo\"\n";
    assert!(
        toml::from_str::<RusticConfig>(bad).is_err(),
        "RusticConfig 不再拒絕未知欄位，tests/templates.rs 的驗證已經沒有意義了"
    );
}

/// rest 與 opendal 後端沒有內建模板，但產生器支援，所以一樣要驗。
#[test]
fn rest_and_opendal_templates_also_produce_valid_configs() {
    let cases = [
        (
            "rest",
            r#"
description = "REST server"
kind = "rest"
min-rustic-version = "0.11.4"
"#,
            "http://backup.local:8000/",
        ),
        (
            "opendal",
            r#"
description = "OpenDAL"
kind = "opendal"
min-rustic-version = "0.11.4"
"#,
            "s3",
        ),
    ];

    for (name, template_text, repo_path) in cases {
        let t = Template::from_str(name, template_text, false).unwrap();
        let text = format!(
            r#"
name = "d-drive"
sources = ['D:\']
backend = "{name}"
repo-path = "{repo_path}"
backup-at = "02:00"

[keep]
last = 3

[maintain-at]
day = "Sunday"
time = "04:00"

# opendal 的服務參數只能走這裡（DESIGN.md §3.5），沒有它 opendal 後端等於不能用。
[repo-options]
bucket = "backups"
region = "eu-central-1"
"#
        );
        let job = Job::parse(&text).unwrap();
        let rendered = render_rustic_toml(&job, &t, &layout(), false)
            .unwrap_or_else(|e| panic!("{name} 產生失敗：{e:#}"));
        let _: RusticConfig = toml::from_str(&rendered)
            .unwrap_or_else(|e| panic!("{name} 的產生物 rustic 不接受：{e}\n---\n{rendered}"));
        assert!(
            rendered.contains(repo_path),
            "{name} 的產生物沒有帶上 repo 位置：\n{rendered}"
        );
        assert!(
            rendered.contains("[repository.options]"),
            "{name} 的產生物少了 [repository.options]，後端拿不到服務參數：\n{rendered}"
        );
    }
}

/// `sources` 放在 `[backup]` 頂層時 serde 會照收，rustic 要到
/// `BackupCmd::validate()` 才報 "key \"sources\" is not valid in the [backup] section!"。
/// 型別驗證抓不到這個，所以單獨檢查。
#[test]
fn sources_are_not_placed_in_the_backup_section() {
    for name in builtin_template_names() {
        let t = template(name);
        let with_remote = matches!(t.kind, rustic_helper::template::BackendKind::Rclone);
        let rendered = render_rustic_toml(&job_for(name, with_remote), &t, &layout(), true).unwrap();
        let value: toml::Value = toml::from_str(&rendered).unwrap();
        let backup = value.get("backup").expect("產生物沒有 [backup]");
        assert!(
            backup.get("sources").is_none(),
            "模板 {name}：sources 落在 [backup] 頂層，rustic 會拒絕"
        );
        assert!(
            backup.get("snapshots").is_some(),
            "模板 {name}：缺少 [[backup.snapshots]]，rustic 會沒有備份來源"
        );
    }
}

/// 產生物不可含 BOM，行尾一律 `\n`（DESIGN.md §13 防護 6）。
#[test]
fn generated_text_has_no_bom_and_no_crlf() {
    for name in builtin_template_names() {
        let t = template(name);
        let with_remote = matches!(t.kind, rustic_helper::template::BackendKind::Rclone);
        let rendered = render_rustic_toml(&job_for(name, with_remote), &t, &layout(), true).unwrap();
        assert!(!rendered.starts_with('\u{feff}'), "模板 {name} 產生了 BOM");
        assert!(!rendered.contains('\r'), "模板 {name} 產生了 CR");
    }
}
