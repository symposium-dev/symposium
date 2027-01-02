use crate::predicate::PredicateEval;
use std::{
    collections::BTreeSet,
    fs::File,
    io::{Read, Seek, Write},
    path::{Path, PathBuf},
    process::{Command, ExitCode, Output, Stdio},
    time::{Duration, Instant},
};

use symposium_install::Runnable;

use crate::discovery::DiscoveredPlugin;
use crate::installation::{
    AcquiredInstallation, AcquiredRunnable, acquire_installation, refresh_installation_if_present,
    resolve_runnable,
};
use crate::plugins::{HookFormat, Installation};
use crate::pm::{PackageId, Workspace};
use crate::workspace_state::{OwedNotice, PendingReloads, WorkspaceState};
use crate::{
    config::Symposium,
    hook_schema::{AgentHookInput, symposium},
    plugins::Plugin,
};
use crate::{
    help_render::{AGENTS_HEADING, HUMANS_HEADING},
    hook_schema::symposium::{OutputEvent, SessionStartInput},
    subcommand_dispatch::applicable_subcommands,
};
use std::sync::Arc;

/// A hook prepared for dispatch — installation names looked up to concrete
/// `Installation` entries, so the dispatch loop never has to scan the plugin's
/// installations list again.
struct ResolvedHook {
    plugin_name: String,
    hook_name: String,
    format: HookFormat,
    requirements: Vec<Installation>,
    command: Installation,
    /// Hook-level `executable` override. Validation guarantees that if set,
    /// the command installation does not also set executable/script.
    hook_executable: Option<String>,
    /// Hook-level `script` override.
    hook_script: Option<String>,
    args: Vec<String>,
    plugin_root: PathBuf,
}

impl ResolvedHook {
    fn build(parsed_plugin: &Plugin, hook: &crate::plugins::Hook) -> anyhow::Result<Self> {
        let plugin = &parsed_plugin.manifest;
        let lookup = |name: &str| -> anyhow::Result<Installation> {
            plugin
                .get_installation(name)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("installation `{name}` not found in plugin"))
        };

        let command = lookup(&hook.command)?;
        let requirements = hook
            .requirements
            .iter()
            .map(|name| lookup(name))
            .collect::<anyhow::Result<Vec<_>>>()?;

        Ok(Self {
            plugin_name: parsed_plugin.manifest.name.clone(),
            hook_name: hook.name.clone(),
            format: hook.format.clone(),
            requirements,
            command,
            hook_executable: hook.executable.clone(),
            hook_script: hook.script.clone(),
            args: hook.args.clone(),
            plugin_root: parsed_plugin.root.clone(),
        })
    }
}

