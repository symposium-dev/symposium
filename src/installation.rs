//! Shared installation resolution for hooks and subcommands.
//!
//! Wraps `symposium_install` primitives with main-crate types (`Symposium`,
//! `plugins::Installation`) so both hook dispatch and subcommand dispatch can
//! resolve an installation to a runnable without duplicating the logic.

use std::path::PathBuf;
use std::process::ExitStatus;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};

use crate::config::Symposium;
use crate::plugins::Installation;
use symposium_install::{
    Runnable, SourceBuild, acquire_source, clear_failure, failure_recorded, make_executable,
    record_failure,
};

// Earlier hooks of the event share the deadline, so an acquisition stopped
// with less than this left had no real chance and is not recorded.
const MIN_TIME_FOR_AN_OVERRUN: Duration = Duration::from_secs(4);

/// Run a list of post-install shell commands sequentially. Stops at the first
/// failure.
///
/// Their stdout goes to stderr: these commands also run while dispatching a
/// hook, where stdout carries the agent's protocol.
pub async fn run_install_commands(commands: &[String], deadline: Option<Instant>) -> Result<()> {
    for cmd in commands {
        let mut command = std::process::Command::new("sh");
        command.arg("-c").arg(cmd).stdout(std::io::stderr());
        let status = match deadline {
            Some(deadline) => status_by(command, deadline).await?,
            None => Some(tokio::process::Command::from(command).status().await?),
        };
        let Some(status) = status else {
            bail!("install command `{cmd}` ran past the hook time budget");
        };
        if !status.success() {
            bail!("install command `{cmd}` exited with {status}");
        }
    }
    Ok(())
}

async fn status_by(
    mut command: std::process::Command,
    deadline: Instant,
) -> std::io::Result<Option<ExitStatus>> {
    symposium_install::process_tree::own_group(&mut command);
    let mut child = tokio::process::Command::from(command).spawn()?;
    match tokio::time::timeout_at(deadline.into(), child.wait()).await {
        Ok(status) => status.map(Some),
        Err(_) => {
            if let Some(pid) = child.id() {
                symposium_install::process_tree::kill(pid);
            }
            let _ = child.kill().await;
            Ok(None)
        }
    }
}

/// Per-installation snapshot the dispatcher builds for the command and each
/// requirement. Drives env-var wiring for the spawned hook process:
/// `$SYMPOSIUM_DIR_<name>`, `$SYMPOSIUM_<name>`, and the `$PATH` prefix.
///
/// One layer above [`AcquiredSource`]: that's the raw source-acquisition
/// result (where the bits landed + how to resolve names within them);
/// `AcquiredInstallation` is what we keep after layering on the installation's
/// `install_commands`, `executable`/`script` resolution, and the no-source
/// case where there's nothing to acquire at all. The dispatcher only cares
/// about the resolved form, so this is what flows from
/// [`acquire_installation`] into [`build_env`] and [`build_spawn_spec`].
#[derive(Clone, Debug)]
pub struct AcquiredInstallation {
    /// Installation name as declared in the manifest. Sanitized via
    /// [`env_safe`] when used in env var keys.
    pub name: String,
    /// Cache or clone directory the source landed in. `None` for no-source
    /// installations and for global cargo (which lives in the user's
    /// `~/.cargo/bin`, outside symposium's management).
    pub base: Option<PathBuf>,
    /// What this installation resolves to at spawn time, or `None` when the
    /// installation has nothing runnable (pure setup).
    pub runnable: Option<AcquiredRunnable>,
    pub built_from_source: Option<SourceBuild>,
}

/// How `Command::new` should be invoked for an installation that resolved
/// to *something* runnable.
#[derive(Clone, Debug)]
pub enum AcquiredRunnable {
    /// Symposium-resolved absolute path. Exposed as `$SYMPOSIUM_<name>` and
    /// its parent dir is prepended to `$PATH`.
    ResolvedScript { path: PathBuf },
    /// Symposium-resolved absolute path. Exposed as `$SYMPOSIUM_<name>` and
    /// its parent dir is prepended to `$PATH`.
    ResolvedExec { path: PathBuf },
    /// Bare binary name, relying on `$PATH` lookup at spawn time (global
    /// cargo). Not exposed in env vars and doesn't contribute to `$PATH` —
    /// the installation is intentionally outside symposium's view.
    GlobalExec { path: PathBuf },
}

