//! `agent-run-tracker` (`art`) 核心库：供 CLI 与集成测试共用。

pub mod adapters;
pub mod baseline;
mod cache_file;
mod cache_layouts;
mod catalog;
pub mod config;
pub mod copilot;
pub mod counter;
mod coverage;
pub mod dedup;
pub mod fs_atomic;
pub mod git_dir;
pub mod git_sync;
pub mod identity;
pub mod layout;
pub mod model;
pub mod pricing;
pub mod publish;
pub mod redaction;
pub mod rules;
pub mod run_id;
pub mod schema;
pub mod store;
pub mod usage;
pub mod validate;
pub mod work_item;
pub mod write;
