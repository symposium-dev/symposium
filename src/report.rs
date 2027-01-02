//! Structured report layer.
//!
//! Emits user-facing events during `symposium` commands as tracing events
//! carrying a single `report` field whose value is a serialized
//! `ReportEvent`. A custom tracing layer picks these up and either
//! pretty-prints them (`--verbose`) or accumulates JSON (`--json`).

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tracing::field::{Field, Visit};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::Context;

/// The output mode for the report layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportMode {
    /// Pretty-print info-level events to stdout as they arrive.
    Normal,
    Quiet,
    /// Pretty-print all events (info + debug) to stderr as they arrive.
    Verbose,
    /// Accumulate events, emit as a JSON array at the end.
    Json,
}

/// The outcome of `cargo agents plugin digest`: a digest, or the reason the
/// payload has none. Exactly one, by construction.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DigestOutcome {
    /// The payload digest (`sha256:<hex>` in JSON).
    Digest(symposium_sdk::audits::Digest),
    /// Why there is no digest.
    Ineligible(String),
}

/// A structured event emitted during command execution.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ReportEvent {
    /// A plugin was considered and either matched or was skipped.
    PluginConsidered {
        plugin: String,
        matched: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },

    /// A skill group within a plugin was considered.
    SkillGroupConsidered {
        plugin: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        group_crates: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        source: Option<String>,
        matched: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        skills_found: Option<usize>,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },

    /// A directory was searched for SKILL.md files.
    SkillSourceSearched {
        plugin: String,
        source: String,
        path: String,
        skills_found: usize,
    },

    /// An individual skill was evaluated.
    SkillConsidered {
        skill: String,
        plugin: String,
        matched: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },

    /// A skill was installed to an agent's directory.
    SkillInstalled {
        skill: String,
        agent: String,
        dest: String,
    },

    PluginInstalled {
        plugin: String,
        agent: String,
        dest: String,
    },

    InstallationStarted {
        plugin: String,
        installation: String,
    },

    InstallationInstalled {
        plugin: String,
        installation: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        built_from_source: Option<symposium_install::SourceBuild>,
    },

    InstallationFailed {
        plugin: String,
        installation: String,
        error: String,
    },

    /// A stale skill directory was removed.
    SkillRemoved { path: String },

    /// A hook was registered for an agent.
    HookRegistered { agent: String, hook: String },

    /// An MCP server was registered for an agent.
    McpServerRegistered { agent: String, server: String },

    /// Informational message.
    Info { message: String },

    /// The heading a group of `symposium search` hits is printed under.
    SearchOrigin { origin: String },

    /// A non-fatal warning.
    Warning { message: String },

    /// `plugin sync` fetched a source.
    RegistrySynced { name: String },

    /// `plugin sync` could not fetch a source.
    RegistrySyncFailed { name: String, error: String },

    /// An agent lists every skill `plugin try` installed.
    AgentListed { agent: String, skills: Vec<String> },

    /// An agent `plugin try` could not ask what it lists, and why.
    AgentNotChecked { agent: String, reason: String },

    // ── Hook dispatch events ─────────────────────────────────────────
    /// A plugin hook was considered for dispatch.
    HookConsidered {
        plugin: String,
        hook: String,
        event: String,
        selected: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        format: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },

    /// A plugin hook was dispatched (process spawned).
    HookDispatched {
        plugin: String,
        hook: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },

    // ── Plugin validate/list events ──────────────────────────────────
    /// A plugin or skill was validated.
    Validated {
        path: String,
        item_kind: String,
        valid: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        warning: Option<String>,
    },

    // ── Enablement events (`search` / `use` / `status`) ──────────────
    /// One `symposium search` hit.
    SearchMatch {
        /// The instance the hit came from: a configured registry's name, a
        /// package-manager transport, or `(workspace)`.
        origin: String,
        name: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        version: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        format: Option<String>,
    },

    /// A `[plugins] use` entry was recorded by `symposium use`.
    PluginEnabled {
        name: String,
        global: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        worktrees: bool,
    },

    /// A `[plugins] use` entry was dropped by `symposium use --remove`.
    PluginRemoved {
        name: String,
        global: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        worktrees: bool,
    },

    /// A local plugin was linked by `cargo agents plugin try`.
    PluginTried { name: String, global: bool },

    /// A trial was discarded by `cargo agents plugin try --remove`.
    PluginTrialRemoved { name: String },

    /// One line of the `symposium status` enablement report.
    PluginStatus {
        name: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        version: Option<String>,
        /// Why the entry is in the state it is: its enablement root, or the
        /// reason it will not load (for `revoked`, who revoked it and why).
        root: String,
        /// `active`, `dormant`, `candidate`, `declined`, or `revoked`.
        state: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        format: Option<String>,
        /// For a dependency plugin, what the audits say about it, in the
        /// consent prompt's words: ``audited by registry `<name>` ``,
        /// `not audited`, or `not audited: <why>`. Never a revocation, which
        /// is the `root` of a `revoked` line and absent from a `declined` one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        audit: Option<String>,
    },

    /// The result of `cargo agents plugin digest`.
    PayloadDigest {
        /// What was asked about: a directory or a crate name.
        target: String,
        /// The crate and version, when the target was a crate.
        #[serde(skip_serializing_if = "Option::is_none")]
        krate: Option<String>,
        /// Either the payload digest or why there is none. Flattened, so the
        /// JSON keys are `digest` or `ineligible`.
        #[serde(flatten)]
        outcome: DigestOutcome,
    },

    /// A provider was listed with its plugins.
    ProviderListed {
        name: String,
        source_type: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        url: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        path: Option<String>,
        plugins: Vec<String>,
    },
}

