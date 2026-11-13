//! 備份包密碼的檢查。

/// 兩次輸入的備份包密碼。空白（trim 後為空）→ Err("密碼不可為空")；不一致 → Err("兩次輸入不一致")；
/// 通過時回傳原字串（不 trim）。
pub fn new_passphrase(a: &str, b: &str) -> Result<String, &'static str> {
    if a.trim().is_empty() {
        return Err("密碼不可為空");
    }
    if a != b {
        return Err("兩次輸入不一致");
    }
    Ok(a.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 失敗代表密碼被 trim（解包時會對不上）或空白密碼被接受。
    #[test]
    fn passphrase_rules() {
        assert_eq!(new_passphrase(" a b ", " a b "), Ok(" a b ".to_string()));
        assert_eq!(new_passphrase("   ", "   "), Err("密碼不可為空"));
        assert_eq!(new_passphrase("a", "b"), Err("兩次輸入不一致"));
    }
}
