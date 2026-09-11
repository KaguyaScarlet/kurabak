//! `C:\rustic\jobs` 的 ACL（DESIGN.md §10）。
//!
//! jobs 目錄裡有 repo 密碼，不該讓機器上的其他使用者讀到。鎖在 `jobs` 這一層並靠
//! `(OI)(CI)` 繼承到每個 job 的 `secrets\`，不必逐個 job 鎖。

use std::path::Path;

use anyhow::Result;

/// Administrators。用 well-known SID 指定，非英文版 Windows 也適用。
pub const SID_ADMINISTRATORS: &str = "*S-1-5-32-544";
/// Users。這個群組要被排除在 jobs 目錄之外。
pub const SID_USERS: &str = "*S-1-5-32-545";
/// SYSTEM。保留，否則系統層級的服務動不了這個目錄。
pub const SID_SYSTEM: &str = "*S-1-5-18";

/// 鎖定所需的 icacls 呼叫，依序執行。
///
/// 分成兩次呼叫而不是一行搞定：先給足明確權限，再移除繼承。順序反過來的話，
/// 中途失敗會留下一個沒有任何 ACE 的目錄 —— 連自己都打不開。
pub fn lock_commands(jobs_dir: &Path, user: &str) -> Vec<Vec<String>> {
    let dir = jobs_dir.display().to_string();
    let mut grant = vec![
        "icacls".to_string(),
        dir.clone(),
        "/grant:r".to_string(),
        format!("{SID_ADMINISTRATORS}:(OI)(CI)F"),
        format!("{SID_SYSTEM}:(OI)(CI)F"),
    ];
    if !user.is_empty() {
        grant.push(format!("{user}:(OI)(CI)F"));
    }
    vec![
        grant,
        vec![
            "icacls".to_string(),
            dir,
            "/inheritance:r".to_string(),
        ],
    ]
}

#[cfg(windows)]
pub fn lock(jobs_dir: &Path, user: &str) -> Result<()> {
    use anyhow::{Context, bail};

    for argv in lock_commands(jobs_dir, user) {
        let (exe, args) = argv.split_first().expect("lock_commands 不會產生空指令");
        let out = std::process::Command::new(exe)
            .args(args)
            .output()
            .with_context(|| format!("執行 {exe} 失敗"))?;
        if !out.status.success() {
            bail!(
                "{} {} 失敗：{}",
                exe,
                args.join(" "),
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn lock(_jobs_dir: &Path, _user: &str) -> Result<()> {
    anyhow::bail!("ACL 鎖定只在 Windows 上可用")
}

/// 目前的 ACL，供 `doctor` 顯示。
#[cfg(windows)]
pub fn describe(jobs_dir: &Path) -> Result<String> {
    let out = std::process::Command::new("icacls")
        .arg(jobs_dir)
        .output()?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

#[cfg(not(windows))]
pub fn describe(_jobs_dir: &Path) -> Result<String> {
    anyhow::bail!("ACL 檢視只在 Windows 上可用")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// 權限給完之前就砍掉繼承，會留下一個誰都打不開的目錄。
    #[test]
    fn grants_permissions_before_removing_inheritance() {
        let cmds = lock_commands(&PathBuf::from(r"C:\rustic\jobs"), r"HOST\frank");
        assert_eq!(cmds.len(), 2);
        assert!(cmds[0].contains(&"/grant:r".to_string()));
        assert!(cmds[1].contains(&"/inheritance:r".to_string()));
    }

    /// 用中文或其他語系的群組名稱會在非英文版 Windows 上找不到帳戶。
    #[test]
    fn uses_well_known_sids_not_group_names() {
        let cmds = lock_commands(&PathBuf::from(r"C:\rustic\jobs"), "");
        let joined = cmds.concat().join(" ");
        assert!(joined.contains("*S-1-5-32-544"));
        assert!(joined.contains("*S-1-5-18"));
        assert!(!joined.to_lowercase().contains("administrators"));
    }

    /// Users 群組不該出現在授權清單裡 —— 這個目錄裝的是 repo 密碼。
    #[test]
    fn never_grants_the_users_group() {
        let cmds = lock_commands(&PathBuf::from(r"C:\rustic\jobs"), r"HOST\frank");
        let joined = cmds.concat().join(" ");
        assert!(!joined.contains(SID_USERS));
    }
}
