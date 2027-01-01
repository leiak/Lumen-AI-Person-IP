/// 命令层：**只做参数校验与事务编排**，不写业务规则。
///
/// **SQL 只允许出现在 `domain/<实体>.rs`**；
/// `infra/db.rs` 只留连接池与迁移，不放一行业务查询。
/// 这样切 S1–S9 时分层不会腐化：查询语句有了唯一的落点。
pub mod article;
pub mod comment;
pub mod dashboard;
pub mod feedback;
pub mod ip;
pub mod job;
pub mod material;
pub mod prompt;
pub mod publish;
pub mod rewrite;
pub mod settings;
pub mod task;