/// Sanitize an installation name for use as part of an env var name.
/// Replaces non-alphanumeric chars with underscore.
fn env_safe(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

/// Build the env vars (including augmented PATH) for the spawn.
///
/// Iterates `acquired` in order; the parent directory of each absolute
/// `runnable` is prepended to `$PATH` so later entries take precedence over
/// earlier ones (the command's own parent ends up first since it's pushed
/// last and prepended).
fn build_env(acquired: &[AcquiredInstallation]) -> Vec<(String, String)> {
    let mut env = Vec::new();
    let mut path_prefix: Vec<String> = Vec::new();

    for a in acquired {
        let key = env_safe(&a.name);
        if let Some(base) = &a.base {
            env.push((format!("SYMPOSIUM_DIR_{key}"), base.display().to_string()));
        }
        if let Some(
            AcquiredRunnable::ResolvedScript { path, .. } | AcquiredRunnable::ResolvedExec { path },
        ) = &a.runnable
        {
            env.push((format!("SYMPOSIUM_{key}"), path.display().to_string()));
            if let Some(parent) = path.parent() {
                let parent_str = parent.display().to_string();
                if !parent_str.is_empty() {
                    path_prefix.push(parent_str);
                }
            }
        }
    }

    // Command was pushed last into `acquired`; reverse so its bin dir wins
    // PATH lookup over requirements' bin dirs.
    path_prefix.reverse();

    if let Some(joined) = prepend_to_path(&path_prefix) {
        env.push(("PATH".to_string(), joined));
    }

    env
}

/// Prepend `dirs` to the current `PATH`, using the platform path-list
/// separator (`:` on Unix, `;` on Windows). Returns `None` when `dirs` is
/// empty. `join_paths` picks the separator, so this stays correct on Windows.
fn prepend_to_path(dirs: &[String]) -> Option<String> {
    if dirs.is_empty() {
        return None;
    }
    let existing = std::env::var_os("PATH").unwrap_or_default();
    let mut entries: Vec<PathBuf> = dirs.iter().map(PathBuf::from).collect();
    entries.extend(std::env::split_paths(&existing).filter(|dir| !dir.as_os_str().is_empty()));
    std::env::join_paths(entries)
        .ok()
        .map(|joined| joined.to_string_lossy().into_owned())
}

enum SpawnSpec {
    Exec {
        path: PathBuf,
        args: Vec<String>,
        env: Vec<(String, String)>,
    },
    Script {
        path: PathBuf,
        args: Vec<String>,
        env: Vec<(String, String)>,
    },
}

async fn build_spawn_spec(
    sym: &Symposium,
    hook: &ResolvedHook,
    deadline: Instant,
) -> anyhow::Result<SpawnSpec> {
    // Dispatch-time acquisition serves the cache (git checks debounced); the
    // `SessionStart` prewarm is what forces a freshness check once per session.
    let update = symposium_install::UpdateLevel::None;

    // Acquire requirements first so the command's PATH sees them.
    let mut acquired: Vec<AcquiredInstallation> = Vec::new();
    for requirement in &hook.requirements {
        match acquire_installation(sym, requirement, None, None, update, Some(deadline)).await {
            Ok(a) => acquired.push(a),
            Err(e) => {
                tracing::error!(
                    name = %requirement.name,
                    error = %e,
                    "failed to install hook requirement"
                );
            }
        }
    }

    let command_acquired = acquire_installation(
        sym,
        &hook.command,
        hook.hook_executable.as_deref(),
        hook.hook_script.as_deref(),
        update,
        Some(deadline),
    )
    .await?;

    acquired.push(command_acquired.clone());
    let mut env = build_env(&acquired);
    if hook.format == HookFormat::Claude {
        env.push((
            "CLAUDE_PLUGIN_ROOT".to_string(),
            hook.plugin_root.display().to_string(),
        ));
    }

    let label = format!("hook `{}`", hook.hook_name);
    let runnable = resolve_runnable(command_acquired, &label)?;

    Ok(match runnable {
        Runnable::Script(path) => SpawnSpec::Script {
            path,
            args: hook.args.clone(),
            env,
        },
        Runnable::Exec(path) => SpawnSpec::Exec {
            path,
            args: hook.args.clone(),
            env,
        },
    })
}

fn spawn_from_spec(
    spec: SpawnSpec,
    dir: Option<&Path>,
    stdout: &File,
    stderr: &File,
) -> std::io::Result<std::process::Child> {
    match spec {
        SpawnSpec::Script { path, args, env } => {
            let mut cmd = Command::new("sh");
            cmd.arg(path).args(args);
            if let Some(dir) = dir {
                cmd.current_dir(dir);
            }
            for (k, v) in env {
                cmd.env(k, v);
            }
            symposium_install::process_tree::own_group(&mut cmd);
            cmd.stdin(Stdio::piped())
                .stdout(stdout.try_clone()?)
                .stderr(stderr.try_clone()?)
                .spawn()
        }
        SpawnSpec::Exec { path, args, env } => {
            let mut cmd = Command::new(path);
            cmd.args(args);
            if let Some(dir) = dir {
                cmd.current_dir(dir);
            }
            for (k, v) in env {
                cmd.env(k, v);
            }
            symposium_install::process_tree::own_group(&mut cmd);
            cmd.stdin(Stdio::piped())
                .stdout(stdout.try_clone()?)
                .stderr(stderr.try_clone()?)
                .spawn()
        }
    }
}

const PLUGIN_HOOK_TIMEOUT: Duration = Duration::from_secs(5);
pub const PLUGIN_HOOKS_BUDGET: Duration = Duration::from_secs(8);

/// Returns `None` when the hook was killed at `deadline`. Output goes to files,
/// not pipes, so neither a full pipe nor a background job can hold dispatch.
fn run_with_deadline(
    spec: SpawnSpec,
    dir: Option<&Path>,
    input: Vec<u8>,
    deadline: Instant,
) -> std::io::Result<Option<Output>> {
    let stdout = tempfile::tempfile()?;
    let stderr = tempfile::tempfile()?;
    let mut child = spawn_from_spec(spec, dir, &stdout, &stderr)?;
    if let Some(mut stdin) = child.stdin.take() {
        std::thread::spawn(move || {
            let _ = stdin.write_all(&input);
        });
    }
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            symposium_install::process_tree::kill(child.id());
            let _ = child.kill();
            child.wait()?;
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    Ok(Some(Output {
        status,
        stdout: read_from_start(stdout)?,
        stderr: read_from_start(stderr)?,
    }))
}

fn read_from_start(mut file: File) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.rewind()?;
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

// Re-export hook schema types for convenience.
pub use crate::hook_schema::{HookAgent, HookEvent, HookResponse};
/// Core hook pipeline: sync → parse → builtin → plugins → serialize.
///
/// Takes the raw agent wire-format input, returns the agent wire-format
/// response. Called by both `run()` (CLI) and the test harness.
pub async fn execute_hook(
    sym: &Symposium,
    agent: HookAgent,
    event: HookEvent,
    input: &str,
) -> anyhow::Result<HookResponse> {
    execute_hook_within(sym, agent, event, input, PLUGIN_HOOKS_BUDGET).await
}

async fn execute_hook_within(
    sym: &Symposium,
    agent: HookAgent,
    event: HookEvent,
    input: &str,
    hooks_budget: Duration,
) -> anyhow::Result<HookResponse> {
    crate::pm::remote::with_hook_budget(execute_hook_inner(sym, agent, event, input, hooks_budget))
        .await
}

async fn execute_hook_inner(
    sym: &Symposium,
    agent: HookAgent,
    event: HookEvent,
    input: &str,
    hooks_budget: Duration,
) -> anyhow::Result<HookResponse> {
    let event_handler = crate::hook_schema::agent_event(agent, event);

    if let Some(handler) = event_handler {
        let payload = handler.parse_input(input)?;

        // The agent's native event can fire more often than the symposium
        // event it maps to; a payload that is not an occurrence of it gets the
        // agent's neutral output and reaches neither sync nor any hook.
        if !payload.should_dispatch() {
            tracing::debug!(
                ?agent,
                ?event,
                "payload is not an occurrence of the event, skipping"
            );
            let neutral = handler.translate_output(&symposium::OutputEvent::empty_for(event));
            return Ok(handler.respond(&neutral.to_hook_output()));
        }

        let sym_input = payload.to_symposium();

        // One workspace context for the whole hook invocation: one PM set,
        // one workspace resolution, one dependency list. Auto-sync populates
        // the caches if it runs; later stages read them.
        let fallback_cwd = std::env::current_dir().unwrap_or_default();
        let cwd = match sym_input.cwd() {
            Some(s) => PathBuf::from(s),
            None => fallback_cwd,
        };
        let deps = sym.workspace(&cwd);

        // Auto-sync: install applicable skills into agent dirs (non-fatal).
        // SessionStart refreshes source caches and syncs unconditionally.
        let session_start = event == HookEvent::SessionStart;
        let (owed_notice, synced) = run_auto_sync(sym, &deps, session_start).await;

        // SessionStart (once per session) also refreshes every hook's already-
        // cached source, so later events dispatch fresh binaries without per-
        // event network cost. Best-effort; gated by `auto-sync`.
        if session_start && sym.config.auto_sync {
            prewarm_hook_sources(sym, &deps).await;
        }

        // Builtin dispatch → symposium output → host agent output as Value
        let (reload_notice, reloads) = take_reload_notice(sym, &deps, agent, synced, session_start);
        let (builtin_sym_output, named, settles) =
            dispatch_builtin(sym, &sym_input, &deps, owed_notice, reload_notice).await;
        let builtin_agent_output = handler.translate_output(&builtin_sym_output);
        let prior_output = builtin_agent_output.to_hook_output();

        // Plugin dispatch with format routing
        let response = match dispatch_plugin_hooks(
            sym,
            agent,
            event,
            &sym_input,
            payload.as_ref(),
            prior_output,
            builtin_sym_output.additional_context().map(String::from),
            &deps,
            hooks_budget,
        )
        .await
        {
            Ok(final_output) => {
                let response = handler.respond(&final_output);
                if receives(
                    handler.as_ref(),
                    &response,
                    builtin_sym_output.additional_context(),
                ) {
                    remember_surfaced(sym, &deps, &named, settles);
                    forget_reloads(sym, &deps, agent, &reloads);
                }
                response
            }
            Err(stderr) => blocked_response(handler.as_ref(), event, &stderr),
        };
        tracing::trace!(
            stdout_len = response.stdout.len(),
            exit_code = response.exit_code,
            "hook response ready"
        );
        Ok(response)
    } else {
        // Agent doesn't support this event
        anyhow::bail!("agent {agent:?} does not support hook event {event:?}")
    }
}

fn receives(
    handler: &dyn crate::hook_schema::ErasedAgentHookEvent,
    response: &HookResponse,
    context: Option<&str>,
) -> bool {
    let Some(context) = context else {
        return false;
    };
    response.exit_code == 0
        && handler.parse_output(&response.stdout).is_ok_and(|output| {
            !output.blocks()
                && output
                    .to_symposium()
                    .additional_context()
                    .is_some_and(|received| received.contains(context))
        })
}

/// The response for a plugin hook that exited 2, which the plugin contract
/// defines as "block, with stderr as the reason". A tool call is denied
/// through the canonical decision, so each agent receives the denial in the
/// form it honors (Antigravity ignores exit codes, Copilot drops the reason
/// on a non-zero exit). On every other event the agent's handler answers:
/// exit 2 with the reason, for the agent to apply its own blocking semantics,
/// except on Antigravity's `Stop`, which continues only through stdout.
fn blocked_response(
    handler: &dyn crate::hook_schema::ErasedAgentHookEvent,
    event: HookEvent,
    stderr: &[u8],
) -> HookResponse {
    let reason = String::from_utf8_lossy(stderr).trim().to_string();
    let reason = if reason.is_empty() {
        "blocked by a plugin hook".to_string()
    } else {
        reason
    };
    tracing::info!(?event, %reason, "plugin hook blocked");

    if event == HookEvent::PreToolUse {
        let deny = OutputEvent::PreToolUse(symposium::PreToolUseOutput::deny(reason));
        handler.respond(&handler.translate_output(&deny).to_hook_output())
    } else {
        handler.blocked(&reason)
    }
}

/// CLI entry point: read payload from stdin, dispatch, print output.
pub async fn run(
    sym: &Symposium,
    agent: HookAgent,
    event: HookEvent,
    hooks_budget: Duration,
) -> ExitCode {
    tracing::debug!("Running hook listener for agent {agent:?} and event {event:?}");

    let mut input = String::new();
    if let Err(e) = std::io::stdin().read_to_string(&mut input) {
        tracing::warn!(?event, error = %e, "failed to read hook stdin");
        return ExitCode::SUCCESS;
    }
    tracing::trace!(?input, "hook stdin");

    match execute_hook_within(sym, agent, event, &input, hooks_budget).await {
        Ok(response) => {
            write_hook_trace(agent, event, &input, &response);
            if !response.stdout.is_empty() {
                std::io::stdout().write_all(&response.stdout).unwrap();
            }
            if !response.stderr.is_empty() {
                std::io::stderr().write_all(&response.stderr).unwrap();
            }
            ExitCode::from(response.exit_code)
        }
        Err(e) => {
            tracing::warn!(?event, error = %e, "hook failed");
            ExitCode::FAILURE
        }
    }
}

/// If `SYMPOSIUM_HOOK_TRACE` is set to a file path, append a JSONL entry.
/// Used for integration testing to check what hooks occur when we invoke the agent.
fn write_hook_trace(agent: HookAgent, event: HookEvent, input: &str, response: &HookResponse) {
    let Some(path) = std::env::var_os("SYMPOSIUM_HOOK_TRACE") else {
        return;
    };

    let input_val: serde_json::Value =
        serde_json::from_str(input).unwrap_or(serde_json::Value::Null);
    let output_val: serde_json::Value =
        serde_json::from_slice(&response.stdout).unwrap_or(serde_json::Value::Null);

    let entry = serde_json::json!({
        "event": event,
        "agent": agent,
        "input": input_val,
        "output": output_val,
        "exit_code": response.exit_code,
        "stderr": String::from_utf8_lossy(&response.stderr),
    });

    use std::fs::OpenOptions;
    match OpenOptions::new().create(true).append(true).open(&path) {
        Ok(mut f) => {
            let mut line = serde_json::to_string(&entry).unwrap();
            line.push('\n');
            if let Err(e) = f.write_all(line.as_bytes()) {
                tracing::warn!(error = %e, "failed to write hook trace");
            }
        }
        Err(e) => tracing::warn!(error = %e, "failed to open hook trace file"),
    }
}

/// Run sync if we're in a workspace and auto-sync is enabled. Non-fatal.
///
/// On most events this uses the state recorded at the last sync from this
/// session's directory to skip sync when none of the files the package
/// managers named as their inputs (a lockfile, say) has changed since. Deciding
/// that reads only those files' modification times, and the workspace and
/// dependencies recorded with them are reused, so no package manager is asked
/// where the workspace is or what it depends on. If sync runs, `deps` gets populated, and later hook stages reuse
/// the result.
///
/// A sync is recorded even when a package manager failed. Its cleanup was
/// skipped, so nothing it installed was removed, and it is asked again at the
/// next `SessionStart` or once another input changes, rather than on every
/// event: a hung one would otherwise cost its timeout each time.
///
/// `SessionStart` runs once per session, so there we do the real work: refresh
/// every source cache (`UpdateLevel::Check`) and sync unconditionally, ignoring
/// the freshness gate, so upstream skill changes land even when the
/// workspace's dependencies are unchanged.
///
/// Returns the dependency notice still owed, if any and not set aside by an
/// incomplete check, and what the sync installed or updated for each agent,
/// if it ran.
async fn run_auto_sync(
    sym: &Symposium,
    deps: &Arc<Workspace>,
    session_start: bool,
) -> (Option<OwedNotice>, Option<crate::sync::Synced>) {
    if !sym.config.auto_sync {
        tracing::debug!("auto-sync disabled, skipping");
        return (None, None);
    }
    let Some(start) = deps.start().map(Path::to_path_buf) else {
        return (None, None);
    };

    let state = WorkspaceState::load(sym, &start);
    if !session_start && let Some((workspace, dep_ids)) = state.fresh() {
        tracing::debug!("auto-sync skipped: no package manager input changed since last sync");
        deps.reuse(workspace, dep_ids);
        return (state.notice_to_check(), None);
    }
    let inputs_changed = state
        .last_sync
        .as_ref()
        .is_some_and(|last| !last.inputs.is_empty());
    let sampled = state.sample_inputs();
    if deps.info().await.is_none() {
        tracing::debug!("auto-sync skipped: not in a workspace");
        return (None, None);
    }

    let update = if session_start {
        symposium_install::UpdateLevel::Check
    } else {
        symposium_install::UpdateLevel::None
    };

    tracing::debug!("auto-sync running");
    let synced = match crate::sync::sync(sym, deps, update).await {
        Ok(synced) => synced,
        Err(e) => {
            tracing::warn!(error = %e, "auto-sync during hook failed (continuing)");
            return (None, None);
        }
    };

    let Some(workspace) = deps.info().await else {
        return (None, Some(synced));
    };
    let dep_ids = deps.dep_ids().await;
    let owed = WorkspaceState::update(sym, &start, |state| {
        if !session_start && inputs_changed {
            state.owe_notice();
        }
        state.record_sync(workspace, dep_ids, &sampled);
        state.owed_notice()
    });
    (owed.filter(|_| !session_start), Some(synced))
}

fn take_reload_notice(
    sym: &Symposium,
    deps: &Arc<Workspace>,
    agent: HookAgent,
    synced: Option<crate::sync::Synced>,
    session_start: bool,
) -> (Option<String>, PendingReloads) {
    let (Some(start), Ok(own)) = (
        deps.start(),
        crate::agents::Agent::from_config_name(agent.as_str()),
    ) else {
        return (None, PendingReloads::default());
    };
    let mut told = WorkspaceState::update(sym, start, |state| {
        if session_start {
            state.pending_reloads.remove(agent.as_str());
        }
        if let Some(synced) = synced {
            for (changed_for, names) in synced.plugin_changes {
                if plugin_load_now(changed_for).is_some() {
                    let pending = state
                        .pending_reloads
                        .entry(changed_for.config_name().into());
                    pending.or_default().plugins.extend(names);
                }
            }
            for (changed_for, names) in synced.skill_changes {
                let its_session_start = session_start && changed_for == own;
                if skill_load_now(changed_for, its_session_start).is_some() {
                    let pending = state
                        .pending_reloads
                        .entry(changed_for.config_name().into());
                    pending.or_default().skills.extend(names);
                }
            }
        }
        state
            .pending_reloads
            .retain(|_, pending| !pending.is_empty());
        state
            .pending_reloads
            .get(agent.as_str())
            .cloned()
            .unwrap_or_default()
    });
    let plugins = plugin_load_now(own)
        .and_then(|load_now| not_loaded_notice("plugins", &told.plugins, load_now));
    let skills = skill_load_now(own, session_start)
        .and_then(|load_now| not_loaded_notice("skills", &told.skills, load_now));
    if plugins.is_none() {
        told.plugins.clear();
    }
    if skills.is_none() {
        told.skills.clear();
    }
    let notices: Vec<String> = [plugins, skills].into_iter().flatten().collect();
    ((!notices.is_empty()).then(|| notices.join("\n\n")), told)
}

fn forget_reloads(sym: &Symposium, deps: &Arc<Workspace>, agent: HookAgent, told: &PendingReloads) {
    let Some(start) = deps.start().filter(|_| !told.is_empty()) else {
        return;
    };
    WorkspaceState::update(sym, start, |state| {
        state.forget_reloads(agent.as_str(), told);
    });
}

fn plugin_load_now(agent: crate::agents::Agent) -> Option<&'static str> {
    use crate::agents::Agent;
    match agent {
        Agent::Claude => Some("Tell the user to run `/reload-plugins` to load them now."),
        Agent::Antigravity => Some("Tell the user to run `/skills reload` to load them now."),
        Agent::Codex => Some("Tell the user to start a new session to load them."),
        Agent::Copilot => Some("Tell the user to run `/restart` to load them now."),
        Agent::Goose | Agent::Kiro | Agent::OpenCode => None,
    }
}

