//! `rustic-helper`：由單一 `job.toml` 描述檔驅動的 rustic 備份工作管理工具。
//!
//! 每個決策的完整理由記在 `DESIGN.md`，程式碼註解會指出對應的章節編號。

pub mod acl;
pub mod generate;
pub mod job;
pub mod paths;
pub mod rustic;
pub mod schedule;
pub mod template;
pub mod verbs;