impl std::fmt::Display for ReportEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&serde_json::to_string(self).unwrap())
    }
}

fn use_scope(global: bool, worktrees: bool) -> &'static str {
    match (global, worktrees) {
        (true, _) => "every workspace",
        (false, true) => "this workspace in every git worktree of its repository",
        (false, false) => "this workspace",
    }
}

impl ReportEvent {
    /// Whether the human form goes to stderr even in normal mode: output a
    /// script must not capture as a result. `plugin digest` prints a bare
    /// digest on stdout so `$(cargo agents plugin digest ..)` works, so its
    /// "no digest" explanation must not land there in the digest's place.
    fn human_to_stderr(&self) -> bool {
        matches!(
            self,
            Self::PayloadDigest {
                outcome: DigestOutcome::Ineligible(_),
                ..
            } | Self::RegistrySyncFailed { .. }
                | Self::InstallationFailed { .. }
        )
    }

    fn is_result(&self) -> bool {
        match self {
            Self::Validated { .. }
            | Self::SearchOrigin { .. }
            | Self::SearchMatch { .. }
            | Self::PluginStatus { .. }
            | Self::PayloadDigest { .. }
            | Self::ProviderListed { .. }
            | Self::RegistrySynced { .. }
            | Self::RegistrySyncFailed { .. }
            | Self::AgentListed { .. }
            | Self::AgentNotChecked { .. }
            | Self::InstallationFailed { .. } => true,
            Self::PluginConsidered { .. }
            | Self::SkillGroupConsidered { .. }
            | Self::SkillSourceSearched { .. }
            | Self::SkillConsidered { .. }
            | Self::SkillInstalled { .. }
            | Self::PluginInstalled { .. }
            | Self::SkillRemoved { .. }
            | Self::HookRegistered { .. }
            | Self::McpServerRegistered { .. }
            | Self::Info { .. }
            | Self::Warning { .. }
            | Self::HookConsidered { .. }
            | Self::HookDispatched { .. }
            | Self::PluginEnabled { .. }
            | Self::PluginRemoved { .. }
            | Self::PluginTried { .. }
            | Self::PluginTrialRemoved { .. }
            | Self::InstallationStarted { .. }
            | Self::InstallationInstalled { .. } => false,
        }
    }