/// Acquire an installation: run its source step (if any), run
/// `install_commands` unless they completed for the copy now cached, and
/// resolve its runnable using the installation's own `executable`/`script`
/// plus any hook-level overrides.
///
/// `update` is forwarded to the source step: hook dispatch acquires with
/// `None` (serve cache, debounced), while the `SessionStart` prewarm uses
/// `Check` to force a refresh of git/cargo sources once per session.
///
/// Source-less paths were resolved when the plugin loaded.
pub async fn acquire_installation(
    sym: &Symposium,
    installation: &Installation,
    override_executable: Option<&str>,
    override_script: Option<&str>,
    update: symposium_install::UpdateLevel,
    deadline: Option<Instant>,
) -> anyhow::Result<AcquiredInstallation> {
    let exec_choice = installation.executable.as_deref().or(override_executable);
    let script_choice = installation.script.as_deref().or(override_script);

    let acquired = match &installation.source {
        Some(source)
            if deadline.is_some()
                && let Some(on_path) = symposium_install::global_on_path(source, exec_choice) =>
        {
            Some(on_path)
        }
        Some(source) => {
            let context = match deadline {
                Some(_) => sym.install_context(),
                None => sym.install_context().in_foreground(),
            };
            if deadline.is_some() && failure_recorded(&context, source, exec_choice) {
                bail!(
                    "`{}` is not installed: an earlier attempt failed or ran past the hook time budget; `symposium sync` installs it",
                    installation.name
                );
            }
            let acquiring = acquire_source(&context, source, exec_choice, update);
            let acquired = match deadline {
                Some(deadline) => {
                    let given = deadline.saturating_duration_since(Instant::now());
                    match tokio::time::timeout_at(deadline.into(), acquiring).await {
                        Ok(acquired) => acquired,
                        Err(_) if given < MIN_TIME_FOR_AN_OVERRUN => bail!(
                            "acquiring `{}` started with too little of the hook time budget left",
                            installation.name
                        ),
                        Err(_) => Err(anyhow::anyhow!(
                            "acquiring `{}` ran past the hook time budget",
                            installation.name
                        )),
                    }
                }
                None => acquiring.await,
            };
            match &acquired {
                Ok(_) => clear_failure(&context, source, exec_choice),
                Err(_) => record_failure(&context, source, exec_choice),
            }
            Some(acquired?)
        }
        None => None,
    };

    if !setup_complete(sym, installation, exec_choice) {
        run_install_commands(&installation.install_commands, deadline).await?;
        record_setup(sym, installation, exec_choice);
    }

    Ok(resolve_acquired(
        installation,
        acquired,
        exec_choice,
        script_choice,
    ))
}

/// An installation as far as it is already on disk, without acquiring a source,
/// touching the network or running `install_commands`: its cached source (for
/// a `global` cargo source, the executable on `$PATH`). `None` when the source
/// is not there, or when its `install_commands` have not completed for the
/// copy now cached. An installation with no source, or a `global` one, has no
/// record of its setup, so its `install_commands` are not waited for.
pub fn present_installation(
    sym: &Symposium,
    installation: &Installation,
    override_executable: Option<&str>,
    override_script: Option<&str>,
) -> Option<AcquiredInstallation> {
    let exec_choice = installation.executable.as_deref().or(override_executable);
    let script_choice = installation.script.as_deref().or(override_script);
    let acquired = match &installation.source {
        Some(source) => Some(symposium_install::cached_source(
            &sym.install_context(),
            source,
            exec_choice,
        )?),
        None => None,
    };
    if setup_record(sym, installation, exec_choice).is_some()
        && !setup_complete(sym, installation, exec_choice)
    {
        return None;
    }
    Some(resolve_acquired(
        installation,
        acquired,
        exec_choice,
        script_choice,
    ))
}

