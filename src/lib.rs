pub mod agents;
pub mod audits;
pub mod binary;
pub mod cli;
pub mod config;
pub mod crate_command;
pub mod dirs;
pub mod discovery;
pub mod help_render;
pub mod hook;
pub mod hook_schema;
pub(crate) mod installation;
pub mod output;
pub mod plugin_import;
pub mod plugins;
pub mod pm;
pub mod report;
pub(crate) mod repository;
pub mod search_command;
pub mod self_update;
pub mod state;
pub mod status_command;
pub mod subcommand_dispatch;
pub mod telemetry;
pub mod try_command;
pub mod use_command;
pub mod workspace_state;

pub(crate) mod compile;
pub(crate) use symposium_sdk::dir_walk;
pub(crate) mod init;
pub mod sync;

pub(crate) mod predicate;
pub(crate) mod predicate_cache;
pub(crate) mod skills;

pub use symposium_install::UpdateLevel;

#[cfg(test)]
pub(crate) mod test_utils;