    pub fn format_human(&self) -> String {
        match self {
            Self::PluginConsidered {
                plugin,
                matched,
                reason,
            } => {
                if *matched {
                    format!("  plugin {plugin}: matched")
                } else {
                    let r = reason.as_deref().unwrap_or("predicates not satisfied");
                    format!("  plugin {plugin}: skipped ({r})")
                }
            }
            Self::SkillGroupConsidered {
                plugin,
                group_crates,
                source,
                matched,
                skills_found,
                reason,
            } => {
                let crates_str = group_crates.as_deref().unwrap_or("*");
                let source_str = source.as_deref().unwrap_or("unknown");
                if *matched {
                    let count = skills_found.unwrap_or(0);
                    format!(
                        "    group [{crates_str}] in {plugin}: matched, source={source_str}, {count} skill(s) found"
                    )
                } else {
                    let r = reason.as_deref().unwrap_or("predicates not satisfied");
                    format!("    group [{crates_str}] in {plugin}: skipped ({r})")
                }
            }
            Self::SkillSourceSearched {
                plugin,
                source,
                path,
                skills_found,
            } => {
                format!("      searched {source} ({plugin}): {path} → {skills_found} skill(s)")
            }
            Self::SkillConsidered {
                skill,
                plugin,
                matched,
                reason,
            } => {
                if *matched {
                    format!("      skill {skill} ({plugin}): included")
                } else {
                    let r = reason.as_deref().unwrap_or("predicates not satisfied");
                    format!("      skill {skill} ({plugin}): skipped ({r})")
                }
            }
            Self::SkillInstalled { skill, agent, dest } => {
                format!("✅ installed skill {skill} for {agent} → {dest}")
            }
            Self::PluginInstalled {
                plugin,
                agent,
                dest,
            } => format!("✅ installed plugin {plugin} for {agent} → {dest}"),
            Self::InstallationStarted {
                plugin,
                installation,
            } => format!(
                "installing {installation} for the hooks of plugin {plugin}; without a prebuilt binary it is built from source, which can take minutes"
            ),
            Self::InstallationInstalled {
                plugin,
                installation,
                built_from_source,
            } => {
                let installed =
                    format!("installed {installation} for the hooks of plugin {plugin}");
                match built_from_source {
                    None => installed,
                    Some(symposium_install::SourceBuild::BinstallMissing) => format!(
                        "{installed}, built from source because cargo-binstall is not installed; \
                         after `cargo install cargo-binstall` plugins that publish prebuilt \
                         binaries install in seconds"
                    ),
                    Some(symposium_install::SourceBuild::NoPrebuiltBinary) => format!(
                        "{installed}, built from source because cargo binstall found no \
                         prebuilt binary for this platform"
                    ),
                    Some(symposium_install::SourceBuild::BinstallFailed) => {
                        format!("{installed}, built from source because cargo binstall failed")
                    }
                    Some(_) => format!("{installed}, built from source"),
                }
            }
            Self::InstallationFailed {
                plugin,
                installation,
                error,
            } => format!(
                "could not install {installation} for the hooks of plugin {plugin}: {error}"
            ),
            Self::SkillRemoved { path } => {
                format!("➖ removed {path}")
            }
            Self::HookRegistered { agent, hook } => {
                format!("🟢 {hook}: hooks registered for {agent}")
            }
            Self::McpServerRegistered { agent, server } => {
                format!("✅ registered MCP server {server} for {agent}")
            }
            Self::Info { message } => {
                format!("ℹ️  {message}")
            }
            Self::SearchOrigin { origin } => format!("ℹ️  from {origin}:"),
            Self::Warning { message } => {
                format!("⚠️  {message}")
            }
            Self::RegistrySynced { name } => format!("Synced: {name}"),
            Self::RegistrySyncFailed { name, error } => format!("Sync failed for {name}: {error}"),
            Self::AgentListed { agent, skills } => format!("{agent} lists {}", skills.join(", ")),
            Self::AgentNotChecked { agent, reason } => format!("{agent} not checked: {reason}"),

            Self::HookConsidered {
                plugin,
                hook,
                event,
                selected,
                format,
                reason,
            } => {
                let fmt = format.as_deref().unwrap_or("symposium");
                if *selected {
                    format!("  hook {hook} ({plugin}): selected for {event} [format={fmt}]")
                } else {
                    let r = reason.as_deref().unwrap_or("not matched");
                    format!("  hook {hook} ({plugin}): skipped for {event} ({r})")
                }
            }
            Self::HookDispatched {
                plugin,
                hook,
                exit_code,
                error,
            } => {
                if let Some(err) = error {
                    format!("  hook {hook} ({plugin}): error — {err}")
                } else {
                    let code = exit_code.unwrap_or(0);
                    format!("  hook {hook} ({plugin}): exited {code}")
                }
            }

            Self::Validated {
                path,
                item_kind,
                valid,
                error,
                warning,
            } => {
                if *valid {
                    if let Some(w) = warning {
                        format!("  ⚠️  {path} ({item_kind}): {w}")
                    } else {
                        format!("  ✅ {path} ({item_kind})")
                    }
                } else {
                    let e = error.as_deref().unwrap_or("unknown error");
                    format!("  ✗ {path} ({item_kind}): {e}")
                }
            }
            // The origin is carried for the JSON form; the human form is
            // printed under a per-origin heading, so repeating it would be
            // noise.
            Self::SearchMatch {
                origin: _,
                name,
                version,
                description,
                format,
            } => {
                let mut line = format!("  {name}");
                if let Some(v) = version {
                    line.push_str(&format!(" {v}"));
                }
                if let Some(f) = format {
                    line.push_str(&format!(" ({f})"));
                }
                if let Some(d) = description {
                    line.push_str(&format!("\n      {d}"));
                }
                line
            }
            Self::PluginEnabled {
                name,
                global,
                worktrees,
            } => {
                let scope = use_scope(*global, *worktrees);
                format!("✅ enabled {name} for {scope}")
            }
            Self::PluginRemoved {
                name,
                global,
                worktrees,
            } => {
                let scope = use_scope(*global, *worktrees);
                format!("➖ removed the {name} enablement for {scope}")
            }
            Self::PluginTried { name, global } => {
                let scope = if *global { " in every workspace" } else { "" };
                format!("trying {name}{scope}; edits reach your agents on the next sync")
            }
            Self::PluginTrialRemoved { name } => format!("stopped trying {name}"),
            // A bare digest on success, so `$(cargo agents plugin digest ..)`
            // is usable in scripts. The failure goes to stderr
            // (`human_to_stderr`).
            Self::PayloadDigest {
                target, outcome, ..
            } => match outcome {
                DigestOutcome::Digest(digest) => digest.to_string(),
                DigestOutcome::Ineligible(why) => {
                    format!("no payload digest for {target}: {why}")
                }
            },
            Self::PluginStatus {
                name,
                version,
                root,
                state,
                format,
                audit,
            } => {
                let marker = match state.as_str() {
                    "active" => "✅",
                    "dormant" => "💤",
                    "candidate" => "❓",
                    "revoked" => "⛔",
                    _ => "➖",
                };
                let version = version
                    .as_deref()
                    .map(|v| format!(" {v}"))
                    .unwrap_or_default();
                let version = match format {
                    Some(label) => format!("{version} ({label})"),
                    None => version,
                };
                let audit = audit
                    .as_deref()
                    .map(|audit| format!(" — {audit}"))
                    .unwrap_or_default();
                format!("{marker} {name}{version} — {root}{audit}")
            }

            Self::ProviderListed {
                name,
                source_type,
                url,
                path,
                plugins,
            } => {
                let location = url.as_deref().or(path.as_deref()).unwrap_or("(local)");
                let mut lines = format!("Provider: {name}\n  Type: {source_type}\n  {location}");
                if plugins.is_empty() {
                    lines.push_str("\n  (no plugins)");
                } else {
                    for p in plugins {
                        lines.push_str(&format!("\n  - {p}"));
                    }
                }
                lines
            }
        }
    }
}