fn resolve_acquired(
    installation: &Installation,
    acquired: Option<symposium_install::AcquiredSource>,
    exec_choice: Option<&str>,
    script_choice: Option<&str>,
) -> AcquiredInstallation {
    let runnable = match (&acquired, exec_choice, script_choice) {
        // Unmanaged source (global cargo): bare name, $PATH lookup at spawn.
        // Validation guarantees `exec_choice` is set for cargo + global.
        (Some(a), _, _) if a.base.is_none() => {
            let name = exec_choice
                .or(a.resolved_executable.as_deref())
                .expect("global cargo validation enforces an executable name")
                .to_string();
            Some(AcquiredRunnable::GlobalExec {
                path: PathBuf::from(name),
            })
        }
        (Some(a), Some(name), None) => Some(AcquiredRunnable::ResolvedExec {
            path: a.executable_named(name),
        }),
        (Some(a), None, Some(name)) => Some(AcquiredRunnable::ResolvedScript {
            path: a.script_named(name),
        }),
        (Some(a), None, None) if let Some(path) = a.executable() => {
            Some(AcquiredRunnable::ResolvedExec { path })
        }
        (Some(_), None, None) => None,
        // No source: an absolute path, or a bare name on `$PATH`.
        (None, Some(name), None) => Some(AcquiredRunnable::ResolvedExec {
            path: PathBuf::from(name),
        }),
        (None, None, Some(name)) => Some(AcquiredRunnable::ResolvedScript {
            path: PathBuf::from(name),
        }),
        (None, None, None) => None,
        (_, Some(_), Some(_)) => unreachable!("validation forbids both executable and script"),
    };

    if let Some(AcquiredRunnable::ResolvedExec { path }) = &runnable {
        make_executable(path).ok();
    }

    AcquiredInstallation {
        name: installation.name.clone(),
        base: acquired.as_ref().and_then(|a| a.base.clone()),
        runnable,
        built_from_source: acquired.as_ref().and_then(|a| a.built_from_source),
    }
}

/// What an installation installs: two installations with the same key are one
/// install, whichever plugin declares them.
pub fn install_key(installation: &Installation, override_executable: Option<&str>) -> String {
    let executable = installation.executable.as_deref().or(override_executable);
    serde_json::to_string(&(
        &installation.source,
        executable,
        &installation.install_commands,
    ))
    .unwrap_or_default()
}

pub fn source_is_missing(
    sym: &Symposium,
    installation: &Installation,
    override_executable: Option<&str>,
) -> bool {
    installation.source.as_ref().is_some_and(|source| {
        let executable = installation.executable.as_deref().or(override_executable);
        symposium_install::source_is_missing(&sym.install_context(), source, executable)
    })
}

/// Whether `symposium sync` and `use` should acquire the installation: its
/// source is missing, its `install_commands` have not completed for the copy
/// now cached, or its source is `global` cargo, which only cargo can tell
/// holds the declared version and which keeps no record of its setup.
pub fn install_incomplete(
    sym: &Symposium,
    installation: &Installation,
    override_executable: Option<&str>,
) -> bool {
    let executable = installation.executable.as_deref().or(override_executable);
    matches!(
        &installation.source,
        Some(symposium_install::Source::Cargo(cargo)) if cargo.global
    ) || source_is_missing(sym, installation, override_executable)
        || setup_record(sym, installation, executable).is_some()
            && !setup_complete(sym, installation, executable)
}

fn setup_record(
    sym: &Symposium,
    installation: &Installation,
    executable: Option<&str>,
) -> Option<PathBuf> {
    use sha2::{Digest, Sha256};
    use std::fmt::Write;
    let source = installation.source.as_ref()?;
    if installation.install_commands.is_empty()
        || matches!(source, symposium_install::Source::Cargo(cargo) if cargo.global)
    {
        return None;
    }
    let mut name = String::new();
    for byte in Sha256::digest(install_key(installation, executable)) {
        write!(name, "{byte:02x}").unwrap();
    }
    Some(sym.cache_dir().join("install-commands").join(name))
}

fn setup_complete(sym: &Symposium, installation: &Installation, executable: Option<&str>) -> bool {
    let (Some(record), Some(identity)) = (
        setup_record(sym, installation, executable),
        installed_identity(sym, installation, executable),
    ) else {
        return false;
    };
    std::fs::read_to_string(record).is_ok_and(|recorded| recorded == identity)
}

fn installed_identity(
    sym: &Symposium,
    installation: &Installation,
    executable: Option<&str>,
) -> Option<String> {
    symposium_install::installed_identity(
        &sym.install_context(),
        installation.source.as_ref()?,
        executable,
    )
}

fn record_setup(sym: &Symposium, installation: &Installation, executable: Option<&str>) {
    let (Some(record), Some(identity)) = (
        setup_record(sym, installation, executable),
        installed_identity(sym, installation, executable),
    ) else {
        return;
    };
    let recorded = record
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&record, identity));
    if let Err(e) = recorded {
        tracing::debug!(installation = %installation.name, error = %e, "failed to record completed install_commands");
    }
}

