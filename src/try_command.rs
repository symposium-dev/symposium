use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use symposium_install::UpdateLevel;

use crate::agents::Agent;
use crate::config::{Symposium, UseEntry};
use crate::plugins::Plugin;
use crate::pm::{PackageId, PluginKind};
use crate::predicate::{Predicate, PredicateSet};
use crate::report::ReportEvent;
use crate::sync::Synced;

pub async fn try_plugin(
    sym: &mut Symposium,
    cwd: &Path,
    path: &Path,
    update: UpdateLevel,
) -> Result<()> {
    if !sym.config.defaults.user_plugins {
        bail!("`[defaults] user-plugins` is off, so a tried plugin would never load");
    }

    let dir = path
        .canonicalize()
        .with_context(|| format!("cannot read `{}`", path.display()))?;
    let plugin = load_plugin_dir(&dir)?;
    let name = plugin.manifest.name.clone();

    if !crate::skills::is_safe_dir_name(&name) {
        bail!("plugin name `{name}` cannot be used as a directory name");
    }
    let named = PackageId::any_version(USER_PLUGINS, &name);
    if sym
        .config
        .plugins
        .is_disabled(&sym.detached_managers(), &named)
        .await
    {
        bail!("`{name}` is disabled in `[plugins] disable`; remove that entry to try it");
    }

    let plugins_dir = user_plugins_dir(sym);
    let link = plugins_dir.join(&name);
    match slot(&link) {
        Slot::Free => {
            fs::create_dir_all(&plugins_dir)
                .with_context(|| format!("cannot create `{}`", plugins_dir.display()))?;
            symlink_dir(&dir, &link)
                .with_context(|| format!("cannot link `{}`", link.display()))?;
        }
        Slot::Trial(target) if target == dir => {}
        Slot::Trial(target) => bail!(
            "`{name}` is already being tried from `{}`; run `symposium plugin try --remove {name}` first",
            target.display()
        ),
        Slot::Taken => bail!(
            "`{}` already exists and is not a trial; move it to try `{name}`",
            link.display()
        ),
    }

    let entry = UseEntry::Global(name.clone());
    let mut global = sym.config.plugins.used.contains(&entry);
    if plugin.manifest.requires_use && !global {
        sym.config.plugins.used.push(entry);
        sym.save_config().context("failed to write user config")?;
        crate::state::record_trial_use(sym.config_dir(), &name);
        global = true;
    }
    crate::state::record_trial_mcp_servers(
        sym.config_dir(),
        &name,
        crate::sync::declared_mcp_servers([&plugin]),
    );

    tracing::info!(
        report = %ReportEvent::PluginTried { name: name.clone(), global },
    );
    if !global {
        report_gate(&plugin);
    }

    if let Some(synced) = sync_here(sym, cwd, update, &BTreeSet::new()).await? {
        report_loaded(sym, cwd, &plugin, &synced.skill_origins).await;
    }
    Ok(())
}

pub async fn remove_trial(
    sym: &mut Symposium,
    cwd: &Path,
    target: &Path,
    update: UpdateLevel,
) -> Result<()> {
    let plugins_dir = user_plugins_dir(sym);
    let name = trial_name(&plugins_dir, target)?;
    let link = plugins_dir.join(&name);
    let mut withdrawn = crate::sync::declared_mcp_servers(&load_plugin_dir(&link));

    remove_symlink_dir(&link).with_context(|| format!("cannot remove `{}`", link.display()))?;
    let _ = fs::remove_dir(&plugins_dir);

    if crate::state::trial_uses(sym.config_dir()).contains(&name) {
        let entry = UseEntry::Global(name.clone());
        sym.config.plugins.used.retain(|used| *used != entry);
        sym.save_config().context("failed to write user config")?;
        crate::state::forget_trial_use(sym.config_dir(), &name);
    }
    withdrawn.extend(crate::state::take_trial_mcp_servers(
        sym.config_dir(),
        &name,
    ));

    tracing::info!(report = %ReportEvent::PluginTrialRemoved { name });

    sync_here(sym, cwd, update, &withdrawn).await.map(|_| ())
}

async fn sync_here(
    sym: &Symposium,
    cwd: &Path,
    update: UpdateLevel,
    withdrawn_mcp_servers: &BTreeSet<String>,
) -> Result<Option<Synced>> {
    let workspace = sym.workspace(cwd);
    if workspace.root().await.is_some() {
        return crate::sync::sync_disabling(sym, &workspace, update, withdrawn_mcp_servers)
            .await
            .map(Some);
    }
    crate::sync::sync_user_plugins(sym, &workspace, update, withdrawn_mcp_servers).await?;
    Ok(None)
}

const LISTING_TIMEOUT: Duration = Duration::from_secs(60);

const USER_PLUGINS: &str = "user-plugins";