/// Handle returned when creating a report layer, allowing the caller
/// to drain accumulated JSON after the operation completes.
#[derive(Clone)]
pub struct ReportHandle {
    buffer: Arc<Mutex<Vec<serde_json::Value>>>,
}

impl ReportHandle {
    /// Drain accumulated JSON events. Only meaningful in `Json` mode.
    pub fn drain(&self) -> Vec<serde_json::Value> {
        std::mem::take(&mut *self.buffer.lock().unwrap())
    }
}

/// Tracing layer that captures events with a `report` field.
pub struct ReportLayer {
    mode: ReportMode,
    buffer: Arc<Mutex<Vec<serde_json::Value>>>,
    max_level: tracing::Level,
    warned: Mutex<HashSet<String>>,
}

impl ReportLayer {
    pub fn new(mode: ReportMode, max_level: tracing::Level) -> (Self, ReportHandle) {
        let buffer = Arc::new(Mutex::new(Vec::new()));
        let handle = ReportHandle {
            buffer: buffer.clone(),
        };
        (
            Self {
                mode,
                buffer,
                max_level,
                warned: Mutex::default(),
            },
            handle,
        )
    }
}

struct ReportVisitor {
    report_json: Option<String>,
}

impl Visit for ReportVisitor {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "report" {
            self.report_json = Some(value.to_string());
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "report" {
            self.report_json = Some(format!("{value:?}"));
        }
    }
}