fn skill_load_now(agent: crate::agents::Agent, session_start: bool) -> Option<&'static str> {
    use crate::agents::Agent;
    match agent {
        Agent::Codex if !session_start => {
            Some("Tell the user to start a new session to load them.")
        }
        Agent::Copilot => Some("Tell the user to run `/skills reload` to load them now."),
        Agent::Antigravity
        | Agent::Claude
        | Agent::Codex
        | Agent::Goose
        | Agent::Kiro
        | Agent::OpenCode => None,
    }
}

fn not_loaded_notice(kind: &str, names: &BTreeSet<String>, load_now: &str) -> Option<String> {
    (!names.is_empty()).then(|| {
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        format!(
            "Symposium installed or updated these {kind} after this session started, \
             so they are not loaded yet: {}. {load_now}",
            names.join(", ")
        )
    })
}

/// Whether the hook pipeline must resolve the workspace crate graph before
/// building the active plugin set. True when some plugin's hook gating names a
/// concrete crate, or when there is any crate-plugin expansion to perform — a
/// chained `[[plugins]]` edge, or an enablement entry that could pull a crate
/// plugin in — since expansion evaluates edge and plugin predicates against the
/// crate graph too. Registry plugins reached without any of these dispatch on a
/// crate-free context (the fast path for `PreToolUse`).
fn hook_dispatch_needs_deps(sym: &Symposium, registry_plugins: &[Plugin]) -> bool {
    registry_plugins
        .iter()
        .any(|p| p.manifest.hooks_need_dep_resolution() || !p.manifest.chained.is_empty())
        || sym.config.plugins.has_enablement_entries()
}

/// Refresh the source cache for every hook the workspace could fire this
/// session. Run once on `SessionStart` (where the per-session cost is
/// acceptable) so later events dispatch fresh binaries from cache — dispatch
/// itself acquires with `UpdateLevel::None`. This is also the only path that
/// re-pulls a `cargo + git` hook binary whose branch moved, since its
/// version-keyed cache never invalidates on its own.
///
/// Refresh-only: a source that was never acquired is left alone (it installs
/// lazily when the hook first fires) — `SessionStart` updates installed tools
/// but never installs eagerly. Best-effort: failures are logged and skipped.
async fn prewarm_hook_sources(sym: &Symposium, deps: &Arc<Workspace>) {
    let workspace = deps.info().await.cloned();
    let registry = crate::plugins::load_registry_with_workspace(sym, workspace.as_ref()).await;

    // Resolving the workspace runs cargo, so only do it when some hook's
    // gating references a concrete crate, or there is crate-plugin expansion to
    // perform (mirrors dispatch).
    let dep_ids = if hook_dispatch_needs_deps(sym, &registry.plugins) {
        deps.dep_ids().await.to_vec()
    } else {
        Vec::new()
    };
    let pms = deps.pms();
    let used = match &workspace {
        Some(ws) => crate::discovery::used_plugins(sym, pms, &registry.plugins, &ws.root).await,
        None => Vec::new(),
    };
    let mut ctx = crate::predicate::PredicateContext::new(&dep_ids)
        .with_used(&used)
        .with_cwd(deps.start());
    let plugins = crate::plugins::active_plugins(
        sym,
        &registry,
        pms,
        workspace.as_ref().map(|ws| ws.root.as_path()),
        &mut ctx,
        symposium_install::UpdateLevel::None,
    )
    .await;

    for parsed in &plugins {
        if !parsed.applies(&mut ctx) {
            continue;
        }
        for hook in &parsed.manifest.hooks {
            if !hook.predicates.evaluate(&mut ctx) {
                continue;
            }
            let resolved = match ResolvedHook::build(parsed, hook) {
                Ok(r) => r,
                Err(e) => {
                    tracing::debug!(plugin = %parsed.manifest.name, hook = %hook.name, error = %e, "prewarm: skipping unbuildable hook");
                    continue;
                }
            };
            for req in &resolved.requirements {
                if let Err(e) = refresh_installation_if_present(sym, req, None).await {
                    tracing::debug!(name = %req.name, error = %e, "prewarm: requirement refresh failed");
                }
            }
            if let Err(e) = refresh_installation_if_present(
                sym,
                &resolved.command,
                resolved.hook_executable.as_deref(),
            )
            .await
            {
                tracing::debug!(plugin = %resolved.plugin_name, hook = %resolved.hook_name, error = %e, "prewarm: command refresh failed");
            }
        }
    }
}

/// Built-in hook logic on canonical symposium types.
pub async fn dispatch_builtin(
    sym: &Symposium,
    input: &symposium::InputEvent,
    deps: &Arc<Workspace>,
    owed_notice: Option<OwedNotice>,
    reload_notice: Option<String>,
) -> (symposium::OutputEvent, Vec<PackageId>, Option<OwedNotice>) {
    match input {
        symposium::InputEvent::PreToolUse(_) => (
            symposium::OutputEvent::empty_for(HookEvent::PreToolUse),
            Vec::new(),
            None,
        ),
        symposium::InputEvent::PostToolUse(_) => {
            mid_session_sync_notices(
                sym,
                deps,
                HookEvent::PostToolUse,
                owed_notice,
                reload_notice,
            )
            .await
        }
        symposium::InputEvent::UserPromptSubmit(_) => {
            mid_session_sync_notices(
                sym,
                deps,
                HookEvent::UserPromptSubmit,
                owed_notice,
                reload_notice,
            )
            .await
        }
        symposium::InputEvent::SessionStart(session) => {
            let (output, named) = handle_session_start(sym, session, deps, reload_notice).await;
            (output, named, None)
        }
        _ => (
            symposium::OutputEvent::empty_for(HookEvent::PreToolUse),
            Vec::new(),
            None,
        ),
    }
}

/// Handle SessionStart: orient the agent toward crate-aware tooling and, when due, nudge the
/// user to update. The two fragments are computed independently -- the discovery hint is never gated
/// behind the update-check throttle -- then joined into a single context block.
async fn handle_session_start(
    sym: &Symposium,
    _payload: &SessionStartInput,
    deps: &Arc<Workspace>,
    reload_notice: Option<String>,
) -> (OutputEvent, Vec<PackageId>) {
    let discovery = discovery_hint(sym, deps).await;
    let (consent, pending) = consent_hint(sym, deps).await;
    let fragments = [discovery, consent, update_nudge(sym), reload_notice]
        .into_iter()
        .flatten()
        .collect::<Vec<String>>();

    let output = if fragments.is_empty() {
        OutputEvent::empty_for(HookEvent::SessionStart)
    } else {
        OutputEvent::with_context(HookEvent::SessionStart, fragments.join("\n\n"))
    };
    (output, pending)
}

