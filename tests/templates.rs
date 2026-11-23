//! 每份內建模板代換後 → 餵給 rustic 自己的 `RusticConfig` 反序列化（DESIGN.md §14）。
//!
//! 欄位名打錯、巢狀層級放錯、型別不符，全部在這裡爆掉，而不是在使用者 `new` 完
//! 第一次備份時才爆。`rustic-rs` 只是 dev-dependency，它不是公開 API，跨版本壞掉
//! 是 CI 紅燈而不是使用者的事。

use rustic_helper::paths::Layout;
use rustic_helper::template::{Template, Vars, TEMPLATES};
use rustic_rs::RusticConfig;

fn render(t: &Template) -> String {
    let vars = Vars {
        name: "d-drive".to_string(),
        sources: vec![r"D:\".to_string(), r"E:\shared".to_string()],
        remote: "gdrive".to_string(),
        repo_path: if t.needs_remote() {
            "rustic/d-drive"
        } else {
            r"E:\rustic\d-drive"
        }
        .to_string(),
        backup: "daily 02:00".to_string(),
        maintain: "weekly sun 04:00".to_string(),
        layout: Layout::new(r"C:\rustic", r"C:\Users\u\AppData\Roaming\rustic\config"),
    };
    vars.render(t.rustic)
        .unwrap_or_else(|e| panic!("模板 {} 代換失敗：{e:#}", t.name))
}

/// 模板有任何一個欄位名或巢狀層級寫錯，rustic 啟動時就會直接報錯
/// —— `RusticConfig` 及其所有子結構都標了 `deny_unknown_fields`。
#[test]
fn every_builtin_template_is_a_profile_rustic_accepts() {
    for t in TEMPLATES {
        let rendered = render(t);
        let _: RusticConfig = toml::from_str(&rendered)
            .unwrap_or_else(|e| panic!("模板 {} rustic 不接受：{e}\n---\n{rendered}", t.name));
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

/// `sources` 放在 `[backup]` 頂層時 serde 會照收，rustic 要到
/// `BackupCmd::validate()` 才報 "key \"sources\" is not valid in the [backup] section!"。
/// 型別驗證抓不到這個，所以單獨檢查。
#[test]
fn sources_are_not_placed_in_the_backup_section() {
    for t in TEMPLATES {
        let value: toml::Value = toml::from_str(&render(t)).unwrap();
        let backup = value.get("backup").expect("沒有 [backup]");
        assert!(
            backup.get("sources").is_none(),
            "模板 {}：sources 落在 [backup] 頂層，rustic 會拒絕",
            t.name
        );
        assert!(
            backup.get("snapshots").is_some(),
            "模板 {}：缺少 [[backup.snapshots]]，rustic 會沒有備份來源",
            t.name
        );
    }
}

/// 寫出的檔案不可含 BOM（DESIGN.md §13 防護 6）。CR 由 `write_text` 統一去掉。
#[test]
fn templates_have_no_bom() {
    for t in TEMPLATES {
        assert!(!t.rustic.starts_with('\u{feff}'), "模板 {} 有 BOM", t.name);
        assert!(
            !t.helper.starts_with('\u{feff}'),
            "模板 {} 的 helper 有 BOM",
            t.name
        );
    }
}
