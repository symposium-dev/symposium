//! Run sync and report plugin states for external test fixtures.
//!
//! Sync removes stale hooks from other scopes, even for unconfigured agents.
//! Use the test constructor to confine all agent settings to the fixture.
//! Changing HOME alone cannot redirect the Windows profile directory.

use anyhow::{Context, Result};
use std::{env, path::Path};
use symposium::{UpdateLevel, config::Symposium, status_command::workspace_status, sync};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let config = env::args_os()
        .nth(1)
        .context("expected a fixture config directory")?;
    let sym = Symposium::from_dir(Path::new(&config));
    let cwd = env::current_dir()?;
    let update = if env::args_os().nth(2).is_some_and(|arg| arg == "--check") {
        UpdateLevel::Check
    } else {
        UpdateLevel::None
    };
    sync::sync(&sym, &sym.workspace(&cwd), update).await?;
    let states: Vec<_> = workspace_status(&sym, &sym.workspace(&cwd))
        .await?
        .into_iter()
        .map(|entry| (entry.name, entry.state.as_str()))
        .collect();
    println!("{}", serde_json::to_string(&states)?);
    Ok(())
}