/// Suggest `symposium --help` when the active workspace exposes crate-aware plugin subcommands.
/// Reuses the help renderer's `applicable_subcommands`, so the hint fires only when there is actually something to discover; `None` otherwise.
async fn discovery_hint(sym: &Symposium, deps: &Arc<Workspace>) -> Option<String> {
    let workspace = deps.info().await.cloned();
    let registry = crate::plugins::load_registry_with_workspace(sym, workspace.as_ref()).await;
    let dep_ids = deps.dep_ids().await.to_vec();

    let pms = deps.pms();
    let used = match &workspace {
        Some(ws) => crate::discovery::used_plugins(sym, pms, &registry.plugins, &ws.root).await,
        None => Vec::new(),
    };
    let mut ctx = crate::predicate::PredicateContext::new(&dep_ids)
        .with_used(&used)
        .with_cwd(deps.start());
    let active = crate::plugins::active_plugins(
        sym,
        &registry,
        pms,
        workspace.as_ref().map(|ws| ws.root.as_path()),
        &mut ctx,
        symposium_install::UpdateLevel::None,
    )
    .await;
    let any_subcommand = !applicable_subcommands(&active, &dep_ids, &used).is_empty();

    any_subcommand.then(|| {
        format!(
            "This project has crate-aware tools available via `symposium`. \
             Run `symposium --help` to list them before working with the Rust code. \
             Only use tools under the '{AGENTS_HEADING}' section unless the user \
             explicitly asks you to run one from '{HUMANS_HEADING}'."
        )
    })
}

/// Surface dependency plugins awaiting consent. A hook runs on the agent's
/// behalf, so it must never block on stdin: the candidates are reported as
/// context, with a pointer at the interactive command that can actually ask.
/// Each is named with what the audits say about it, in the consent prompt's
/// words, so the agent can pass that on. `None` when nothing is pending.
async fn consent_hint(sym: &Symposium, deps: &Arc<Workspace>) -> (Option<String>, Vec<PackageId>) {
    let pending = crate::discovery::pending_candidates(sym, deps).await;
    let ids = pending.iter().map(|c| c.id.clone()).collect();
    (pending_notice(&pending), ids)
}

fn pending_notice(pending: &[DiscoveredPlugin]) -> Option<String> {
    if pending.is_empty() {
        return None;
    }
    let named: Vec<String> = pending
        .iter()
        .map(|c| match &c.audit {
            Some(audit) => format!("{} ({audit})", c.name()),
            None => c.name().to_string(),
        })
        .collect();
    // Only when a list was read do the names carry an answer to qualify.
    let audited_or_not = if pending.iter().any(|c| c.audit.is_some()) {
        ", audited or not"
    } else {
        ""
    };
    Some(format!(
        "These dependencies ship agent plugins that are not enabled yet: {}. \
         They stay off until the user consents{audited_or_not}. Tell the user \
         to run `symposium sync` (which asks about each one) or \
         `symposium use <name>`. Do not enable them yourself.",
        named.join(", ")
    ))
}

/// Nudge the user to update. Gated by `auto-update = \"warn\"`, the 25h throttle,
/// and a newer published version on the registry; `None` otherwise.
fn update_nudge(sym: &Symposium) -> Option<String> {
    use crate::config::AutoUpdate;
    use crate::state::CURRENT_VERSION;

    if sym.config.auto_update != AutoUpdate::Warn {
        return None;
    }
    if !crate::state::should_check_for_update(sym.config_dir()) {
        return None;
    }
    crate::state::record_update_check(sym.config_dir());

    let latest = crate::self_update::check_upgrade(sym).ok()??;
    Some(format!(
        "symposium {latest} is available (current: {CURRENT_VERSION}). \
         Run `symposium self-update` to upgrade."
    ))
}

async fn mid_session_sync_notices(
    sym: &Symposium,
    deps: &Arc<Workspace>,
    event: HookEvent,
    owed_notice: Option<OwedNotice>,
    reload_notice: Option<String>,
) -> (symposium::OutputEvent, Vec<PackageId>, Option<OwedNotice>) {
    let (new, settles) = match owed_notice {
        Some(owed) => {
            let (pending, complete) = crate::discovery::pending_offers(sym, deps).await;
            let complete = complete && deps.failed().is_empty();
            let new = unsurfaced(sym, deps, &pending);
            if new.is_empty() {
                if complete {
                    settle_notice(sym, deps, owed);
                } else {
                    defer_notice(sym, deps, owed);
                }
            }
            let settles = (complete && !new.is_empty()).then_some(owed);
            (new, settles)
        }
        None => (Vec::new(), None),
    };
    let named = new.iter().map(|c| c.id.clone()).collect();
    let fragments: Vec<String> = [pending_notice(&new), reload_notice]
        .into_iter()
        .flatten()
        .collect();
    if fragments.is_empty() {
        (symposium::OutputEvent::empty_for(event), named, settles)
    } else {
        (
            symposium::OutputEvent::with_context(event, fragments.join("\n\n")),
            named,
            settles,
        )
    }
}

fn unsurfaced(
    sym: &Symposium,
    deps: &Arc<Workspace>,
    pending: &[DiscoveredPlugin],
) -> Vec<DiscoveredPlugin> {
    let Some(start) = deps.start().filter(|_| !pending.is_empty()) else {
        return pending.to_vec();
    };
    let ids: Vec<PackageId> = pending.iter().map(|c| c.id.clone()).collect();
    let new = WorkspaceState::load(sym, start).surface(&ids);
    pending
        .iter()
        .filter(|c| new.contains(&c.id))
        .cloned()
        .collect()
}

fn remember_surfaced(
    sym: &Symposium,
    deps: &Arc<Workspace>,
    named: &[PackageId],
    settles: Option<OwedNotice>,
) {
    let Some(start) = deps.start().filter(|_| !named.is_empty()) else {
        return;
    };
    WorkspaceState::update(sym, start, |state| {
        state.surface(named);
        if let Some(owed) = settles {
            state.settle_notice(owed);
        }
    });
}

fn settle_notice(sym: &Symposium, deps: &Arc<Workspace>, owed: OwedNotice) {
    let Some(start) = deps.start() else {
        return;
    };
    WorkspaceState::update(sym, start, |state| state.settle_notice(owed));
}

fn defer_notice(sym: &Symposium, deps: &Arc<Workspace>, owed: OwedNotice) {
    let Some(start) = deps.start() else {
        return;
    };
    WorkspaceState::update(sym, start, |state| state.defer_notice(owed));
}

pub enum PluginHookOutput {
    // The merged json from all plugin hooks
    Success(serde_json::Value),
    // The stderr from the first plugin hook that exited with failure
    Failure(Vec<u8>),
}

/// Dispatch plugin hooks with format routing.
///
/// Accumulates output as `serde_json::Value` in the host agent's wire format.
/// When a plugin's format matches the host agent, input/output pass through directly.
/// When formats differ, conversion goes through symposium canonical types.
/// `prior_context` is the context already in `prior_output`; every hook's
/// context is added to it (see [`JoinedContext`]).
///
/// Returns `Ok(json)` on success, `Err(stderr)` on exit code 2.
#[allow(clippy::too_many_arguments)]
pub async fn dispatch_plugin_hooks(
    sym: &Symposium,
    host_agent: HookAgent,
    event: HookEvent,
    sym_input: &symposium::InputEvent,
    original_input: &dyn AgentHookInput,
    prior_output: serde_json::Value,
    prior_context: Option<String>,
    deps: &Arc<Workspace>,
    hooks_budget: Duration,
) -> Result<serde_json::Value, Vec<u8>> {
    let dispatch_deadline = Instant::now() + hooks_budget;
    let workspace = deps.info().await.cloned();
    let registry = crate::plugins::load_registry_with_workspace(sym, workspace.as_ref()).await;

    // Resolving the workspace means running cargo, so only do it when some
    // plugin's hook gating references a concrete crate (a `depends-on(*)`
    // wildcard or env/shell/path predicate never needs the crate graph), or
    // when there is crate-plugin expansion to perform — that too evaluates
    // predicates against the crate graph.
    let dep_ids = if hook_dispatch_needs_deps(sym, &registry.plugins) {
        deps.dep_ids().await.to_vec()
    } else {
        Vec::new()
    };
    let pms = deps.pms();
    let used = match &workspace {
        Some(ws) => crate::discovery::used_plugins(sym, pms, &registry.plugins, &ws.root).await,
        None => Vec::new(),
    };
    let dir = deps.start().filter(|dir| dir.is_dir());
    let mut ctx = crate::predicate::PredicateContext::new(&dep_ids)
        .with_used(&used)
        .with_cwd(dir);
    // Dispatch over the active set — registry plugins plus crate-sourced ones —
    // so a crate plugin's hooks fire exactly like a registry plugin's.
    let plugins = crate::plugins::active_plugins(
        sym,
        &registry,
        pms,
        workspace.as_ref().map(|ws| ws.root.as_path()),
        &mut ctx,
        symposium_install::UpdateLevel::None,
    )
    .await;
    let hooks = dispatched_hooks_for_payload(&plugins, sym_input, host_agent, &mut ctx);

    let mut output = prior_output;
    let mut context = JoinedContext::new(event, prior_context);

    for hook in hooks {
        if Instant::now() >= dispatch_deadline {
            tracing::warn!(
                plugin = %hook.plugin_name,
                hook = %hook.hook_name,
                "plugin hooks used up their time budget; skipping hook"
            );
            continue;
        }
        tracing::info!(
            plugin = %hook.plugin_name,
            hook = %hook.hook_name,
            format = ?hook.format,
            "running plugin hook"
        );

        // Determine stdin for the plugin based on its declared format.
        // After format selection, the only two cases are:
        // - native (matches host agent) → pass through original input
        // - symposium → deliver canonical format
        let hook_agent = hook.format.as_agent();
        let hook_input: &dyn AgentHookInput = if hook_agent == Some(host_agent) {
            original_input
        } else {
            sym_input
        };
        let stdin_str = match hook_input.to_string() {
            Ok(s) => s,
            Err(e) => {
                tracing::error!(plugin = %hook.plugin_name, hook = %hook.hook_name, error = %e, "failed to serialize hook input");
                continue;
            }
        };

        let run_res = match build_spawn_spec(sym, &hook, dispatch_deadline).await {
            Ok(spec) => {
                let deadline = dispatch_deadline.min(Instant::now() + PLUGIN_HOOK_TIMEOUT);
                run_with_deadline(spec, dir, stdin_str.into_bytes(), deadline)
            }
            Err(e) => {
                tracing::warn!(error = %e, "failed to prepare hook command");
                continue;
            }
        };

        match run_res {
            Ok(Some(child_out)) => {
                tracing::trace!(?child_out, "hook finished");

                let exit_code = child_out.status.code();
                tracing::debug!(
                    report = %crate::report::ReportEvent::HookDispatched {
                        plugin: hook.plugin_name.clone(),
                        hook: hook.hook_name.clone(),
                        exit_code,
                        error: None,
                    },
                );
                match exit_code {
                    None | Some(2) => return Err(child_out.stderr),
                    Some(code) => {
                        if code != 0 {
                            tracing::warn!(
                                exit_code = code,
                                "plugin hook exited with non-zero (continuing)"
                            );
                        }
                        if child_out.stdout.is_empty() {
                            continue;
                        }
                        // Parse output and convert to host agent format.
                        // Two cases: native (same as host) or symposium.
                        let host_handler = crate::hook_schema::agent_event(host_agent, event);
                        let Some(host_h) = host_handler else { continue };

                        let (host_json, hook_output) = if hook_agent == Some(host_agent) {
                            // Native format — parse as host agent output
                            match host_h.parse_output(&child_out.stdout) {
                                Ok(o) => (o.to_hook_output(), o.to_symposium()),
                                Err(e) => {
                                    tracing::warn!(error = %e, "failed to parse hook output");
                                    continue;
                                }
                            }
                        } else {
                            // Symposium format — parse and convert to host agent
                            match serde_json::from_slice::<symposium::OutputEvent>(
                                &child_out.stdout,
                            ) {
                                Ok(sym_out) => {
                                    let host_out = host_h.translate_output(&sym_out);
                                    (host_out.to_hook_output(), sym_out)
                                }
                                Err(e) => {
                                    tracing::warn!(
                                        plugin = %hook.plugin_name,
                                        hook = %hook.hook_name,
                                        error = %e,
                                        "plugin hook output is not a symposium output; ignoring it"
                                    );
                                    continue;
                                }
                            }
                        };

                        host_h.merge_output(&mut output, host_json);
                        if denies(&hook_output) {
                            tracing::info!(
                                plugin = %hook.plugin_name,
                                hook = %hook.hook_name,
                                "plugin hook denied the tool call; later hooks do not run"
                            );
                            return Ok(output);
                        }
                        context.add(&hook_output, &mut output, host_h.as_ref());
                    }
                }
            }
            Ok(None) => {
                tracing::debug!(
                    report = %crate::report::ReportEvent::HookDispatched {
                        plugin: hook.plugin_name.clone(),
                        hook: hook.hook_name.clone(),
                        exit_code: None,
                        error: Some("timed out".to_string()),
                    },
                );
                tracing::warn!(
                    plugin = %hook.plugin_name,
                    hook = %hook.hook_name,
                    "plugin hook timed out and was killed; its output is ignored"
                );
            }
            Err(e) => {
                tracing::debug!(
                    report = %crate::report::ReportEvent::HookDispatched {
                        plugin: hook.plugin_name.clone(),
                        hook: hook.hook_name.clone(),
                        exit_code: None,
                        error: Some(e.to_string()),
                    },
                );
                tracing::warn!(error = %e, "failed to run hook command");
            }
        }
    }

    Ok(output)
}

