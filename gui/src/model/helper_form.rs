//! helper.toml 編輯表單與精靈「進階」欄位的模型（不依賴 GPUI）。

use rustic_helper::job::{InitParams, JobEdit, check_max_unused};

use super::wizard::ScheduleForm;

/// max-unused 欄的錯誤；None = 合法。先 trim；空白回「不可為空」。
pub fn max_unused_error(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() {
        return Some("不可為空".to_string());
    }
    check_max_unused(s).err().map(|e| e.to_string())
}

/// job 頁唯讀「init 參數」列的文字，例如 `chunk-size 2MiB、compression 6`；
/// 一項都沒寫時「全部使用 rustic 預設」。
pub fn init_summary(p: &InitParams) -> String {
    let parts: Vec<String> = [
        p.chunk_size.as_ref().map(|v| format!("chunk-size {v}")),
        p.pack_size.as_ref().map(|v| format!("pack-size {v}")),
        p.pack_growfactor.map(|v| format!("pack-growfactor {v}")),
        p.compression.map(|v| format!("compression {v}")),
    ]
    .into_iter()
    .flatten()
    .collect();
    if parts.is_empty() {
        "全部使用 rustic 預設".to_string()
    } else {
        parts.join("、")
    }
}

/// job 頁「儲存」要送出的 JobEdit；任一欄錯誤時 None（錯誤已顯示在欄旁，按鈕應停用）。
pub fn job_edit(
    backup: &ScheduleForm,
    maintain: &ScheduleForm,
    max_unused: &str,
) -> Option<JobEdit> {
    if max_unused_error(max_unused).is_some() {
        return None;
    }
    Some(JobEdit {
        backup: Some(backup.to_schedule().ok()?),
        maintain: Some(maintain.to_schedule().ok()?),
        max_unused: Some(max_unused.trim().to_string()),
        init: None,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdvField {
    ChunkSize,
    PackSize,
    PackGrowfactor,
    Compression,
    MaxUnused,
}

/// 精靈「進階」區五個欄位的文字。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdvancedForm {
    pub chunk_size: String,
    pub pack_size: String,
    pub pack_growfactor: String,
    pub compression: String,
    pub max_unused: String,
}

fn opt_text<T: ToString>(v: &Option<T>) -> String {
    v.as_ref().map(T::to_string).unwrap_or_default()
}

fn opt_str(s: &str) -> Option<String> {
    let s = s.trim();
    (!s.is_empty()).then(|| s.to_string())
}

fn opt_int<T: std::str::FromStr>(s: &str) -> Result<Option<T>, String> {
    let s = s.trim();
    if s.is_empty() {
        return Ok(None);
    }
    s.parse().map(Some).map_err(|_| "必須是整數".to_string())
}

impl AdvancedForm {
    pub fn from_defaults(init: &InitParams, max_unused: &str) -> Self {
        Self {
            chunk_size: opt_text(&init.chunk_size),
            pack_size: opt_text(&init.pack_size),
            pack_growfactor: opt_text(&init.pack_growfactor),
            compression: opt_text(&init.compression),
            max_unused: max_unused.to_string(),
        }
    }

    /// 換模板：等於舊模板值的欄位（使用者沒動過）換成新模板值，其餘保留。
    pub fn retemplate(&mut self, old: &AdvancedForm, new: &AdvancedForm) {
        fn swap(cur: &mut String, old: &str, new: &str) {
            if cur == old {
                *cur = new.to_string();
            }
        }
        swap(&mut self.chunk_size, &old.chunk_size, &new.chunk_size);
        swap(&mut self.pack_size, &old.pack_size, &new.pack_size);
        swap(
            &mut self.pack_growfactor,
            &old.pack_growfactor,
            &new.pack_growfactor,
        );
        swap(&mut self.compression, &old.compression, &new.compression);
        swap(&mut self.max_unused, &old.max_unused, &new.max_unused);
    }

    /// 每欄先 trim；空字串 = None（max-unused 除外，它不可為空）。
    /// pack-growfactor 要 u32、compression 要 i32，否則「必須是整數」。
    pub fn to_params(&self) -> Result<(InitParams, String), Vec<(AdvField, String)>> {
        let mut errs = Vec::new();
        let pack_growfactor = opt_int::<u32>(&self.pack_growfactor)
            .map_err(|e| errs.push((AdvField::PackGrowfactor, e)))
            .unwrap_or(None);
        let compression = opt_int::<i32>(&self.compression)
            .map_err(|e| errs.push((AdvField::Compression, e)))
            .unwrap_or(None);
        if let Some(e) = max_unused_error(&self.max_unused) {
            errs.push((AdvField::MaxUnused, e));
        }
        if !errs.is_empty() {
            return Err(errs);
        }
        let init = InitParams {
            chunk_size: opt_str(&self.chunk_size),
            pack_size: opt_str(&self.pack_size),
            pack_growfactor,
            compression,
        };
        Ok((init, self.max_unused.trim().to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustic_helper::job::{Job, Schedule};
    use rustic_helper::template::TEMPLATES;

    /// 失敗代表空白或錯誤的 max-unused 被當成合法，或前後空白讓合法值被擋。
    #[test]
    fn max_unused_error_trims_and_rejects() {
        assert_eq!(max_unused_error(" 20% "), None);
        assert_eq!(max_unused_error("unlimited"), None);
        assert_eq!(max_unused_error("  ").as_deref(), Some("不可為空"));
        assert!(max_unused_error("abc").is_some());
    }

    /// 失敗代表 init 摘要漏列已寫的 key、順序不對，或全空時沒顯示預設說明。
    #[test]
    fn init_summary_lists_written_keys() {
        assert_eq!(init_summary(&InitParams::default()), "全部使用 rustic 預設");
        let p = InitParams {
            chunk_size: Some("2MiB".into()),
            compression: Some(6),
            ..Default::default()
        };
        assert_eq!(init_summary(&p), "chunk-size 2MiB、compression 6");
    }

    /// 失敗代表 job 頁存檔時 max-unused 帶著空白寫進檔案。
    #[test]
    fn job_edit_trims_max_unused() {
        let f = ScheduleForm::from_schedule(&Schedule::parse("daily 02:00").unwrap());
        let e = job_edit(&f, &f, " 30% ").unwrap();
        assert_eq!(e.max_unused.as_deref(), Some("30%"));
        assert!(e.init.is_none());
        assert!(job_edit(&f, &f, "").is_none());
    }

    /// 失敗代表換模板時蓋掉使用者改過的值，或沒動過的值沒跟著換。
    #[test]
    fn retemplate_keeps_user_edits() {
        let local = AdvancedForm::from_defaults(
            &InitParams {
                chunk_size: Some("1MiB".into()),
                compression: Some(6),
                ..Default::default()
            },
            "20%",
        );
        let media = AdvancedForm::from_defaults(
            &InitParams {
                chunk_size: Some("2MiB".into()),
                ..Default::default()
            },
            "20%",
        );
        let mut f = local.clone();
        f.compression = "9".into(); // 使用者改過
        f.retemplate(&local, &media);
        assert_eq!(f.chunk_size, "2MiB"); // 沒動過 → 換
        assert_eq!(f.compression, "9"); // 改過 → 保留
    }

    /// 失敗代表空白欄位沒變成「交給 rustic 預設」，或非整數被接受。
    #[test]
    fn advanced_to_params() {
        let mut f = AdvancedForm::from_defaults(&InitParams::default(), "20%");
        f.chunk_size = " 4MiB ".into();
        let (p, m) = f.to_params().unwrap();
        assert_eq!(p.chunk_size.as_deref(), Some("4MiB"));
        assert_eq!(p.pack_size, None);
        assert_eq!(m, "20%");
        f.compression = "high".into();
        f.max_unused = "".into();
        let errs = f.to_params().unwrap_err();
        assert!(errs.iter().any(|(k, _)| *k == AdvField::Compression));
        assert!(errs.iter().any(|(k, _)| *k == AdvField::MaxUnused));
    }

    /// 失敗代表在 job 頁沒改任何值就按「儲存」，helper.toml 仍會被改寫（spec §5）。
    #[test]
    fn unchanged_form_round_trips_to_same_text() {
        let fill = |helper: &str, backup: &str, maintain: &str| {
            helper
                .replace("{{profile}}", "x.toml")
                .replace("{{backup}}", backup)
                .replace("{{maintain}}", maintain)
        };
        let mut texts: Vec<String> = TEMPLATES
            .iter()
            .map(|t| fill(t.helper, "daily 02:00", "weekly sun 04:00"))
            .collect();
        texts.push(fill(
            TEMPLATES[0].helper,
            "weekly thu,mon 03:00",
            "every 1 days 04:00",
        ));
        for text in texts {
            let job = Job::parse(&text, "x").unwrap();
            let b = ScheduleForm::from_schedule(&job.backup);
            let m = ScheduleForm::from_schedule(&job.maintain);
            let edit = job_edit(&b, &m, &job.prune.max_unused).unwrap();
            assert_eq!(Job::apply_edit(&text, "x", &edit).unwrap(), text);
        }
    }
}
