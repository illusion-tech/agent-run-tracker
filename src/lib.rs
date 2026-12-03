//! `agent-run-tracker` 核心库：供 CLI 与集成测试共用。

pub mod adapters;
pub mod dedup;
pub mod git_sync;
pub mod redaction;
pub mod run_id;
pub mod schema;
pub mod store;
pub mod validate;