/// The context every source contributed to one hook invocation (the builtin
/// output first, then each plugin hook in dispatch order), kept whole across
/// [`merge`], which would let each hook's context replace the one before it.
/// Agents do the same when several hooks answer one event.
///
/// Only for events whose context is pure context. On `PreToolUse` and `Stop`
/// some agents carry it in the field that also holds the decision (a denial's
/// reason, a `continue` reason), so joining there could change the decision.
struct JoinedContext {
    event: HookEvent,
    text: Option<String>,
}

impl JoinedContext {
    fn new(event: HookEvent, prior: Option<String>) -> Self {
        Self { event, text: prior }
    }

    /// Add `hook_output`'s context and write the joined text back into
    /// `output`, whose context the hook's own output has just replaced.
    fn add(
        &mut self,
        hook_output: &symposium::OutputEvent,
        output: &mut serde_json::Value,
        handler: &dyn crate::hook_schema::ErasedAgentHookEvent,
    ) {
        if !matches!(
            self.event,
            HookEvent::SessionStart | HookEvent::UserPromptSubmit | HookEvent::PostToolUse
        ) {
            return;
        }
        if let Some(more) = hook_output.additional_context() {
            self.text = Some(match self.text.take() {
                Some(text) => format!("{text}\n\n{more}"),
                None => more.to_string(),
            });
        }
        if let Some(text) = &self.text {
            let joined = OutputEvent::with_context(self.event, text.clone());
            handler.merge_output(output, handler.translate_output(&joined).to_hook_output());
        }
    }
}

/// Whether a hook's output denies the tool call. A denial is final, like exit
/// 2: otherwise a later hook's decision would overwrite it in [`merge`].
fn denies(output: &symposium::OutputEvent) -> bool {
    matches!(
        output,
        symposium::OutputEvent::PreToolUse(o) if matches!(o.decision, symposium_sdk::hook::Decision::Deny)
    )
}

/// Recursively merge two JSON objects, with `b` taking precedence over `a`.
/// Fields with null values in `b` will delete the corresponding field in `a`.
/// Fields not present in `b` will be left unchanged in `a`.
pub fn merge(a: &mut serde_json::Value, b: serde_json::Value) {
    if let serde_json::Value::Object(a) = a
        && let serde_json::Value::Object(b) = b
    {
        for (k, v) in b {
            if v.is_null() {
                a.remove(&k);
            } else {
                merge(a.entry(k).or_insert(serde_json::Value::Null), v);
            }
        }

        return;
    }

    *a = b;
}

/// Match plugin hooks against the incoming event, selecting each plugin's
/// matching hooks of one format based on priority:
/// 1. Hooks whose format matches the host agent (native fidelity).
/// 2. Symposium-format hooks (portable fallback).
/// 3. Otherwise, nothing fires for that plugin.
///
/// The resulting `ResolvedHook`s are ready to dispatch without further plugin
/// lookups.
fn dispatched_hooks_for_payload(
    plugins: &[Plugin],
    input: &symposium::InputEvent,
    host_agent: HookAgent,
    ctx: &mut crate::predicate::PredicateContext,
) -> Vec<ResolvedHook> {
    tracing::trace!(?input, "matching hooks for payload");

    let mut out = Vec::new();

    for parsed_plugin in plugins {
        // Plugin-level predicates gate every hook in the plugin. Evaluated once
        // per plugin per dispatch — keep them cheap.
        if !parsed_plugin.applies(ctx) {
            tracing::debug!(
                plugin = %parsed_plugin.manifest.name,
                "plugin predicates failed, skipping hooks"
            );
            continue;
        }

        let mut native_matches = Vec::new();
        let mut symposium_matches = Vec::new();

        for hook in &parsed_plugin.manifest.hooks {
            if hook.event != input.event() {
                continue;
            }
            if let Some(matcher) = &hook.matcher
                && !input.matches_matcher(matcher)
            {
                continue;
            }
            if hook.agent.is_some_and(|agent| agent != host_agent) {
                continue;
            }

            match hook.format.as_agent() {
                Some(agent) if agent == host_agent => {
                    native_matches.push(hook);
                }
                None => {
                    // format = "symposium"
                    symposium_matches.push(hook);
                }
                Some(_) => {
                    // Different agent format — does not fire on this agent.
                }
            }
        }

        let any_candidate = !native_matches.is_empty() || !symposium_matches.is_empty();
        let mut selected: Vec<_> = native_matches
            .into_iter()
            .filter(|hook| hook_predicates_hold(parsed_plugin, hook, input, ctx))
            .collect();
        if selected.is_empty() {
            selected = symposium_matches
                .into_iter()
                .filter(|hook| hook_predicates_hold(parsed_plugin, hook, input, ctx))
                .collect();
        }
        if selected.is_empty() {
            if !any_candidate
                && parsed_plugin
                    .manifest
                    .hooks
                    .iter()
                    .any(|h| h.event == input.event())
            {
                tracing::debug!(
                    report = %crate::report::ReportEvent::HookConsidered {
                        plugin: parsed_plugin.manifest.name.clone(),
                        hook: "(none)".into(),
                        event: format!("{:?}", input.event()),
                        selected: false,
                        format: None,
                        reason: Some("no hook matches this agent and tool".into()),
                    },
                );
            }
            continue;
        }
        for hook in selected {
            tracing::debug!(
                report = %crate::report::ReportEvent::HookConsidered {
                    plugin: parsed_plugin.manifest.name.clone(),
                    hook: hook.name.clone(),
                    event: format!("{:?}", input.event()),
                    selected: true,
                    format: Some(format!("{:?}", hook.format)),
                    reason: None,
                },
            );
            match ResolvedHook::build(parsed_plugin, hook) {
                Ok(dispatched) => out.push(dispatched),
                Err(e) => {
                    tracing::warn!(
                        plugin = %parsed_plugin.manifest.name,
                        hook = %hook.name,
                        error = %e,
                        "failed to resolve hook for dispatch"
                    );
                }
            }
        }
    }

    out
}