fn listing(agent: Agent) -> Option<(&'static str, &'static [&'static str])> {
    match agent {
        Agent::Codex => Some(("codex", &["debug", "prompt-input", "hi"])),
        Agent::Copilot => Some(("copilot", &["skill", "list", "--json"])),
        Agent::Goose => Some(("goose", &["skills", "list"])),
        Agent::OpenCode => Some(("opencode", &["debug", "skill"])),
        Agent::Claude | Agent::Antigravity | Agent::Kiro => None,
    }
}

fn listed(agent: Agent, stdout: &str, plugin: &str, skill: &str) -> bool {
    let json_names = |items: Vec<serde_json::Value>| {
        items
            .iter()
            .any(|item| item["name"].as_str() == Some(skill))
    };
    match agent {
        Agent::Copilot | Agent::OpenCode => serde_json::from_str(stdout)
            .map(json_names)
            .unwrap_or(false),
        Agent::Codex => {
            let entries = [format!("- {skill}: "), format!("- {plugin}:{skill}: ")];
            serde_json::from_str::<Vec<serde_json::Value>>(stdout)
                .unwrap_or_default()
                .iter()
                .flat_map(|item| item["content"].as_array().cloned().unwrap_or_default())
                .filter_map(|content| content["text"].as_str().map(str::to_string))
                .any(|text| {
                    text.lines()
                        .any(|line| entries.iter().any(|entry| line.starts_with(entry)))
                })
        }
        Agent::Goose => stdout
            .lines()
            .any(|line| line.split('|').next().map(str::trim) == Some(skill)),
        Agent::Claude | Agent::Antigravity | Agent::Kiro => false,
    }
}

async fn run_listing(
    sym: &Symposium,
    cwd: &Path,
    program: &str,
    args: &[&str],
) -> std::io::Result<std::process::Output> {
    let mut cmd = sym.agent_command(program);
    cmd.args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .kill_on_drop(true);
    tokio::time::timeout(LISTING_TIMEOUT, cmd.output())
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "timed out"))?
}

async fn report_loaded(sym: &Symposium, cwd: &Path, plugin: &Plugin, installed: &BTreeSet<String>) {
    let name = &plugin.manifest.name;
    let on_disk = crate::skills::skills_on_disk(sym, std::slice::from_ref(plugin));
    if on_disk.is_empty() {
        return;
    }
    let mut skills: Vec<String> = on_disk
        .into_iter()
        .filter(|(_, origin_hash)| installed.contains(origin_hash))
        .map(|(skill, _)| skill)
        .collect();
    skills.sort();
    skills.dedup();
    if skills.is_empty() {
        warn(format!(
            "no skill of `{name}` applies in this workspace, so none is installed here"
        ));
        return;
    }
    let installed_as = crate::compile::normalize_name(name).unwrap_or_default();
    for entry in &sym.config.agents {
        let Ok(agent) = Agent::from_config_name(&entry.name) else {
            continue;
        };
        let agent_name = agent.display_name();
        let Some((program, args)) = listing(agent) else {
            not_checked(
                agent_name,
                "no listing command; start a new session here and run `/skills`".into(),
            );
            continue;
        };
        let command = format!("{program} {}", args.join(" "));
        match run_listing(sym, cwd, program, args).await {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                not_checked(agent_name, format!("`{program}` is not on PATH"));
            }
            Err(e) => warn(format!("{agent_name}: `{command}` failed: {e}")),
            Ok(output) if !output.status.success() => {
                warn(format!(
                    "{agent_name}: `{command}` exited with {}",
                    output.status
                ));
            }
            Ok(output) => {
                let stdout = String::from_utf8_lossy(&output.stdout);
                let missing: Vec<&str> = skills
                    .iter()
                    .filter(|skill| !listed(agent, &stdout, &installed_as, skill))
                    .map(String::as_str)
                    .collect();
                if missing.is_empty() {
                    tracing::info!(report = %ReportEvent::AgentListed {
                        agent: agent_name.to_string(),
                        skills: skills.clone(),
                    });
                } else {
                    warn(format!(
                        "{agent_name} does not list {} (checked with `{command}`)",
                        missing.join(", ")
                    ));
                }
            }
        }
    }
}

fn info(message: String) {
    tracing::info!(report = %ReportEvent::Info { message });
}

fn not_checked(agent: &str, reason: String) {
    tracing::info!(report = %ReportEvent::AgentNotChecked {
        agent: agent.to_string(),
        reason,
    });
}

fn warn(message: String) {
    tracing::info!(report = %ReportEvent::Warning { message });
}

fn load_plugin_dir(dir: &Path) -> Result<Plugin> {
    let unvalidated = crate::plugins::entry_plugin(dir, Path::new(""), USER_PLUGINS)
        .with_context(|| format!("no Symposium.toml or SKILL.md in `{}`", dir.display()))??;
    crate::plugins::validate_plugin(unvalidated, PluginKind::Registry)
        .with_context(|| format!("run `symposium plugin validate` on `{}`", dir.display()))
}

fn report_gate(plugin: &Plugin) {
    let name = &plugin.manifest.name;
    if let Some(deps) = dependency_alternatives(&plugin.manifest.predicates) {
        info(format!(
            "`{name}` activates only in workspaces that depend on {deps}, as it does for its users"
        ));
    } else {
        info(format!(
            "`{name}` activates only where its predicates hold, as it does for its users"
        ));
    }
}

