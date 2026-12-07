//! `agent-run-tracker` (`art`) 核心库：供 CLI 与集成测试共用。

pub mod adapters;
pub mod config;
pub mod dedup;
pub mod fs_atomic;
pub mod git_dir;
pub mod git_sync;
pub mod layout;
pub mod redaction;
pub mod run_id;
pub mod schema;
pub mod store;
pub mod validate;