/// Hook-level predicates are evaluated at dispatch so they pick up live state
/// (file present, tool installed, crate present, ...).
fn hook_predicates_hold(
    plugin: &Plugin,
    hook: &crate::plugins::Hook,
    input: &symposium::InputEvent,
    ctx: &mut crate::predicate::PredicateContext,
) -> bool {
    let holds = hook.predicates.evaluate(ctx);
    if !holds {
        tracing::debug!(
            report = %crate::report::ReportEvent::HookConsidered {
                plugin: plugin.manifest.name.clone(),
                hook: hook.name.clone(),
                event: format!("{:?}", input.event()),
                selected: false,
                format: Some(format!("{:?}", hook.format)),
                reason: Some("hook predicates not satisfied".into()),
            },
        );
    }
    holds
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use crate::pm::{ANY_VERSION, PackageId};

    use super::*;

    #[test]
    fn env_safe_sanitizes_punctuation() {
        assert_eq!(env_safe("rtk"), "rtk");
        assert_eq!(env_safe("rtk-hooks"), "rtk_hooks");
        assert_eq!(env_safe("a.b-c"), "a_b_c");
        assert_eq!(env_safe("name__req_0"), "name__req_0");
    }

    #[test]
    fn build_env_sets_dir_and_name_vars() {
        // [req (rtk), command (no-source)] order — command was pushed last,
        // so PATH should put its bin dir first.
        let acquired = vec![
            AcquiredInstallation {
                name: "rtk".to_string(),
                base: Some(PathBuf::from("/cache/rtk/1.0")),
                runnable: Some(AcquiredRunnable::ResolvedExec {
                    path: PathBuf::from("/cache/rtk/1.0/bin/rtk"),
                }),
            },
            AcquiredInstallation {
                name: "no-source".to_string(),
                base: None,
                runnable: Some(AcquiredRunnable::ResolvedExec {
                    path: PathBuf::from("/usr/local/bin/tool"),
                }),
            },
        ];
        let env: std::collections::HashMap<_, _> = build_env(&acquired).into_iter().collect();
        assert_eq!(
            env.get("SYMPOSIUM_DIR_rtk").map(String::as_str),
            Some("/cache/rtk/1.0")
        );
        assert_eq!(
            env.get("SYMPOSIUM_rtk").map(String::as_str),
            Some("/cache/rtk/1.0/bin/rtk")
        );
        // No source means no _DIR, but absolute runnable path → SYMPOSIUM_<name> set.
        assert_eq!(env.get("SYMPOSIUM_DIR_no_source"), None);
        assert_eq!(
            env.get("SYMPOSIUM_no_source").map(String::as_str),
            Some("/usr/local/bin/tool")
        );
        // Command (pushed last) wins PATH lookup, so its parent comes first.
        let path = env.get("PATH").expect("PATH set");
        assert!(path.starts_with("/usr/local/bin"), "PATH = {path}");
        assert!(path.contains("/cache/rtk/1.0/bin"), "PATH = {path}");
    }

    #[test]
    fn prepend_to_path_uses_platform_separator() {
        assert!(prepend_to_path(&[]).is_none(), "empty input yields None");

        let dirs = vec!["/first".to_string(), "/second".to_string()];
        let joined = prepend_to_path(&dirs).expect("non-empty dirs yield Some");

        let sep = if cfg!(windows) { ';' } else { ':' };
        assert!(
            joined.starts_with(&format!("/first{sep}/second")),
            "prepended dirs come first, joined by the platform separator: {joined}"
        );
    }

    #[test]
    fn build_env_no_runnable_no_vars() {
        // Pure-setup installation: no runnable means no SYMPOSIUM_<name>
        // and no PATH contribution. SYMPOSIUM_DIR_<name> still gets set
        // when there's a managed base dir.
        let acquired = vec![AcquiredInstallation {
            name: "setup".to_string(),
            base: Some(PathBuf::from("/cache/setup")),
            runnable: None,
        }];
        let env: std::collections::HashMap<_, _> = build_env(&acquired).into_iter().collect();
        assert_eq!(
            env.get("SYMPOSIUM_DIR_setup").map(String::as_str),
            Some("/cache/setup")
        );
        assert!(!env.contains_key("SYMPOSIUM_setup"));
        assert!(!env.contains_key("PATH"));
    }

    #[test]
    fn build_env_global_cargo_skips_env_and_path() {
        // Global cargo: PathLookup runnable. Nothing exposed.
        let acquired = vec![AcquiredInstallation {
            name: "rg".to_string(),
            base: None,
            runnable: Some(AcquiredRunnable::GlobalExec {
                path: PathBuf::from("rg".to_string()),
            }),
        }];
        let env: std::collections::HashMap<_, _> = build_env(&acquired).into_iter().collect();
        assert!(!env.contains_key("SYMPOSIUM_DIR_rg"));
        assert!(!env.contains_key("SYMPOSIUM_rg"));
        assert!(!env.contains_key("PATH"));
    }

    #[tokio::test]
    async fn builtin_pre_tool_use_returns_empty() {
        let tmp = tempfile::tempdir().unwrap();
        let sym = Symposium::from_dir(tmp.path());
        let deps = sym.workspace(tmp.path());
        let input = symposium::InputEvent::PreToolUse(symposium::PreToolUseInput::new(
            "Bash".to_string(),
            serde_json::Value::default(),
            None,
            None,
        ));
        let (output, _, _) = dispatch_builtin(&sym, &input, &deps, None, None).await;
        assert!(output.additional_context().is_none());
    }

    #[tokio::test]
    async fn builtin_post_tool_use_returns_empty_when_dependencies_are_unchanged() {
        let tmp = tempfile::tempdir().unwrap();
        let sym = Symposium::from_dir(tmp.path());
        let deps = sym.workspace(tmp.path());
        let input = symposium::InputEvent::PostToolUse(symposium::PostToolUseInput::new(
            "Bash".to_string(),
            serde_json::json!({"command": "ls"}),
            serde_json::json!({"stdout": "file.rs"}),
            Some("test-session".to_string()),
            Some("/tmp".to_string()),
        ));
        let (output, _, _) = dispatch_builtin(&sym, &input, &deps, None, None).await;
        assert!(output.additional_context().is_none());
    }

    #[tokio::test]
    async fn builtin_user_prompt_submit_returns_empty_when_dependencies_are_unchanged() {
        let tmp = tempfile::tempdir().unwrap();
        let sym = Symposium::from_dir(tmp.path());
        let deps = sym.workspace(tmp.path());
        let input = symposium::InputEvent::UserPromptSubmit(symposium::UserPromptSubmitInput::new(
            "Use tokio for async".to_string(),
            Some("test-session".to_string()),
            Some("/tmp".to_string()),
        ));
        let (output, _, _) = dispatch_builtin(&sym, &input, &deps, None, None).await;
        assert!(output.additional_context().is_none());
    }

    fn run_script(body: &str, input: Vec<u8>, timeout: Duration) -> Option<Output> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hook.sh");
        std::fs::write(&path, body).unwrap();
        let spec = SpawnSpec::Script {
            path,
            args: vec![],
            env: vec![],
        };
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ =
                tx.send(run_with_deadline(spec, None, input, Instant::now() + timeout).unwrap());
        });
        rx.recv_timeout(timeout + Duration::from_secs(5))
            .expect("the hook returns by its deadline")
    }

    #[test]
    fn hook_that_ignores_a_large_input_and_writes_a_lot_completes() {
        let body = "i=0\nwhile [ $i -lt 4000 ]; do echo \"warning: unused variable at src/lib.rs:$i\" >&2; i=$((i+1)); done\necho done\n";
        let output = run_script(body, vec![b'x'; 300_000], Duration::from_secs(10))
            .expect("the hook finishes before its deadline");
        assert!(output.status.success());
        assert_eq!(output.stdout, b"done\n");
        assert!(output.stderr.len() > 150_000, "{}", output.stderr.len());
    }

    #[test]
    fn background_job_does_not_hold_the_hook() {
        let started = Instant::now();
        let output = run_script(
            "cat >/dev/null\nsleep 5 &\necho started\n",
            b"{}".to_vec(),
            Duration::from_secs(10),
        )
        .expect("the hook finishes before its deadline");
        assert_eq!(output.stdout, b"started\n");
        assert!(started.elapsed() < Duration::from_secs(4));
    }

    #[test]
    fn hook_past_its_deadline_is_killed() {
        let started = Instant::now();
        let output = run_script("sleep 30\n", b"{}".to_vec(), Duration::from_millis(200));
        assert!(output.is_none());
        assert!(started.elapsed() < Duration::from_secs(4));
    }

    #[cfg(unix)]
    #[test]
    fn timed_out_hook_stops_its_child_commands() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("child-ran");
        let script = format!(
            "sh -c 'sleep 0.5; echo survived > \"{}\"'\necho finished\n",
            marker.display()
        );
        assert!(run_script(&script, b"{}".to_vec(), Duration::from_millis(100)).is_none());
        std::thread::sleep(Duration::from_millis(700));
        assert!(
            !marker.exists(),
            "child mutated files after the hook timed out"
        );
    }

    #[test]
    fn symposium_output_serializes_with_additional_context() {
        let output = symposium::OutputEvent::with_context(
            HookEvent::UserPromptSubmit,
            "Load tokio guidance".to_string(),
        );
        let ctx = output.additional_context().unwrap();
        assert_eq!(ctx, "Load tokio guidance");
    }

    #[test]
    fn symposium_output_empty_has_no_context() {
        let output = symposium::OutputEvent::empty_for(HookEvent::PreToolUse);
        assert!(output.additional_context().is_none());
    }

    /// Helper: build a minimal plugin with a single PreToolUse hook backed
    /// by a no-op script installation (no `source`, just an on-disk script).
    fn plugin_with_hook(plugin_shell: Vec<&str>, hook_shell: Vec<&str>) -> crate::plugins::Plugin {
        use crate::plugins::{Hook, HookFormat, Installation, PluginManifest};

        let install = Installation {
            name: "no-op".into(),
            requirements: vec![],
            install_commands: vec![],
            source: None,
            executable: None,
            script: Some("/bin/true".into()),
            args: vec![],
        };
        let hook = Hook {
            name: "h".into(),
            event: HookEvent::PreToolUse,
            agent: None,
            matcher: None,
            requirements: vec![],
            command: "no-op".into(),
            executable: None,
            script: None,
            args: vec![],
            format: HookFormat::Symposium,
            predicates: crate::predicate::PredicateSet {
                predicates: hook_shell
                    .into_iter()
                    .map(|c| crate::predicate::Predicate::Shell(c.into()))
                    .collect(),
            },
        };
        // Plugin gate: `depends-on(*)` (always applies) plus the shell predicates.
        let plugin_predicates = std::iter::once(crate::predicate::Predicate::DependsOnWildcard)
            .chain(
                plugin_shell
                    .into_iter()
                    .map(|c| crate::predicate::Predicate::Shell(c.into())),
            )
            .collect();
        let plugin = PluginManifest {
            name: "test-plugin".into(),
            version: None,
            description: None,
            predicates: crate::predicate::PredicateSet {
                predicates: plugin_predicates,
            },
            installations: vec![install],
            hooks: vec![hook],
            skills: vec![],
            mcp_servers: vec![],
            subcommands: BTreeMap::new(),
            custom_predicates: vec![],
            chained: vec![],
            requires_use: false,
        };
        crate::plugins::Plugin {
            manifest: plugin,
            origin: crate::plugins::PluginOrigin::Registry,
            canonical: PackageId::new("test", "test-plugin", ANY_VERSION),
            agent_plugin_root: None,
            root: PathBuf::new(),
        }
    }

    fn pre_tool_use_input() -> symposium::InputEvent {
        symposium::InputEvent::PreToolUse(symposium::PreToolUseInput::new(
            "Bash".into(),
            serde_json::json!({}),
            None,
            None,
        ))
    }

    #[test]
    fn dispatch_skips_when_plugin_predicate_fails() {
        let plugin = plugin_with_hook(vec!["false"], vec![]);
        let hooks = dispatched_hooks_for_payload(
            &[plugin],
            &pre_tool_use_input(),
            HookAgent::Claude,
            &mut crate::predicate::PredicateContext::new(&[]),
        );
        assert!(hooks.is_empty(), "plugin-level false should drop all hooks");
    }

    #[test]
    fn dispatch_skips_when_hook_predicate_fails() {
        let plugin = plugin_with_hook(vec![], vec!["false"]);
        let hooks = dispatched_hooks_for_payload(
            &[plugin],
            &pre_tool_use_input(),
            HookAgent::Claude,
            &mut crate::predicate::PredicateContext::new(&[]),
        );
        assert!(hooks.is_empty(), "hook-level false should drop the hook");
    }

    #[test]
    fn dispatch_includes_when_predicates_pass() {
        let plugin = plugin_with_hook(vec!["true"], vec!["true"]);
        let hooks = dispatched_hooks_for_payload(
            &[plugin],
            &pre_tool_use_input(),
            HookAgent::Claude,
            &mut crate::predicate::PredicateContext::new(&[]),
        );
        assert_eq!(hooks.len(), 1);
    }

    #[test]
    fn dispatch_runs_every_matching_hook_of_the_selected_format() {
        let mut plugin = plugin_with_hook(vec![], vec![]);
        let portable = plugin.manifest.hooks[0].clone();
        let native = |name: &str| crate::plugins::Hook {
            name: name.into(),
            format: crate::plugins::HookFormat::Claude,
            ..portable.clone()
        };
        plugin.manifest.hooks = vec![native("check"), portable.clone(), native("log")];

        let hooks = dispatched_hooks_for_payload(
            &[plugin],
            &pre_tool_use_input(),
            HookAgent::Claude,
            &mut crate::predicate::PredicateContext::new(&[]),
        );
        let names: Vec<_> = hooks.iter().map(|h| h.hook_name.as_str()).collect();
        assert_eq!(names, ["check", "log"]);
    }

    #[test]
    fn dispatch_skips_hook_restricted_to_another_agent() {
        let mut plugin = plugin_with_hook(vec![], vec![]);
        plugin.manifest.hooks[0].agent = Some(HookAgent::Claude);
        let dispatch = |agent| {
            dispatched_hooks_for_payload(
                std::slice::from_ref(&plugin),
                &pre_tool_use_input(),
                agent,
                &mut crate::predicate::PredicateContext::new(&[]),
            )
            .len()
        };
        assert_eq!(dispatch(HookAgent::Claude), 1);
        assert_eq!(dispatch(HookAgent::Codex), 0);
    }

    #[test]
    fn dispatch_falls_back_to_portable_hook_when_native_predicates_fail() {
        use crate::plugins::HookFormat;

        let with_native_predicate = |command: &str| {
            let mut plugin = plugin_with_hook(vec![], vec![]);
            let portable = plugin.manifest.hooks[0].clone();
            let mut native = portable.clone();
            native.name = "native".into();
            native.format = HookFormat::Claude;
            native.predicates.predicates = vec![crate::predicate::Predicate::Shell(command.into())];
            plugin.manifest.hooks = vec![
                crate::plugins::Hook {
                    name: "portable-first".into(),
                    ..portable.clone()
                },
                crate::plugins::Hook {
                    name: "portable-last".into(),
                    ..portable
                },
                native,
            ];
            plugin
        };
        let selected = |plugin: crate::plugins::Plugin| {
            dispatched_hooks_for_payload(
                &[plugin],
                &pre_tool_use_input(),
                HookAgent::Claude,
                &mut crate::predicate::PredicateContext::new(&[]),
            )
            .into_iter()
            .map(|hook| hook.hook_name)
            .collect::<Vec<_>>()
        };

        assert_eq!(
            selected(with_native_predicate("false")),
            ["portable-first", "portable-last"]
        );
        assert_eq!(selected(with_native_predicate("true")), ["native"]);
    }

    /// A plugin gated on a concrete crate must not dispatch its hooks in a
    /// workspace that lacks the crate (regression: hooks used to fire for every
    /// plugin regardless of its `depends-on`).
    #[test]
    fn dispatch_respects_plugin_crate_gate() {
        // Replace the wildcard plugin gate with a concrete `depends-on(serde)`.
        let mut plugin = plugin_with_hook(vec![], vec![]);
        plugin.manifest.predicates = crate::predicate::PredicateSet {
            predicates: vec![crate::predicate::Predicate::DependsOn(
                crate::predicate::Dependency::named("serde"),
            )],
        };

        // No serde in the workspace → the hook is skipped.
        let empty = dispatched_hooks_for_payload(
            &[plugin.clone()],
            &pre_tool_use_input(),
            HookAgent::Claude,
            &mut crate::predicate::PredicateContext::new(&[]),
        );
        assert!(
            empty.is_empty(),
            "crate-gated hook should not fire without the crate"
        );

        // serde present → the hook fires.
        let deps = vec![crate::pm::PackageId::new(
            crate::pm::CARGO_PM,
            "serde",
            "1.0.0",
        )];
        let matched = dispatched_hooks_for_payload(
            &[plugin],
            &pre_tool_use_input(),
            HookAgent::Claude,
            &mut crate::predicate::PredicateContext::new(&deps),
        );
        assert_eq!(
            matched.len(),
            1,
            "crate-gated hook should fire when the crate is present"
        );
    }

    fn notice_state(sym: &Symposium, dir: &Path) -> WorkspaceState {
        WorkspaceState::load(sym, dir)
    }

    fn owe_notice(sym: &Symposium, dir: &Path) -> OwedNotice {
        WorkspaceState::update(sym, dir, |state| {
            state.owe_notice();
            state.owed_notice().unwrap()
        })
    }

    #[test]
    fn settling_an_examined_notice_leaves_a_later_change_owed() {
        let tmp = tempfile::tempdir().unwrap();
        let sym = Symposium::from_dir(tmp.path());
        let dir = tmp.path().join("project");
        std::fs::create_dir_all(&dir).unwrap();
        let deps = Arc::new(Workspace::new(
            Some(dir.clone()),
            crate::pm::PmRegistry::new(Vec::new()),
        ));
        let crate_b = PackageId::new(crate::pm::CARGO_PM, "crate-b", "0.1.0");

        let examined = owe_notice(&sym, &dir);
        let later = owe_notice(&sym, &dir);
        remember_surfaced(&sym, &deps, &[crate_b], Some(examined));
        assert_eq!(notice_state(&sym, &dir).owed_notice(), Some(later));
        settle_notice(&sym, &deps, examined);
        assert_eq!(notice_state(&sym, &dir).owed_notice(), Some(later));

        settle_notice(&sym, &deps, later);
        assert_eq!(notice_state(&sym, &dir).owed_notice(), None);
    }

    enum Listing {
        Fails,
        DepsFail,
        Partial(Vec<&'static str>),
        Complete(Vec<&'static str>),
    }

    struct FakeCargo {
        root: PathBuf,
        listing: Listing,
        inputs: Vec<PathBuf>,
        edited_while_resolving: Option<PathBuf>,
    }

    #[async_trait::async_trait]
    impl crate::pm::PackageManager for FakeCargo {
        fn name(&self) -> &str {
            crate::pm::CARGO_PM
        }

        async fn project_info(&self) -> anyhow::Result<crate::pm::ProjectInfo> {
            Ok(crate::pm::ProjectInfo {
                root: Some(self.root.clone()),
                inputs: self.inputs.clone(),
                ..Default::default()
            })
        }

        async fn list_deps(&self) -> anyhow::Result<Vec<PackageId>> {
            if let Some(input) = &self.edited_while_resolving {
                touch_later(input, 20);
            }
            if matches!(self.listing, Listing::DepsFail) {
                anyhow::bail!("the dependencies could not be listed");
            }
            Ok(Vec::new())
        }

        async fn active_plugins(
            &self,
            _deps: &[PackageId],
        ) -> anyhow::Result<crate::pm::PluginListing> {
            let plugins = |names: &[&str]| {
                names
                    .iter()
                    .map(|name| crate::pm::UnvalidatedPlugin {
                        id: PackageId::new(crate::pm::CARGO_PM, *name, "0.1.0"),
                        root: self.root.join(name),
                        manifest: Default::default(),
                        label_root: None,
                        agent_plugin: false,
                    })
                    .collect()
            };
            match &self.listing {
                Listing::Fails => anyhow::bail!("the package manager is unavailable"),
                Listing::Partial(names) => Ok(crate::pm::PluginListing {
                    plugins: plugins(names),
                    errors: vec!["a plugin could not be read".to_string()],
                }),
                Listing::DepsFail => Ok(crate::pm::PluginListing::complete(Vec::new())),
                Listing::Complete(names) => Ok(crate::pm::PluginListing::complete(plugins(names))),
            }
        }

        async fn load_plugin(
            &self,
            _id: &PackageId,
            _update: crate::UpdateLevel,
        ) -> anyhow::Result<Vec<crate::pm::UnvalidatedPlugin>> {
            Ok(Vec::new())
        }
    }

    fn fake_workspace(root: &Path, listing: Listing) -> Arc<Workspace> {
        let pm = FakeCargo {
            root: root.to_path_buf(),
            listing,
            inputs: Vec::new(),
            edited_while_resolving: None,
        };
        workspace_over(root, pm)
    }

    fn workspace_over(root: &Path, pm: FakeCargo) -> Arc<Workspace> {
        Arc::new(Workspace::new(
            Some(root.to_path_buf()),
            crate::pm::PmRegistry::new(vec![crate::pm::PmInstance::new(
                crate::pm::CARGO_PM,
                false,
                crate::pm::PluginKind::Package,
                Box::new(pm),
            )]),
        ))
    }

    fn touch_later(path: &Path, secs: u64) {
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(secs))
            .unwrap();
    }

    fn crate_with_a_skill(root: &Path, name: &str) {
        let skill = root.join(name).join("skills").join(name);
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(
            skill.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: Guidance for {name}\n---\n"),
        )
        .unwrap();
    }

    fn names(named: &[PackageId]) -> Vec<&str> {
        named.iter().map(|id| id.name.as_str()).collect()
    }

    #[tokio::test]
    async fn a_check_a_package_manager_failed_leaves_the_notice_owed() {
        for failing in [Listing::Fails, Listing::DepsFail] {
            let tmp = tempfile::tempdir().unwrap();
            let sym = Symposium::from_dir(tmp.path());
            let dir = tmp.path().join("project");
            std::fs::create_dir_all(&dir).unwrap();
            let owed = owe_notice(&sym, &dir);

            let failed = fake_workspace(&dir, failing);
            let (output, named, settles) =
                mid_session_sync_notices(&sym, &failed, HookEvent::PostToolUse, Some(owed), None)
                    .await;
            assert!(output.additional_context().is_none());
            assert!(named.is_empty() && settles.is_none());
            assert_eq!(notice_state(&sym, &dir).owed_notice(), Some(owed));

            let recovered = fake_workspace(&dir, Listing::Complete(Vec::new()));
            mid_session_sync_notices(&sym, &recovered, HookEvent::PostToolUse, Some(owed), None)
                .await;
            assert_eq!(notice_state(&sym, &dir).owed_notice(), None);
        }
    }

    #[tokio::test]
    async fn an_incomplete_check_names_what_it_found_until_it_is_received() {
        let tmp = tempfile::tempdir().unwrap();
        let sym = Symposium::from_dir(tmp.path());
        let dir = tmp.path().join("project");
        crate_with_a_skill(&dir, "crate-b");
        let owed = owe_notice(&sym, &dir);
        let incomplete = fake_workspace(&dir, Listing::Partial(vec!["crate-b"]));

        let (_, named, _) =
            mid_session_sync_notices(&sym, &incomplete, HookEvent::PostToolUse, Some(owed), None)
                .await;
        assert_eq!(names(&named), ["crate-b"]);
        assert_eq!(
            notice_state(&sym, &dir).notice_to_check(),
            Some(owed),
            "set aside before the agent received what it named"
        );

        let (_, named, settles) =
            mid_session_sync_notices(&sym, &incomplete, HookEvent::PostToolUse, Some(owed), None)
                .await;
        assert_eq!(names(&named), ["crate-b"]);
        remember_surfaced(&sym, &incomplete, &named, settles);

        let (_, named, _) =
            mid_session_sync_notices(&sym, &incomplete, HookEvent::PostToolUse, Some(owed), None)
                .await;
        assert!(named.is_empty());
        let state = notice_state(&sym, &dir);
        assert_eq!(state.notice_to_check(), None);
        assert_eq!(state.owed_notice(), Some(owed));
    }

    #[tokio::test]
    async fn an_incomplete_check_is_not_repeated_until_the_next_sync() {
        let tmp = tempfile::tempdir().unwrap();
        let sym = Symposium::from_dir(tmp.path());
        let dir = tmp.path().join("project");
        std::fs::create_dir_all(&dir).unwrap();
        let lock = dir.join("Cargo.lock");
        std::fs::write(&lock, "").unwrap();
        let recorded = crate::pm::WorkspaceInfo {
            root: dir.clone(),
            members: Vec::new(),
            inputs: vec![lock.clone()],
        };
        let sampled =
            std::collections::BTreeMap::from([(lock.clone(), crate::pm::file_mtime(&lock))]);
        WorkspaceState::update(&sym, &dir, |state| {
            state.record_sync(&recorded, &[], &sampled)
        });
        owe_notice(&sym, &dir);
        let event = || {
            workspace_over(
                &dir,
                FakeCargo {
                    root: dir.clone(),
                    listing: Listing::Partial(Vec::new()),
                    inputs: vec![lock.clone()],
                    edited_while_resolving: None,
                },
            )
        };

        let first = event();
        let (owed, synced) = run_auto_sync(&sym, &first, false).await;
        assert!(owed.is_some() && synced.is_none());
        mid_session_sync_notices(&sym, &first, HookEvent::PostToolUse, owed, None).await;

        let (owed, synced) = run_auto_sync(&sym, &event(), false).await;
        assert!(owed.is_none() && synced.is_none());
        assert!(notice_state(&sym, &dir).owed_notice().is_some());

        touch_later(&lock, 10);
        let (owed, synced) = run_auto_sync(&sym, &event(), false).await;
        assert!(owed.is_some() && synced.is_some());
    }

    #[tokio::test]
    async fn an_incomplete_listing_leaves_the_notice_owed_until_a_complete_one() {
        for (partial, then) in [
            (vec![], vec!["crate-b", "crate-x"]),
            (vec!["crate-b"], vec!["crate-x"]),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let sym = Symposium::from_dir(tmp.path());
            let dir = tmp.path().join("project");
            crate_with_a_skill(&dir, "crate-b");
            crate_with_a_skill(&dir, "crate-x");
            let owed = owe_notice(&sym, &dir);

            let incomplete = fake_workspace(&dir, Listing::Partial(partial.clone()));
            let (_, named, settles) = mid_session_sync_notices(
                &sym,
                &incomplete,
                HookEvent::PostToolUse,
                Some(owed),
                None,
            )
            .await;
            assert_eq!(names(&named), partial);
            assert_eq!(settles, None);
            remember_surfaced(&sym, &incomplete, &named, settles);
            assert_eq!(notice_state(&sym, &dir).owed_notice(), Some(owed));

            let complete = fake_workspace(&dir, Listing::Complete(vec!["crate-b", "crate-x"]));
            let (_, named, settles) =
                mid_session_sync_notices(&sym, &complete, HookEvent::PostToolUse, Some(owed), None)
                    .await;
            assert_eq!(names(&named), then);
            assert_eq!(settles, Some(owed));
            remember_surfaced(&sym, &complete, &named, settles);
            assert_eq!(notice_state(&sym, &dir).owed_notice(), None);
        }
    }

    #[tokio::test]
    async fn a_change_made_while_a_sync_resolves_leaves_the_state_stale() {
        let tmp = tempfile::tempdir().unwrap();
        let sym = Symposium::from_dir(tmp.path());
        let dir = tmp.path().join("project");
        std::fs::create_dir_all(&dir).unwrap();
        let lock = dir.join("Cargo.lock");
        std::fs::write(&lock, "").unwrap();
        let recorded = crate::pm::WorkspaceInfo {
            root: dir.clone(),
            members: Vec::new(),
            inputs: vec![lock.clone()],
        };
        WorkspaceState::update(&sym, &dir, |state| {
            state.record_sync(&recorded, &[], &Default::default())
        });
        touch_later(&lock, 10);

        let deps = workspace_over(
            &dir,
            FakeCargo {
                root: dir.clone(),
                listing: Listing::Complete(Vec::new()),
                inputs: vec![lock.clone()],
                edited_while_resolving: Some(lock.clone()),
            },
        );
        let (owed, synced) = run_auto_sync(&sym, &deps, false).await;
        assert!(synced.is_some() && owed.is_some());
        assert!(
            notice_state(&sym, &dir).fresh().is_none(),
            "a sync recorded the input as it was after an edit it never resolved"
        );
    }

    #[tokio::test]
    async fn a_first_sync_syncs_once_more_and_then_stays_fresh() {
        let tmp = tempfile::tempdir().unwrap();
        let sym = Symposium::from_dir(tmp.path());
        let dir = tmp.path().join("project");
        std::fs::create_dir_all(&dir).unwrap();
        let lock = dir.join("Cargo.lock");
        std::fs::write(&lock, "").unwrap();
        let pm = |edited_while_resolving| FakeCargo {
            root: dir.clone(),
            listing: Listing::Complete(Vec::new()),
            inputs: vec![lock.clone()],
            edited_while_resolving,
        };

        let first = workspace_over(&dir, pm(Some(lock.clone())));
        let (owed, synced) = run_auto_sync(&sym, &first, false).await;
        assert!(synced.is_some() && owed.is_none());
        assert!(
            notice_state(&sym, &dir).fresh().is_none(),
            "a first sync recorded an input time it read after resolving"
        );

        let next = workspace_over(&dir, pm(None));
        let (owed, synced) = run_auto_sync(&sym, &next, false).await;
        assert!(synced.is_some());
        assert!(notice_state(&sym, &dir).fresh().is_some());
        let (output, named, _) =
            mid_session_sync_notices(&sym, &next, HookEvent::PostToolUse, owed, None).await;
        assert!(output.additional_context().is_none() && named.is_empty());
        assert_eq!(notice_state(&sym, &dir).owed_notice(), None);
    }
}
