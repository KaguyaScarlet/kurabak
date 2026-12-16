//! Kurabak：圍繞 rustic 自己的 profile 運作的備份工作管理工具。
//!
//! 每個決策的完整理由記在 `DESIGN.md`，程式碼註解會指出對應的章節編號。

pub mod history;
pub mod job;
pub mod os;
pub mod paths;
pub mod process;
pub mod profile;
pub mod report;
pub mod rustic;
pub mod task;
pub mod template;
#[cfg(test)]
pub(crate) mod test_support;
pub mod tools;
pub mod verbs;