impl<S> Layer<S> for ReportLayer
where
    S: tracing::Subscriber,
{
    fn on_event(&self, event: &tracing::Event<'_>, _ctx: Context<'_, S>) {
        if event.metadata().level() > &self.max_level {
            return;
        }

        let mut visitor = ReportVisitor { report_json: None };
        event.record(&mut visitor);

        let Some(json_str) = visitor.report_json else {
            return;
        };
        if matches!(
            serde_json::from_str(&json_str),
            Ok(ReportEvent::Warning { .. })
        ) && !self.warned.lock().unwrap().insert(json_str.clone())
        {
            return;
        }

        match self.mode {
            ReportMode::Normal | ReportMode::Quiet => {
                if let Ok(evt) = serde_json::from_str::<ReportEvent>(&json_str) {
                    let quiet = self.mode == ReportMode::Quiet;
                    let warning = matches!(evt, ReportEvent::Warning { .. });
                    if quiet && !warning && !evt.is_result() {
                        return;
                    }
                    if evt.human_to_stderr() || (quiet && warning) {
                        eprintln!("{}", evt.format_human());
                    } else {
                        println!("{}", evt.format_human());
                    }
                }
            }
            ReportMode::Verbose => {
                if let Ok(evt) = serde_json::from_str::<ReportEvent>(&json_str) {
                    eprintln!("{}", evt.format_human());
                }
            }
            ReportMode::Json => {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&json_str) {
                    self.buffer.lock().unwrap().push(val);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quiet_keeps_search_headings_and_drops_progress() {
        assert!(
            ReportEvent::SearchOrigin {
                origin: "user-plugins".into()
            }
            .is_result()
        );
        assert!(
            !ReportEvent::Info {
                message: "scanning 0 workspace dependencies".into()
            }
            .is_result()
        );
    }

    #[test]
    fn quiet_keeps_why_plugin_try_did_not_check_an_agent() {
        let event = ReportEvent::AgentNotChecked {
            agent: "Codex CLI".into(),
            reason: "`codex` is not on PATH".into(),
        };
        assert!(event.is_result());
        assert_eq!(
            event.format_human(),
            "Codex CLI not checked: `codex` is not on PATH"
        );
    }

    #[test]
    fn quiet_keeps_a_failed_installation_on_stderr_and_drops_the_others() {
        let plugin = || "helper-kit".to_string();
        let installation = || "helper".to_string();
        let failed = ReportEvent::InstallationFailed {
            plugin: plugin(),
            installation: installation(),
            error: "cargo install failed".into(),
        };
        assert!(failed.is_result());
        assert!(failed.human_to_stderr());

        let started = ReportEvent::InstallationStarted {
            plugin: plugin(),
            installation: installation(),
        };
        let installed = ReportEvent::InstallationInstalled {
            plugin: plugin(),
            installation: installation(),
            built_from_source: None,
        };
        assert!(!started.is_result());
        assert!(!installed.is_result());
    }

    /// Only a digest goes to stdout from `plugin digest`; the reason there is
    /// none goes to stderr, so a script capturing stdout gets nothing.
    #[test]
    fn only_the_digest_itself_goes_to_stdout() {
        let event = |outcome| ReportEvent::PayloadDigest {
            target: "x".into(),
            krate: None,
            outcome,
        };
        let digest = symposium_sdk::audits::Digest::from_bytes([0; 32]);
        assert!(!event(DigestOutcome::Digest(digest)).human_to_stderr());
        assert!(event(DigestOutcome::Ineligible("why".into())).human_to_stderr());
    }

    #[test]
    fn plugin_and_skill_install_lines_read_alike() {
        let skill = ReportEvent::SkillInstalled {
            skill: "widget".into(),
            agent: "claude".into(),
            dest: "/dest".into(),
        };
        let plugin = ReportEvent::PluginInstalled {
            plugin: "widget".into(),
            agent: "claude".into(),
            dest: "/dest".into(),
        };
        assert_eq!(
            skill.format_human(),
            "✅ installed skill widget for claude → /dest"
        );
        assert_eq!(
            plugin.format_human(),
            "✅ installed plugin widget for claude → /dest"
        );
    }

    /// A status line ends with the audit answer, in the consent prompt's
    /// words, and has no audit part when none was looked up.
    #[test]
    fn a_status_line_ends_with_the_audit_answer() {
        let line = |audit: Option<&str>| {
            ReportEvent::PluginStatus {
                name: "widget-lib".into(),
                version: Some("0.3.1".into()),
                root: "found via dependency `widget-lib`, awaiting consent (`cargo agents use widget-lib`)".into(),
                state: "candidate".into(),
                format: None,
                audit: audit.map(str::to_string),
            }
            .format_human()
        };
        assert_eq!(
            line(Some("not audited")),
            "❓ widget-lib 0.3.1 — found via dependency `widget-lib`, awaiting consent (`cargo agents use widget-lib`) — not audited"
        );
        assert_eq!(
            line(None),
            "❓ widget-lib 0.3.1 — found via dependency `widget-lib`, awaiting consent (`cargo agents use widget-lib`)"
        );
    }
}
