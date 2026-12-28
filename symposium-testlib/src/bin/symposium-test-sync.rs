//! Run sync and report active plugins for external test fixtures.
//!
//! Sync removes stale hooks from other scopes, even for unconfigured agents.
//! Use the test constructor to confine all agent settings to the fixture.
//! Changing HOME alone cannot redirect the Windows profile directory.

use anyhow::{Context, Result};
use std::{env, path::Path};
use symposium::{
    UpdateLevel,
    config::Symposium,
    status_command::{StatusState, workspace_status},
    sync,
};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let config = env::args_os()
        .nth(1)
        .context("expected a fixture config directory")?;
    let sym = Symposium::from_dir(Path::new(&config));
    let cwd = env::current_dir()?;
    sync::sync(&sym, &sym.workspace(&cwd), UpdateLevel::None).await?;
    let active: Vec<_> = workspace_status(&sym, &sym.workspace(&cwd))
        .await?
        .into_iter()
        .filter(|entry| entry.state == StatusState::Active)
        .map(|entry| entry.name)
        .collect();
    println!("{}", serde_json::to_string(&active)?);
    Ok(())
}
