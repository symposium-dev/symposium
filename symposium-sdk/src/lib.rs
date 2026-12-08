//! SDK for writing symposium plugins in Rust.
//!
//! This crate is the single dependency for plugin binaries — hooks, custom
//! predicates, and subcommands. It re-exports the hook handler SDK and adds
//! types for other plugin interfaces.
//!
//! # Hooks
//!
//! [`hook::hook_main`] runs a handler both as a Symposium plugin hook and
//! directly from an agent's own hook configuration: it reads Symposium's
//! canonical events or the agent's native input (`--agent` / `--event`, or
//! guessed from an input that names its event) and answers in the same format.
//! [`hook::run`] reads canonical events only.
//!
//! ```no_run
//! use std::process::ExitCode;
//! use symposium_sdk::hook::{HookHandler, PreToolUseInput, PreToolUseOutput, hook_main};
//!
//! struct MyHook;
//!
//! impl HookHandler for MyHook {
//!     async fn pre_tool_use(
//!         &self,
//!         _event: &PreToolUseInput,
//!     ) -> symposium_sdk::hook::anyhow::Result<PreToolUseOutput> {
//!         Ok(PreToolUseOutput::default())
//!     }
//! }
//!
//! fn main() -> ExitCode {
//!     hook_main(MyHook)
//! }
//! ```
//!
//! # Custom predicates
//!
//! A custom predicate binary receives its argument via CLI args and signals
//! pass/fail via exit code. It may also stream [`CustomPredicateEvent`]s on
//! stdout to describe the inputs whose changes should invalidate its cached
//! result. Prefer the [`env::var`] and [`fs::read_to_string`] helpers, which
//! report their inputs automatically.
//!
//! [`CustomPredicateEvent`]: predicate::CustomPredicateEvent
//!
//! # Package managers
//!
//! [`manifest`] is the `Symposium.toml` schema and [`pm`] the package
//! identity. Together they are what crosses the package-manager boundary: a PM
//! answers with a [`pm::PackageId`], a content directory, and a
//! [`manifest::RawPluginManifest`] it parsed, translated, or synthesized.
//! Validating that manifest (defaults, dormancy, trust) is Symposium's job,
//! not the PM's.

pub mod audits;
pub mod dir_walk;
pub mod env;
pub mod fs;
pub mod hook;
pub mod hook_schema;
pub mod manifest;
pub mod pm;
pub mod predicate;