pub fn install_failed(
    sym: &Symposium,
    installation: &Installation,
    override_executable: Option<&str>,
) -> bool {
    installation.source.as_ref().is_some_and(|source| {
        let executable = installation.executable.as_deref().or(override_executable);
        failure_recorded(&sym.install_context(), source, executable)
    })
}

/// Refresh an installation's already-acquired source in place (a freshness
/// `Check`), running its `install_commands` when they have not completed for
/// the copy now cached.
/// A source that was never acquired — or a no-source installation — is left
/// untouched. This backs the `SessionStart` prewarm: it keeps installed hook
/// tools current without eagerly installing ones a hook may never use (those
/// are installed by `symposium sync` and `symposium use`).
pub async fn refresh_installation_if_present(
    sym: &Symposium,
    installation: &Installation,
    override_executable: Option<&str>,
) -> anyhow::Result<()> {
    let Some(source) = &installation.source else {
        return Ok(());
    };
    let exec_choice = installation.executable.as_deref().or(override_executable);
    let refreshed = symposium_install::refresh_source_if_present(
        &sym.install_context().in_foreground(),
        source,
        exec_choice,
    )
    .await?;
    if refreshed && !setup_complete(sym, installation, exec_choice) {
        run_install_commands(&installation.install_commands, None).await?;
        record_setup(sym, installation, exec_choice);
    }
    Ok(())
}

pub fn resolve_runnable(installation: AcquiredInstallation, label: &str) -> Result<Runnable> {
    let Some(runnable) = installation.runnable else {
        bail!("{label} has no executable or script");
    };
    let runnable = match runnable {
        AcquiredRunnable::ResolvedScript { path } => Runnable::Script(path),
        AcquiredRunnable::ResolvedExec { path } => Runnable::Exec(path),
        AcquiredRunnable::GlobalExec { path } => Runnable::Exec(path),
    };
    Ok(runnable)
}

#[cfg(all(test, unix))]
mod cancellation_tests {
    #[test]
    fn timed_out_acquisition_stops_cargo_installer() {
        use std::time::{Duration, Instant};

        use super::acquire_installation;
        use crate::plugins::Installation;
        use std::os::unix::fs::PermissionsExt;
        use symposium_install::{CargoSource, Source, UpdateLevel};

        // Keep these files alive until runtime shutdown has joined blocking workers.
        let signals = tempfile::tempdir().unwrap();
        let started = signals.path().join("started");
        let release = signals.path().join("release");
        let completed = signals.path().join("completed");
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let mut sym = crate::config::Symposium::from_dir(signals.path());
        runtime.block_on(async {
        // Gate completion on the test, instead of sleeping past a production
        // timeout. No real Cargo invocation or network access occurs.
        let mock = signals.path().join("mock-cargo");
        std::fs::write(&mock, format!(
            "#!/bin/sh\necho started > '{0}/started'\nwhile [ ! -f '{0}/release' ]; do sleep 0.01; done\necho completed > '{0}/completed'\n",
            signals.path().display(),
        )).unwrap();
        std::fs::set_permissions(&mock, std::fs::Permissions::from_mode(0o755)).unwrap();
        sym.set_cargo_override(mock);
        let mut cargo = CargoSource::new("test-installer");
        cargo.global = true;
        let installation = Installation {
            name: "test-installer".into(),
            requirements: vec![],
            install_commands: vec![],
            source: Some(Source::Cargo(cargo)),
            executable: Some("test-installer".into()),
            script: None,
            args: vec![],
        };
        let result = acquire_installation(
            &sym,
            &installation,
            None,
            None,
            UpdateLevel::None,
            Some(Instant::now() + Duration::from_secs(1)),
        ).await;

        // Always release before asserting, so even a failing test lets a leaked
        // worker finish and cannot strand runtime shutdown waiting for our gate.
        std::fs::write(&release, "release").unwrap();
        assert!(started.exists(), "the fake installer must actually start");
        let error = result.expect_err("acquisition must hit its deadline");
        assert!(error.to_string().contains("time budget"), "{error:#}");
    });
        drop(runtime);

        assert!(
            !completed.exists(),
            "Cargo installer continued after acquisition timed out"
        );
    }
}