/// Only say "depends on X or Y" if either dependency is sufficient.
fn dependency_alternatives(gates: &PredicateSet) -> Option<String> {
    let choices = match gates.predicates.as_slice() {
        [Predicate::Any(choices)] => choices.as_slice(),
        [one] => std::slice::from_ref(one),
        _ => return None,
    };
    let mut deps = BTreeSet::new();
    for choice in choices {
        let Predicate::DependsOn(dep) = choice else {
            return None;
        };
        deps.insert(format!("`{dep}`"));
    }
    Some(deps.into_iter().collect::<Vec<_>>().join(" or "))
}

fn user_plugins_dir(sym: &Symposium) -> PathBuf {
    sym.config_dir().join("plugins")
}

fn trial_name(plugins_dir: &Path, target: &Path) -> Result<String> {
    if let Ok(dir) = target.canonicalize()
        && dir.is_dir()
    {
        let entries = fs::read_dir(plugins_dir).into_iter().flatten().flatten();
        for entry in entries {
            if matches!(slot(&entry.path()), Slot::Trial(t) if t == dir) {
                return Ok(entry.file_name().to_string_lossy().into_owned());
            }
        }
        bail!("`{}` is not being tried", target.display());
    }

    let Some(name) = target.file_name().and_then(|n| n.to_str()) else {
        bail!("`{}` is not being tried", target.display());
    };
    match slot(&plugins_dir.join(name)) {
        Slot::Trial(_) => Ok(name.to_string()),
        Slot::Free => bail!("`{name}` is not being tried"),
        Slot::Taken => bail!("`{name}` is a user plugin, not a trial; it was left alone"),
    }
}

enum Slot {
    Free,
    Trial(PathBuf),
    Taken,
}

fn slot(link: &Path) -> Slot {
    match fs::symlink_metadata(link) {
        Err(_) => Slot::Free,
        Ok(meta) if meta.file_type().is_symlink() => {
            fs::read_link(link).map_or(Slot::Taken, Slot::Trial)
        }
        Ok(_) => Slot::Taken,
    }
}

#[cfg(unix)]
fn symlink_dir(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
fn symlink_dir(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_dir(target, link)
}

#[cfg(unix)]
fn remove_symlink_dir(link: &Path) -> std::io::Result<()> {
    fs::remove_file(link)
}

#[cfg(windows)]
fn remove_symlink_dir(link: &Path) -> std::io::Result<()> {
    fs::remove_dir(link)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A negated dependency can prevent activation. A conjunction can
    /// require more than one match. Neither describes a list of alternatives.
    #[test]
    fn try_only_lists_dependencies_that_can_activate_the_plugin_on_their_own() {
        for gate in [
            "not(depends-on(pypi:widget>=2))",
            "all(depends-on(serde), depends-on(tokio))",
            "any(depends-on(serde), not(depends-on(tokio)))",
            "depends-on(serde), env(CI)",
        ] {
            let predicates = PredicateSet::parse(gate).unwrap();
            assert_eq!(dependency_alternatives(&predicates), None, "{gate}");
        }
    }

    #[test]
    fn listed_reads_each_agent_listing() {
        let codex = r#"[{"content":[{"text":"<skills_instructions>\n### Available skills\n- kit-guidance: Guidance (file: r0/kit-guidance/SKILL.md)\n- kit:kit-extras: Extras (file: r1/kit/0.0.0/skills/kit-extras/SKILL.md)\n- other-kit:foreign: x\n- other: x"}]}]"#;
        let copilot = r#"[{"name":"kit-guidance","source":"project","path":"/w/.agents/skills/kit-guidance"}]"#;
        let goose =
            "Name         | Description\nkit-guidance | Guidance...  \nweb-search   | Search";
        let opencode =
            r#"[{"name":"kit-guidance","location":"/w/.agents/skills/kit-guidance/SKILL.md"}]"#;
        let cases = [
            (Agent::Codex, codex, "kit-guidance", true),
            (Agent::Codex, codex, "kit-extras", true),
            (Agent::Codex, codex, "kit", false),
            (Agent::Codex, codex, "extras", false),
            (Agent::Codex, codex, "foreign", false),
            (Agent::Codex, "not json", "kit-guidance", false),
            (Agent::Copilot, copilot, "kit-guidance", true),
            (Agent::Copilot, copilot, "kit", false),
            (Agent::Goose, goose, "kit-guidance", true),
            (Agent::Goose, goose, "Name", true),
            (Agent::Goose, goose, "guidance", false),
            (Agent::OpenCode, opencode, "kit-guidance", true),
            (Agent::OpenCode, "[]", "kit-guidance", false),
            (Agent::Claude, copilot, "kit-guidance", false),
        ];
        for (agent, stdout, skill, expected) in cases {
            assert_eq!(
                listed(agent, stdout, "kit", skill),
                expected,
                "{agent:?} {skill}"
            );
        }
    }
}
