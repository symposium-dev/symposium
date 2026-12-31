use serde::{Deserialize, Serialize};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tracing::Level;

use crate::pm::PackageId;
use crate::repository::RepoPath;

/// Workspace plugins have no configured PM. Keep their identity outside
/// the PM identifier syntax so that a registry called `local` still works.
pub(crate) const WORKSPACE_PM: &str = "(workspace)";

// ---------------------------------------------------------------------------
// User configuration (~/.symposium/config.toml)
// ---------------------------------------------------------------------------

/// Auto-update behavior for the symposium binary.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum AutoUpdate {
    /// Never check for or install updates.
    Off,
    /// Print a warning when a newer version is available.
    Warn,
    /// Automatically install updates and re-exec into the new version.
    #[default]
    On,
}

impl AutoUpdate {
    fn is_default(&self) -> bool {
        matches!(self, AutoUpdate::On)
    }
}

impl std::fmt::Display for AutoUpdate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AutoUpdate::Off => write!(f, "off"),
            AutoUpdate::Warn => write!(f, "warn"),
            AutoUpdate::On => write!(f, "on"),
        }
    }
}

/// Where agent hooks are installed.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum HookScope {
    /// Install hooks in the user's home directory (e.g., `~/.claude/settings.json`).
    #[default]
    Global,
    /// Install hooks in the project directory (e.g., `<project>/.claude/settings.json`).
    Project,
}

impl HookScope {
    fn is_default(&self) -> bool {
        matches!(self, HookScope::Global)
    }
}

#[derive(Debug, Serialize, Clone)]
pub struct Config {
    /// Automatically run `sync` when hooks are invoked.
    #[serde(default = "default_true", rename = "auto-sync")]
    pub auto_sync: bool,

    /// Propagate user-authored skills from `.agents/skills/` to each
    /// configured agent's skill directory (e.g. `.claude/skills/`,
    /// `.kiro/skills/`). Skills that symposium itself installed into
    /// `.agents/skills/` are not propagated.
    #[serde(default = "default_true", rename = "agents-syncing")]
    pub agents_syncing: bool,

    /// How many seconds after a successful sync we skip re-checking a skill
    /// directory. Set to 0 to disable debouncing (useful in tests).
    #[serde(default = "default_sync_debounce_secs", rename = "sync-debounce-secs")]
    pub sync_debounce_secs: u64,

    /// Where to install agent hooks.
    #[serde(
        default,
        rename = "hook-scope",
        skip_serializing_if = "HookScope::is_default"
    )]
    pub hook_scope: HookScope,

    /// Auto-update behavior for the symposium binary.
    #[serde(
        default,
        rename = "auto-update",
        skip_serializing_if = "AutoUpdate::is_default"
    )]
    pub auto_update: AutoUpdate,

    /// Opt-in usage telemetry. Off by default.
    #[serde(default, skip_serializing_if = "TelemetryConfig::is_default")]
    pub telemetry: TelemetryConfig,

    /// Which discovered plugins the user has consented to.
    #[serde(default, skip_serializing_if = "PluginsConfig::is_default")]
    pub plugins: PluginsConfig,

    /// Agents configured for this user.
    #[serde(default, rename = "agent", skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<AgentEntry>,

    #[serde(default)]
    pub logging: LoggingConfig,

    /// Default registries that are always included unless disabled.
    #[serde(default)]
    pub defaults: DefaultsConfig,

    /// User-defined registries (git repos or local paths).
    #[serde(default, rename = "registry", skip_serializing_if = "Vec::is_empty")]
    pub registries: Vec<RegistryConfig>,

    /// Package managers for ecosystems beyond cargo, each a binary speaking
    /// the PM protocol.
    #[serde(
        default,
        rename = "package-manager",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub package_managers: Vec<PackageManagerConfig>,
}

/// The `[plugins]` section: enablement, the consent axis.
///
/// Activation predicates answer *when* a plugin applies; enablement answers
/// *whether it may run at all*. The workspace and the configured registries
/// are trust roots — what they define needs no per-plugin consent. A
/// dependency is deliberately not a trust root: depending on a crate means
/// compiling its code, not letting its author inject agent context. So a
/// plugin embedded in a dependency runs only once the user consents, either
/// ahead of time (`auto-enable`) or by name (`use`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginsConfig {
    /// Dependency names whose embedded plugins load without being asked
    /// about; `"*"` pre-consents to every dependency.
    #[serde(default, rename = "auto-enable", skip_serializing_if = "Vec::is_empty")]
    pub auto_enable: Vec<PluginRef>,

    /// Plugins enabled deliberately, the durable record `symposium use`
    /// writes. Unlike `auto-enable` (consent for what a dependency already
    /// carries), a used plugin is enabled whether or not any dependency
    /// references it — it is also what wakes a dormant registry plugin.
    #[serde(default, rename = "use", skip_serializing_if = "Vec::is_empty")]
    pub used: Vec<UseEntry>,

    /// Plugin names pruned from enablement, and the record of declined
    /// discoveries (so they are not offered again).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disable: Vec<PluginRef>,
}

impl PluginsConfig {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }

    // FIXME: Offer a way to qualify approvals saved by older releases.
    // The current workspace cannot tell us which PM the user approved.
    fn check_grants(&self) -> Result<(), String> {
        for (key, entry) in self
            .auto_enable
            .iter()
            .map(|e| ("auto-enable", e))
            .chain(self.used.iter().map(|e| ("use", e.plugin())))
        {
            if !entry.is_valid_grant() {
                return Err(format!(
                    "`[plugins] {key}` requires a package manager for `{entry}`. To grant access, \
                     specify the intended source, e.g. {{ pm = \"cargo\", name = \"{entry}\" }}"
                ));
            }
        }
        Ok(())
    }

    /// The plugins `use` entries enable while working in `workspace_root`.
    pub fn used_in(&self, workspace_root: &Path) -> Vec<&PluginRef> {
        let here = RepoPath::of(workspace_root);
        self.used
            .iter()
            .filter(|entry| entry.applies_at(workspace_root, here.as_ref()))
            .map(UseEntry::plugin)
            .collect()
    }

    /// Does this dependency have standing consent from `auto-enable`?
    pub fn is_auto_enabled(&self, id: &PackageId, spellings: &Spellings) -> bool {
        self.auto_enable
            .iter()
            .any(|entry| spellings.names(entry, id))
    }

    /// Is this plugin named in `disable`?
    ///
    /// Applies to every plugin, whatever its source. A trusted source is what
    /// lets a plugin activate without being asked about; it is not a claim the
    /// user cannot change their mind, so naming one here turns it off. A bare
    /// name is not resolved: it turns off every plugin of that name, since
    /// turning off too much is the safe way to be wrong.
    pub fn is_disabled(&self, id: &PackageId, spellings: &Spellings) -> bool {
        self.disable
            .iter()
            .any(|entry| spellings.might_name(entry, id))
    }

    /// Whether any enablement entry could pull in a crate plugin. With neither
    /// `auto-enable` nor `use` naming anything,
    /// [`enabled_dependencies`](crate::discovery::enabled_dependencies) is empty
    /// regardless of the dependency graph — so a caller can skip resolving the
    /// workspace crates on that basis.
    pub fn has_enablement_entries(&self) -> bool {
        !self.auto_enable.is_empty() || !self.used.is_empty()
    }
}

/// Canonical spellings for config entries and candidate packages, by PM.
/// Preserve failed comparisons separately. They can block activation, but
/// cannot grant consent or establish ownership for cleanup.
#[derive(Debug, Default, Clone)]
pub struct Spellings {
    names: std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>,
    failed: std::collections::BTreeSet<String>,
}

impl Spellings {
    /// Ask each PM once about the names that need alias comparisons.
    pub async fn resolve<'a>(
        &mut self,
        pms: &crate::pm::PmRegistry,
        entries: impl Iterator<Item = &'a PluginRef> + Clone,
        ids: impl Iterator<Item = &'a PackageId>,
    ) {
        let mut batches: std::collections::BTreeMap<&str, std::collections::BTreeSet<String>> =
            std::collections::BTreeMap::new();
        for id in ids {
            for entry in entries.clone() {
                if entry.name != "*"
                    && entry.name != id.name
                    && entry.pm.as_ref().is_none_or(|pm| *pm == id.pm)
                {
                    let names = batches.entry(&id.pm).or_default();
                    names.insert(id.name.clone());
                    names.insert(entry.name.clone());
                }
            }
        }
        for (pm, names) in batches {
            let names: Vec<_> = names.into_iter().collect();
            match pms.canonical_names(pm, &names).await {
                Ok(values) => self
                    .names
                    .entry(pm.to_owned())
                    .or_default()
                    .extend(names.into_iter().zip(values)),
                Err(_) => {
                    self.failed.insert(pm.to_owned());
                }
            }
        }
    }

    /// Disables include possible aliases when a PM fails.
    pub fn might_name(&self, entry: &PluginRef, id: &PackageId) -> bool {
        self.names(entry, id)
            || (self.failed.contains(&id.pm) && entry.pm.as_ref().is_none_or(|pm| *pm == id.pm))
    }

    pub fn names(&self, entry: &PluginRef, id: &PackageId) -> bool {
        if entry.matches(id) {
            return true;
        }
        if entry.pm.as_ref().is_some_and(|pm| *pm != id.pm) {
            return false;
        }
        self.names.get(&id.pm).is_some_and(|names| {
            names
                .get(&entry.name)
                .zip(names.get(&id.name))
                .is_some_and(|(a, b)| a == b)
        })
    }
}

/// A configured plugin. Named grants require a PM. A disable entry or
/// an explicit wildcard may cover all PMs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "RawPluginRef", into = "RawPluginRef")]
pub struct PluginRef {
    /// The package manager, or `None` for a bare name.
    pub pm: Option<String>,
    pub name: String,
}

impl PluginRef {
    pub fn new(pm: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            pm: Some(pm.into()),
            name: name.into(),
        }
    }

    /// A name that leaves its package manager unstated.
    pub fn bare(name: impl Into<String>) -> Self {
        Self {
            pm: None,
            name: name.into(),
        }
    }

    fn is_valid_grant(&self) -> bool {
        self.pm.is_some() || self.name == "*"
    }

    /// Does this entry name `id`, spelled as `id` is? A bare entry names a
    /// plugin of its name in any package manager. `"*"` names every package
    /// of the entry's package manager, or of every package manager when the
    /// entry names none.
    ///
    /// A package manager may spell a package more than one way (cargo's
    /// `widget-lib` is also `widget_lib`), which only it can say, so an entry
    /// spelled another way names a package through the [`Spellings`] resolved
    /// for the workspace.
    pub fn matches(&self, id: &PackageId) -> bool {
        self.pm.as_ref().is_none_or(|pm| *pm == id.pm) && (self.name == "*" || self.name == id.name)
    }
}

impl std::fmt::Display for PluginRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.pm {
            Some(pm) => write!(f, "{pm}:{}", self.name),
            None => f.write_str(&self.name),
        }
    }
}

/// The accepted spellings of a plugin reference: a bare string, or a table
/// whose `pm` may be left out. A bare reference is written as a bare string,
/// the spelling earlier releases read.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum RawPluginRef {
    Bare(String),
    Qualified(RawPluginTable),
}

/// The table spelling of a plugin reference. An unknown key is an error, so a
/// mistyped one is not silently dropped.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPluginTable {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pm: Option<String>,
    name: String,
}

impl From<RawPluginRef> for PluginRef {
    fn from(raw: RawPluginRef) -> Self {
        match raw {
            RawPluginRef::Bare(name) => PluginRef::bare(name),
            RawPluginRef::Qualified(RawPluginTable { pm, name }) => PluginRef { pm, name },
        }
    }
}

impl From<&str> for PluginRef {
    fn from(name: &str) -> Self {
        PluginRef::bare(name)
    }
}

impl From<PluginRef> for RawPluginRef {
    fn from(r: PluginRef) -> Self {
        match r.pm {
            None => RawPluginRef::Bare(r.name),
            pm => RawPluginRef::Qualified(RawPluginTable { pm, name: r.name }),
        }
    }
}

/// One `[plugins] use` entry: a plugin enabled deliberately, scoped either to
/// a single workspace or to every workspace.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(from = "RawUseEntry", into = "RawUseEntry")]
pub struct UseEntry {
    pub plugin: PluginRef,
    scope: Option<UseScope>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum UseScope {
    Repository {
        repository: PathBuf,
        #[serde(default, skip_serializing_if = "is_empty_path")]
        path: PathBuf,
    },
    Workspace {
        workspace: PathBuf,
    },
}

fn is_empty_path(path: &Path) -> bool {
    path.as_os_str().is_empty()
}

/// Global entries use the same spelling as any other plugin reference.
/// Scoped entries must name exactly one scope, as well as the plugin.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum RawUseEntry {
    Global(PluginRef),
    Scoped {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pm: Option<String>,
        name: String,
        #[serde(flatten)]
        scope: UseScope,
    },
}

impl From<RawUseEntry> for UseEntry {
    fn from(raw: RawUseEntry) -> Self {
        match raw {
            RawUseEntry::Global(plugin) => Self::global(plugin),
            RawUseEntry::Scoped { pm, name, scope } => Self {
                plugin: PluginRef { pm, name },
                scope: Some(scope),
            },
        }
    }
}

impl From<UseEntry> for RawUseEntry {
    fn from(e: UseEntry) -> Self {
        match e.scope {
            None => Self::Global(e.plugin),
            Some(scope) => Self::Scoped {
                pm: e.plugin.pm,
                name: e.plugin.name,
                scope,
            },
        }
    }
}

impl UseEntry {
    pub fn global(plugin: PluginRef) -> Self {
        Self {
            plugin,
            scope: None,
        }
    }

    pub fn in_workspace(plugin: PluginRef, workspace_root: &Path) -> Self {
        match RepoPath::of(workspace_root) {
            Some(RepoPath { repository, path }) => Self {
                plugin,
                scope: Some(UseScope::Repository { repository, path }),
            },
            None => Self::scoped(plugin, workspace_root.to_path_buf()),
        }
    }

    pub fn scoped(plugin: PluginRef, workspace: PathBuf) -> Self {
        Self {
            plugin,
            scope: Some(UseScope::Workspace { workspace }),
        }
    }

    pub fn is_repository(&self) -> bool {
        matches!(self.scope, Some(UseScope::Repository { .. }))
    }

    pub fn plugin(&self) -> &PluginRef {
        &self.plugin
    }

    pub fn name(&self) -> &str {
        &self.plugin.name
    }

    pub fn is_global(&self) -> bool {
        self.scope.is_none()
    }

    /// Does this entry apply while working in `workspace_root`?
    pub fn applies_in(&self, workspace_root: &Path) -> bool {
        self.applies_at(workspace_root, RepoPath::of(workspace_root).as_ref())
    }

    fn applies_at(&self, workspace_root: &Path, here: Option<&RepoPath>) -> bool {
        let canon = |p: &Path| fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        match &self.scope {
            None => true,
            Some(UseScope::Repository { repository, path }) => {
                here.is_some_and(|here| here.repository == canon(repository) && here.path == *path)
            }
            Some(UseScope::Workspace { workspace }) => {
                canon(workspace) == canon(workspace_root)
                    || here.is_some_and(|here| RepoPath::of(workspace).as_ref() == Some(here))
            }
        }
    }
}

/// An `[[agent]]` entry — just identifies an agent by name.
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct AgentEntry {
    /// Agent name (e.g., "antigravity", "claude", "copilot").
    pub name: String,
}

/// Opt-in usage telemetry settings.
///
/// Telemetry is recorded as a local, append-only JSON-lines event log under
/// `<config-dir>/telemetry/` that the user can inspect and share manually.
/// Nothing is uploaded automatically.
#[derive(Debug, Default, Deserialize, Serialize, Clone, PartialEq, Eq)]
pub struct TelemetryConfig {
    /// Record anonymous usage events (session starts, prompts, tool usage)
    /// to the local event log. Off by default.
    #[serde(default)]
    pub enabled: bool,
}

impl TelemetryConfig {
    fn is_default(&self) -> bool {
        *self == TelemetryConfig::default()
    }
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct LoggingConfig {
    #[serde(default = "default_level")]
    pub level: String,
}

impl Default for LoggingConfig {
    fn default() -> Self {
        Self {
            level: default_level(),
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            auto_sync: true,
            agents_syncing: true,
            sync_debounce_secs: default_sync_debounce_secs(),
            hook_scope: HookScope::default(),
            auto_update: AutoUpdate::default(),
            telemetry: TelemetryConfig::default(),
            plugins: PluginsConfig::default(),
            agents: Vec::new(),
            logging: LoggingConfig::default(),
            defaults: DefaultsConfig::default(),
            registries: Vec::new(),
            package_managers: Vec::new(),
        }
    }
}

/// Raw user config root as accepted in `~/.symposium/config.toml`.
#[derive(Debug, Deserialize)]
struct RawConfig {
    #[serde(default = "default_true", rename = "auto-sync")]
    auto_sync: bool,
    #[serde(default = "default_true", rename = "agents-syncing")]
    agents_syncing: bool,
    #[serde(default = "default_sync_debounce_secs", rename = "sync-debounce-secs")]
    sync_debounce_secs: u64,
    #[serde(default, rename = "hook-scope")]
    hook_scope: HookScope,
    #[serde(default, rename = "auto-update")]
    auto_update: AutoUpdate,
    #[serde(default)]
    telemetry: TelemetryConfig,
    #[serde(default)]
    plugins: PluginsConfig,
    #[serde(default, rename = "agent")]
    agents: Vec<AgentEntry>,
    #[serde(default)]
    logging: LoggingConfig,
    #[serde(default)]
    defaults: DefaultsConfig,
    #[serde(default, rename = "registry")]
    registries: Vec<RegistryConfig>,
    #[serde(default, rename = "package-manager")]
    package_managers: Vec<PackageManagerConfig>,
}

impl RawConfig {
    fn validate(self) -> Result<Config, String> {
        self.check_package_manager_names()?;
        Ok(Config {
            auto_sync: self.auto_sync,
            agents_syncing: self.agents_syncing,
            sync_debounce_secs: self.sync_debounce_secs,
            hook_scope: self.hook_scope,
            auto_update: self.auto_update,
            telemetry: self.telemetry,
            plugins: self.plugins,
            agents: self.agents,
            logging: self.logging,
            defaults: self.defaults,
            registries: self.registries,
            package_managers: self.package_managers,
        })
    }

    /// A `[[package-manager]]` name is what ids route by, what `[plugins]`
    /// entries and `depends-on` atoms name, and a directory under the cache.
    /// So it must be a plain identifier, and no other package manager or
    /// registry may have it: the first would shadow the second silently.
    /// `cargo` is allowed, since it replaces the built-in cargo instance.
    fn check_package_manager_names(&self) -> Result<(), String> {
        let mut seen = std::collections::BTreeSet::from([WORKSPACE_PM]);
        if self.defaults.symposium_recommendations {
            seen.insert("symposium-recommendations");
        }
        if self.defaults.symposium_audits {
            seen.insert(BUILTIN_AUDITS_LIST);
        }
        if self.defaults.user_plugins {
            seen.insert("user-plugins");
        }
        for registry in &self.registries {
            let name = registry.name.as_str();
            if name == crate::pm::CARGO_PM || !seen.insert(name) {
                return Err(format!(
                    "`[[registry]]` name `{name}` is already taken by another package manager or registry"
                ));
            }
        }
        for pm in &self.package_managers {
            let name = pm.name.as_str();
            if name.is_empty()
                || !name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
            {
                return Err(format!(
                    "`[[package-manager]]` name {name:?} must be letters, digits, `_` and `-`"
                ));
            }
            if !seen.insert(name) {
                return Err(format!(
                    "`[[package-manager]]` name `{name}` is already taken by another package manager or registry"
                ));
            }
        }
        Ok(())
    }
}

/// Controls which built-in registries are enabled.
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct DefaultsConfig {
    /// Include the `symposium-dev/recommendations` git source (default: true).
    #[serde(default = "default_true", rename = "symposium-recommendations")]
    pub symposium_recommendations: bool,

    /// Include the `symposium-dev/audits` git source, the community list of
    /// audited and revoked plugin payloads (default: false, until that
    /// repository exists).
    #[serde(default, rename = "symposium-audits")]
    pub symposium_audits: bool,

    /// Include `~/.symposium/plugins/` as a local source (default: true).
    #[serde(default = "default_true", rename = "user-plugins")]
    pub user_plugins: bool,
}

impl Default for DefaultsConfig {
    fn default() -> Self {
        Self {
            symposium_recommendations: true,
            symposium_audits: false,
            user_plugins: true,
        }
    }
}

/// A configured registry — a git repository or a local path offering plugins.
#[derive(Debug, Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct RegistryConfig {
    /// Display name for this registry. Plugins loaded from it are attributed
    /// to this name, which is also the `pm` component of the ids its package
    /// manager mints.
    pub name: String,

    /// GitHub URL (fetched as tarball, cached locally).
    #[serde(default)]
    pub git: Option<String>,

    /// Local directory path (relative to config dir, or absolute).
    #[serde(default)]
    pub path: Option<String>,

    /// Whether to auto-update on startup (git sources only, default: true).
    #[serde(default = "default_true", rename = "auto-update")]
    pub auto_update: bool,
}

/// A `[[package-manager]]` entry: an ecosystem Symposium does not know natively,
/// reached by running a binary that speaks the PM protocol.
///
/// This is the bootstrap channel for the PM layer. The cargo PM is built in;
/// anything else (npm, pypi, a private ecosystem) arrives here. An entry
/// named `cargo` *replaces* the built-in in-process instance, which is how you
/// run even the cargo PM out of process.
///
/// A configured PM is an ecosystem transport, so its `active_plugins` are the
/// plugins embedded in the workspace's dependencies. Those are **not** trusted,
/// for the same reason cargo's aren't: depending on a package should not let
/// its author inject agent context. Consent still applies.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PackageManagerConfig {
    /// The ecosystem this PM owns: the `pm` component of every id it mints.
    /// The PM must report the same name at `initialize`, or it is refused:
    /// ids route by this name, so a mismatch would misroute silently.
    pub name: String,

    /// The binary to run. A bare name is resolved on `PATH`.
    pub command: String,

    /// Extra arguments, before the protocol takes over stdio.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
}

// ---------------------------------------------------------------------------
// Merged configuration view
// ---------------------------------------------------------------------------

/// Cache subdirectory holding git registries' unpacked content.
pub const REGISTRY_CACHE_SUBDIR: &str = "plugin-sources";

pub const INSTALLED_PLUGINS_SUBDIR: &str = "installed";

const BUILTIN_RECOMMENDATIONS_URL: &str = "https://github.com/symposium-dev/recommendations";

pub(crate) const BUILTIN_AUDITS_URL: &str = "https://github.com/symposium-dev/audits";

/// The name of the builtin community audits list, the only place
/// [audits](crate::audits) are read from. It is a git repository read from
/// its cache, not a registry: see [`Symposium::audits_dir`].
pub const BUILTIN_AUDITS_LIST: &str = "symposium-audits";

/// Full application context: parsed config + resolved directory paths.
///
/// Thread `&Symposium` through all call sites instead of using global state.
#[derive(Clone)]
pub struct Symposium {
    pub config: Config,
    config_error: Option<String>,
    dirs: crate::dirs::SymposiumDirs,
    home_dir: PathBuf,
    env: EnvLookup,
    agent_path: Option<PathBuf>,
}

type EnvLookup = Arc<dyn Fn(&str) -> Option<std::ffi::OsString> + Send + Sync>;

impl Symposium {
    /// A misspelled or removed PM must not silently discard a disable decision.
    /// Validate against the effective instances without starting their processes.
    pub fn validate_disable_managers(&self, pms: &crate::pm::PmRegistry) -> anyhow::Result<()> {
        for entry in &self.config.plugins.disable {
            if let Some(pm) = &entry.pm
                && pm != WORKSPACE_PM
                // The registry is configured even before its directory exists.
                && !(pm == "user-plugins" && self.config.defaults.user_plugins)
                && !pms.instances().any(|instance| instance.name == *pm)
            {
                anyhow::bail!(
                    "unknown package manager or registry `{pm}` in `[plugins] disable` for `{}`; \
                     correct the PM name or restore its configuration",
                    entry.name
                );
            }
        }
        Ok(())
    }

    /// Production constructor: resolves paths from environment.
    ///
    /// Resolution order for config dir:
    /// 1. `SYMPOSIUM_HOME` env var
    /// 2. `XDG_CONFIG_HOME/symposium`
    /// 3. `~/.symposium`
    pub fn from_environment() -> Self {
        let home_dir = dirs::home_dir().expect("could not determine home directory");
        let dirs = crate::dirs::SymposiumDirs::from_environment();
        let _ = fs::create_dir_all(&dirs.config_dir);
        let _ = fs::create_dir_all(&dirs.cache_dir);

        let (config, config_error) = load_config_from(&dirs.config_dir);

        // Note: can't use tracing here — logging isn't initialized yet.
        // init_logging() is called after construction.

        Self {
            config,
            config_error,
            dirs,
            home_dir,
            env: Arc::new(|name| env::var_os(name)),
            agent_path: None,
        }
    }

    /// Test constructor: everything rooted under a single directory.
    ///
    /// Creates `config.toml` from the provided config if not already present.
    pub fn from_dir(root: &Path) -> Self {
        let config_dir = root.to_path_buf();
        let _ = fs::create_dir_all(&config_dir);

        let (config, config_error) = load_config_from(&config_dir);

        let cache_dir = config_dir.join("cache");
        let _ = fs::create_dir_all(&cache_dir);

        // In test mode, use the root as the home directory so that
        // global hook registration writes into the tempdir.
        let home_dir = root.to_path_buf();

        let dirs = crate::dirs::SymposiumDirs::new(config_dir, cache_dir, None);

        Self {
            config,
            config_error,
            dirs,
            home_dir,
            env: Arc::new(|_| None),
            agent_path: Some(root.join("bin")),
        }
    }

    /// The resolved directory paths.
    pub fn dirs(&self) -> &crate::dirs::SymposiumDirs {
        &self.dirs
    }

    /// The cargo binary override, if set via `SYMPOSIUM_CARGO`.
    pub fn cargo_override(&self) -> Option<&Path> {
        self.dirs.cargo_override.as_deref()
    }

    /// Create a `WorkspaceDeps` with disk caching enabled, shareable as an
    /// [`Arc`] (a [`CargoPm`](crate::pm::CargoPm) holds one).
    pub fn workspace_deps(&self, cwd: &Path) -> Arc<crate::pm::WorkspaceDeps> {
        Arc::new(self.dirs.workspace_deps(cwd))
    }

    /// Build a `Command` for the cargo binary.
    ///
    /// Uses the test override if set, otherwise plain `"cargo"`.
    pub fn cargo_command(&self) -> std::process::Command {
        match &self.dirs.cargo_override {
            Some(path) => std::process::Command::new(path),
            None => std::process::Command::new("cargo"),
        }
    }

    pub fn agent_command(&self, program: &str) -> tokio::process::Command {
        let mut cmd = tokio::process::Command::new(program);
        if let Some(path) = &self.agent_path {
            cmd.env("PATH", path);
        }
        cmd
    }

    /// Create an [`InstallContext`] for use with `symposium-install` functions.
    pub fn install_context(&self) -> symposium_install::InstallContext {
        let ctx = symposium_install::InstallContext::new(self.dirs.cache_dir.clone());
        match &self.dirs.cargo_override {
            Some(path) => ctx.with_cargo_bin(path.clone()),
            None => ctx,
        }
    }

    /// The active package-manager set: the ecosystem transports (cargo, and
    /// each `[[package-manager]]`), then one instance per configured registry
    /// ([`registry_instances`](Self::registry_instances)), named for its
    /// registry, since that name is what its plugins are attributed to.
    ///
    /// `cwd` is the directory a spawned PM is told it answers for: `None` for
    /// a workspace-independent operation, so it does not go looking for one.
    pub fn package_managers(
        &self,
        workspace: &Arc<crate::pm::WorkspaceDeps>,
        cwd: Option<&Path>,
    ) -> crate::pm::PmRegistry {
        // The ecosystem transports, over dependencies, so not trust roots; then
        // one registry instance per configured registry, trust roots. A
        // `[[package-manager]]` named `cargo` replaces the built-in in-process
        // instance, which is how the cargo PM is run out of process.
        let configured = &self.config.package_managers;
        let builtin_cargo =
            (!configured.iter().any(|pm| pm.name == crate::pm::CARGO_PM)).then(|| {
                crate::pm::PmInstance::new(
                    crate::pm::CARGO_PM,
                    false,
                    crate::pm::PluginKind::Package,
                    Box::new(crate::pm::CargoPm::new(Arc::clone(workspace))),
                )
            });
        let instances = builtin_cargo
            .into_iter()
            .chain(
                configured
                    .iter()
                    .map(|pm| self.configured_pm_instance(pm, cwd)),
            )
            .chain(self.registry_instances());
        crate::pm::PmRegistry::new(instances.collect())
    }

    /// A `[[package-manager]]` entry as a spawned instance.
    ///
    /// The process is not started here: [`RemotePm`](crate::pm::RemotePm)
    /// spawns lazily, so a configured PM that nothing asks about costs nothing.
    fn configured_pm_instance(
        &self,
        pm: &PackageManagerConfig,
        cwd: Option<&Path>,
    ) -> crate::pm::PmInstance {
        let mut command = crate::pm::RemotePmCommand::new(&pm.command)
            .workspace(cwd.map(Path::to_path_buf))
            .cache_dir(self.dirs.cache_dir.join("pm").join(&pm.name));
        for arg in &pm.args {
            command = command.arg(arg);
        }
        // The cargo binary override is the test harness's channel to a fake
        // cargo. It comes from Symposium's directories rather than its process
        // environment, so inheriting the environment would not carry it.
        if let Some(cargo) = &self.dirs.cargo_override {
            command = command.env("SYMPOSIUM_CARGO", cargo.display().to_string());
        }

        crate::pm::PmInstance::new(
            &pm.name,
            false,
            crate::pm::PluginKind::Package,
            Box::new(crate::pm::RemotePm::new(&pm.name, command)),
        )
    }

    /// The package managers for a workspace-independent operation (registry
    /// listing, crates.io search): the cargo transport is built over a detached
    /// resolver that never runs `cargo metadata`.
    pub fn detached_managers(&self) -> crate::pm::PmRegistry {
        self.package_managers(&Arc::new(crate::pm::WorkspaceDeps::detached()), None)
    }

    /// The workspace context for `cwd`: the package managers plus where the
    /// workspace is and what it depends on, resolved lazily and cached.
    ///
    /// This is the single construction point, so one invocation shares one PM
    /// set, which is what keeps an out-of-process PM to one process per
    /// invocation rather than one per call site.
    pub fn workspace(&self, dir: &Path) -> Arc<crate::pm::Workspace> {
        Arc::new(crate::pm::Workspace::new(
            Some(dir.to_path_buf()),
            self.package_managers(&self.workspace_deps(dir), Some(dir)),
        ))
    }

    /// Override the cargo binary path (test-only).
    #[doc(hidden)]
    pub fn set_cargo_override(&mut self, path: PathBuf) {
        self.dirs.cargo_override = Some(path);
    }

    #[doc(hidden)]
    pub fn set_env(
        &mut self,
        env: impl Fn(&str) -> Option<std::ffi::OsString> + Send + Sync + 'static,
    ) {
        self.env = Arc::new(env);
    }

    pub(crate) fn env_dir(&self, var: &str) -> Option<PathBuf> {
        (self.env)(var)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    }

    /// Initialize logging with an optional report layer. Call once at startup.
    ///
    /// When `report_layer` is `Some`, the layer is composed into the
    /// subscriber so it receives events alongside the file logger.
    /// Per-layer filtering ensures the report layer can receive debug
    /// events even when the file log level is set higher.
    pub fn init_logging(&self, report_layer: Option<crate::report::ReportLayer>) {
        use std::fs::OpenOptions;
        use tracing_subscriber::EnvFilter;
        use tracing_subscriber::Layer as _;
        use tracing_subscriber::layer::SubscriberExt;
        use tracing_subscriber::util::SubscriberInitExt;

        let logs = self.logs_dir();
        let now = chrono::Local::now();
        let filename = now.format("symposium-%Y%m%d-%H%M%S.log").to_string();
        let log_path = logs.join(&filename);

        let level = self.log_level();
        let file_filter = EnvFilter::new(level.as_str());

        let file_layer = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
            .ok()
            .map(|file| {
                tracing_subscriber::fmt::layer()
                    .with_writer(file)
                    .with_ansi(false)
                    .with_filter(file_filter)
            });

        // The report layer does its own level filtering internally, so
        // give it a permissive filter that lets all events through.
        let report_filter = EnvFilter::new("trace");
        let report_layer = report_layer.map(|l| l.with_filter(report_filter));

        tracing_subscriber::registry()
            .with(file_layer)
            .with(report_layer)
            .init();

        tracing::debug!(
            config_dir = %self.dirs.config_dir.display(),
            cache_dir = %self.dirs.cache_dir.display(),
            log_level = %level,
            "logging initialized"
        );
        tracing::trace!(config = ?self.config, "loaded config");
    }

    pub fn config_dir(&self) -> &Path {
        &self.dirs.config_dir
    }

    pub fn cache_dir(&self) -> &Path {
        &self.dirs.cache_dir
    }

    pub fn home_dir(&self) -> &Path {
        &self.home_dir
    }

    /// The registry package-manager instances, in effect order: the builtin
    /// recommendations repo, the builtin `user-plugins` directory, then the
    /// configured `[[registry]]` entries. Each is a trust root — a git entry is
    /// a [`GitPm`](crate::pm::GitPm), a path entry a [`PathPm`](crate::pm::PathPm)
    /// — so refreshing (pulling git content) is the PM's own concern rather than
    /// a separate step. An entry naming neither `git` nor `path` is skipped
    /// with a warning. The builtin audits list is not among them: it is no trust root
    /// and offers no plugins (see [`Symposium::audits_dir`]).
    pub fn registry_instances(&self) -> Vec<crate::pm::PmInstance> {
        let mut configs: Vec<RegistryConfig> = Vec::new();

        if self.config.defaults.symposium_recommendations {
            configs.push(RegistryConfig {
                name: "symposium-recommendations".to_string(),
                git: Some(BUILTIN_RECOMMENDATIONS_URL.to_string()),
                path: None,
                auto_update: true,
            });
        }

        if self.config.defaults.user_plugins
            && fs::symlink_metadata(self.dirs.config_dir.join("plugins")).is_ok()
        {
            configs.push(RegistryConfig {
                name: "user-plugins".to_string(),
                git: None,
                path: Some("plugins".to_string()),
                auto_update: true,
            });
        }

        configs.extend(self.config.registries.iter().cloned());
        configs
            .into_iter()
            .filter_map(|cfg| self.registry_instance(cfg))
            .collect()
    }

    /// Build the registry instance for one config entry. Relative `path` values
    /// resolve against the config dir.
    fn registry_instance(&self, cfg: RegistryConfig) -> Option<crate::pm::PmInstance> {
        let name = cfg.name.clone();
        let (pm, source): (Box<dyn crate::pm::PackageManager>, _) = if let Some(url) = &cfg.git {
            let git = crate::pm::GitPm::new(name.clone(), url.clone(), self.install_context());
            let source = git.source();
            (Box::new(git), source)
        } else if let Some(path) = &cfg.path {
            let p = PathBuf::from(path);
            let dir = if p.is_absolute() {
                p
            } else {
                self.dirs.config_dir.join(p)
            };
            let path = crate::pm::PathPm::new(name.clone(), dir);
            let source = path.source();
            (Box::new(path), source)
        } else {
            tracing::warn!(registry = %name, "registry names neither git nor path");
            return None;
        };
        let mut instance =
            crate::pm::PmInstance::new(name, true, crate::pm::PluginKind::Registry, pm)
                .with_source(source);
        instance.auto_update = cfg.auto_update;
        Some(instance)
    }

    /// Where the builtin `symposium-audits` list is cached, whether or not it
    /// has been fetched: the one directory [audits](crate::audits) are read
    /// from. `None` while the list is off. The list shares the git registries'
    /// cache, but it is no registry: nothing in it loads as a plugin, and a
    /// list that was never fetched is no list (every lookup answers "not
    /// audited"), not an unreadable source. [`crate::audits::refresh_audits`]
    /// fetches it.
    pub fn audits_dir(&self) -> Option<PathBuf> {
        if !self.config.defaults.symposium_audits {
            return None;
        }
        symposium_install::git::GitCacheManager::new(&self.install_context(), REGISTRY_CACHE_SUBDIR)
            .cache_path_for_url(BUILTIN_AUDITS_URL)
    }

    pub fn config_error(&self) -> Option<&str> {
        self.config_error.as_deref()
    }

    /// Write the user config to disk.
    pub fn save_config(&self) -> anyhow::Result<()> {
        let path = self.dirs.config_dir.join("config.toml");
        if let Some(error) = &self.config_error {
            anyhow::bail!(
                "not overwriting {}: it could not be read; fix or remove it, then run the command again\n{error}",
                path.display()
            );
        }
        self.config
            .plugins
            .check_grants()
            .map_err(anyhow::Error::msg)?;
        let contents = toml::to_string_pretty(&self.config)?;
        fs::write(&path, contents)?;
        Ok(())
    }

    #[cfg(test)]
    pub fn plugins_dir(&self) -> PathBuf {
        let dir = self.dirs.config_dir.join("plugins");
        let _ = fs::create_dir_all(&dir);
        dir
    }

    fn logs_dir(&self) -> PathBuf {
        let dir = resolve_logs_dir(&self.dirs.config_dir);
        let _ = fs::create_dir_all(&dir);
        dir
    }

    fn log_level(&self) -> Level {
        match self.config.logging.level.to_lowercase().as_str() {
            "trace" => Level::TRACE,
            "debug" => Level::DEBUG,
            "info" => Level::INFO,
            "warn" => Level::WARN,
            "error" => Level::ERROR,
            other => {
                eprintln!("warning: unknown log level '{other}', defaulting to info");
                Level::INFO
            }
        }
    }
}

/// Resolve logs dir from environment.
///
/// Resolution: SYMPOSIUM_HOME/logs → XDG_STATE_HOME/symposium/logs → config_dir/logs.
fn resolve_logs_dir(config_dir: &Path) -> PathBuf {
    if let Some(home) = crate::dirs::env_dir("SYMPOSIUM_HOME") {
        return home.join("logs");
    }
    if let Some(xdg) = crate::dirs::xdg_dir("XDG_STATE_HOME") {
        return xdg.join("symposium").join("logs");
    }
    config_dir.join("logs")
}

/// Load config from a config directory.
fn load_config_from(config_dir: &Path) -> (Config, Option<String>) {
    let path = config_dir.join("config.toml");
    let parsed = match fs::read_to_string(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (Config::default(), None),
        Err(e) => Err(e.to_string()),
        Ok(contents) => toml::from_str::<RawConfig>(&contents)
            .map_err(|e| e.to_string())
            .and_then(RawConfig::validate),
    };

    let (mut config, error) = match parsed {
        Ok(mut config) => {
            let Err(error) = config.plugins.check_grants() else {
                return (config, None);
            };
            // Falling back to defaults for an old approval would also discard
            // `disable` during hook and command dispatch.
            let plugins = &mut config.plugins;
            plugins.auto_enable.retain(PluginRef::is_valid_grant);
            plugins.used.retain(|entry| entry.plugin().is_valid_grant());
            eprintln!(
                "warning: ignoring unqualified grants in {}\n{error}",
                path.display()
            );
            (config, error)
        }
        Err(error) => {
            eprintln!(
                "warning: failed to read {}, so this run uses the defaults with auto-update off and will not change the file\n{error}",
                path.display()
            );
            (Config::default(), error)
        }
    };
    config.auto_update = AutoUpdate::Off;
    (config, Some(error))
}

fn default_true() -> bool {
    true
}

fn default_sync_debounce_secs() -> u64 {
    5
}

fn default_level() -> String {
    "info".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use indoc::indoc;

    fn parse_config(toml: &str) -> Config {
        toml::from_str::<RawConfig>(toml)
            .unwrap()
            .validate()
            .unwrap()
    }

    #[test]
    fn parse_empty_config() {
        let config = parse_config("");
        assert!(config.defaults.symposium_recommendations);
        assert!(!config.defaults.symposium_audits);
        assert!(config.defaults.user_plugins);
        assert!(config.registries.is_empty());
    }

    #[test]
    fn parse_defaults_disable_recommendations() {
        let config = parse_config(indoc! {"
            [defaults]
            symposium-recommendations = false
        "});
        assert!(!config.defaults.symposium_recommendations);
        assert!(config.defaults.user_plugins);
    }

    /// The audits list is the one place audits are read from. It is off until
    /// the community list exists, and turns on by name; on or off, it is no
    /// registry instance.
    #[test]
    fn builtin_audits_list_follows_its_default_and_is_no_registry() {
        let sym = |config: &str| {
            let tmp = tempfile::tempdir().unwrap();
            std::fs::write(tmp.path().join("config.toml"), config).unwrap();
            (Symposium::from_dir(tmp.path()), tmp)
        };
        let names = |sym: &Symposium| {
            sym.registry_instances()
                .into_iter()
                .map(|inst| inst.name)
                .collect::<Vec<_>>()
        };
        let (off, _tmp) = sym("");
        assert_eq!(names(&off), ["symposium-recommendations"]);
        assert_eq!(off.audits_dir(), None);
        let (on, _tmp) = sym("[defaults]\nsymposium-audits = true\n");
        assert_eq!(names(&on), ["symposium-recommendations"]);
        assert!(on.audits_dir().unwrap().starts_with(on.cache_dir()));
    }

    #[test]
    fn parse_defaults_disable_user_plugins() {
        let config = parse_config(indoc! {"
            [defaults]
            user-plugins = false
        "});
        assert!(config.defaults.symposium_recommendations);
        assert!(!config.defaults.user_plugins);
    }

    #[test]
    fn parse_registry_git() {
        let config = parse_config(indoc! {r#"
            [[registry]]
            name = "my-org"
            git = "https://github.com/my-org/plugins"
            auto-update = false
        "#});
        assert_eq!(config.registries.len(), 1);
        assert_eq!(config.registries[0].name, "my-org");
        assert_eq!(
            config.registries[0].git.as_deref(),
            Some("https://github.com/my-org/plugins")
        );
        assert!(!config.registries[0].auto_update);
    }

    #[test]
    fn plugin_source_table_does_not_break_registry() {
        let config = parse_config(indoc! {r#"
            [[plugin-source]]
            name = "old"
            path = "old"

            [[registry]]
            name = "new"
            path = "new"
        "#});
        let names: Vec<_> = config.registries.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["new"]);
    }

    #[test]
    fn parse_registry_path() {
        let config = parse_config(indoc! {r#"
            [[registry]]
            name = "local"
            path = "my-plugins"
        "#});
        assert_eq!(config.registries.len(), 1);
        assert_eq!(config.registries[0].path.as_deref(), Some("my-plugins"));
        assert!(config.registries[0].auto_update); // default true
    }

    #[test]
    fn parse_multiple_registries() {
        let config = parse_config(indoc! {r#"
            [defaults]
            symposium-recommendations = false

            [[registry]]
            name = "org-a"
            git = "https://github.com/a/plugins"

            [[registry]]
            name = "org-b"
            git = "https://github.com/b/plugins"
            auto-update = false

            [[registry]]
            name = "local"
            path = "extras"
        "#});
        assert!(!config.defaults.symposium_recommendations);
        assert_eq!(config.registries.len(), 3);
        assert_eq!(config.registries[0].name, "org-a");
        assert_eq!(config.registries[1].name, "org-b");
        assert_eq!(config.registries[2].name, "local");
    }

    #[test]
    fn from_dir_creates_default_config() {
        let tmp = tempfile::tempdir().unwrap();
        let sym = Symposium::from_dir(tmp.path());
        assert!(sym.config.defaults.symposium_recommendations);
        assert_eq!(sym.config_dir(), tmp.path());
        assert_eq!(sym.cache_dir(), tmp.path().join("cache"));
    }

    #[test]
    fn from_dir_reads_config_file() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("config.toml"),
            indoc! {"
                [defaults]
                symposium-recommendations = false
            "},
        )
        .unwrap();
        let sym = Symposium::from_dir(tmp.path());
        assert!(!sym.config.defaults.symposium_recommendations);
    }

    #[test]
    fn unparseable_config_is_never_saved() {
        for contents in [
            indoc! {r#"
                auto-update = "off"

                [[agent]]
                name = "claude"

                [plugins]
                auto_enable = ["x"]
            "#},
            indoc! {r#"
                auto-update = false

                [[agent]]
                name = "claude"
            "#},
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let path = tmp.path().join("config.toml");
            std::fs::write(&path, contents).unwrap();
            let sym = Symposium::from_dir(tmp.path());
            assert_eq!(sym.config.auto_update, AutoUpdate::Off);
            assert!(sym.save_config().is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), contents);
        }
    }

    #[test]
    fn unreadable_config_is_never_saved() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        std::fs::write(&path, b"\xff\xfe").unwrap();
        let sym = Symposium::from_dir(tmp.path());
        assert_eq!(sym.config.auto_update, AutoUpdate::Off);
        assert!(sym.save_config().is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"\xff\xfe");
    }

    #[test]
    fn missing_config_is_saved() {
        let tmp = tempfile::tempdir().unwrap();
        let sym = Symposium::from_dir(tmp.path());
        sym.save_config().unwrap();
        assert!(tmp.path().join("config.toml").is_file());
    }

    #[test]
    fn parse_agents() {
        let config = parse_config(indoc! {r#"
            auto-sync = true

            [[agent]]
            name = "claude"

            [[agent]]
            name = "copilot"
        "#});
        assert_eq!(config.agents.len(), 2);
        assert_eq!(config.agents[0].name, "claude");
        assert_eq!(config.agents[1].name, "copilot");
        assert!(config.auto_sync);
    }

    #[test]
    fn parse_config_defaults() {
        let config = parse_config("");
        assert!(config.agents.is_empty());
        assert!(config.auto_sync); // default true
        assert!(config.agents_syncing); // default true
    }

    #[test]
    fn parse_telemetry_defaults_off() {
        let config = parse_config("");
        assert!(!config.telemetry.enabled);
    }

    #[test]
    fn parse_telemetry_enabled() {
        let config = parse_config(indoc! {"
            [telemetry]
            enabled = true
        "});
        assert!(config.telemetry.enabled);
    }

    #[test]
    fn telemetry_off_is_omitted_from_serialized_config() {
        let config = Config::default();
        let serialized = toml::to_string_pretty(&config).unwrap();
        assert!(
            !serialized.contains("[telemetry]"),
            "default (off) telemetry should not be written to config.toml: {serialized}"
        );
    }

    #[test]
    fn empty_agent_and_registry_lists_are_not_serialized() {
        let serialized = toml::to_string_pretty(&Config::default()).unwrap();
        assert!(!serialized.contains("agent ="), "{serialized}");
        assert!(!serialized.contains("registry ="), "{serialized}");
    }

    #[test]
    fn saved_config_accepts_appended_tables() {
        let tmp = tempfile::tempdir().unwrap();
        Symposium::from_dir(tmp.path()).save_config().unwrap();
        let path = tmp.path().join("config.toml");
        let mut contents = std::fs::read_to_string(&path).unwrap();
        contents.push_str(indoc! {r#"

            [[agent]]
            name = "claude"

            [[registry]]
            name = "local"
            path = "p"
        "#});
        std::fs::write(&path, contents).unwrap();

        let sym = Symposium::from_dir(tmp.path());
        let agents: Vec<_> = sym.config.agents.iter().map(|a| a.name.as_str()).collect();
        let registries: Vec<_> = sym
            .config
            .registries
            .iter()
            .map(|r| r.name.as_str())
            .collect();
        assert_eq!(agents, ["claude"]);
        assert_eq!(registries, ["local"]);
    }

    #[test]
    fn parse_agents_syncing_disabled() {
        let config = parse_config(indoc! {"
            agents-syncing = false
        "});
        assert!(!config.agents_syncing);
    }

    #[test]
    fn parse_plugins_defaults_are_empty() {
        let config = parse_config("");
        assert!(config.plugins.auto_enable.is_empty());
        assert!(config.plugins.used.is_empty());
        assert!(config.plugins.disable.is_empty());

        // An all-default section is not written back out.
        let serialized = toml::to_string_pretty(&config).unwrap();
        assert!(
            !serialized.contains("[plugins]"),
            "default enablement config should not be written: {serialized}"
        );
    }

    #[tokio::test]
    async fn parse_plugins_enablement() {
        let config = parse_config(indoc! {r#"
            [plugins]
            auto-enable = [{ pm = "cargo", name = "widget-lib" }]
            disable = ["noisy-crate"]
            use = [
                { pm = "cargo", name = "everywhere" },
                { pm = "cargo", name = "scoped", workspace = "/ws/a" },
            ]
        "#});

        let cargo = |n: &str| crate::pm::PackageId::any_version(crate::pm::CARGO_PM, n);
        let names =
            |refs: Vec<&PluginRef>| refs.into_iter().map(|r| r.name.clone()).collect::<Vec<_>>();
        assert!(
            config
                .plugins
                .is_auto_enabled(&cargo("widget-lib"), &Spellings::default())
        );
        assert!(
            !config
                .plugins
                .is_auto_enabled(&cargo("other"), &Spellings::default())
        );
        assert!(
            config
                .plugins
                .is_disabled(&cargo("noisy-crate"), &Spellings::default())
        );

        assert_eq!(
            config.plugins.used,
            vec![
                UseEntry::global(PluginRef::new("cargo", "everywhere")),
                UseEntry::scoped(PluginRef::new("cargo", "scoped"), PathBuf::from("/ws/a")),
            ]
        );
        assert_eq!(
            names(config.plugins.used_in(Path::new("/ws/a"))),
            vec!["everywhere", "scoped"]
        );
        assert_eq!(
            names(config.plugins.used_in(Path::new("/ws/other"))),
            vec!["everywhere"]
        );

        // Entries survive a round trip through the config file.
        let reparsed = parse_config(&toml::to_string_pretty(&config).unwrap());
        assert_eq!(reparsed.plugins, config.plugins);
    }

    #[test]
    fn use_entries_apply_in_every_worktree_of_their_repository() {
        let tmp = tempfile::tempdir().unwrap();
        let main = tmp.path().join("main");
        let worktree = tmp.path().join("task");
        let admin = main.join(".git/worktrees/task");
        fs::create_dir_all(&admin).unwrap();
        fs::create_dir_all(main.join(".git/objects")).unwrap();
        fs::create_dir_all(main.join(".git/refs")).unwrap();
        fs::write(main.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(admin.join("HEAD"), "ref: refs/heads/task\n").unwrap();
        fs::write(admin.join("commondir"), "../..\n").unwrap();
        fs::create_dir_all(main.join("tools")).unwrap();
        fs::create_dir_all(worktree.join("tools")).unwrap();
        fs::write(
            worktree.join(".git"),
            format!("gitdir: {}\n", admin.display()),
        )
        .unwrap();

        let recorded = UseEntry::in_workspace(PluginRef::new("cargo", "foo"), &worktree);
        assert!(recorded.is_repository());
        let mut config = Config::default();
        config.plugins.used = vec![
            recorded,
            UseEntry::in_workspace(PluginRef::new("cargo", "tool"), &main.join("tools")),
            UseEntry::scoped(PluginRef::new("cargo", "legacy"), main.clone()),
        ];

        let text = toml::to_string_pretty(&config).unwrap();
        assert_eq!(text.matches("path = ").count(), 1, "{text}");
        assert_eq!(parse_config(&text).plugins, config.plugins);
        assert_eq!(
            config.plugins.used_in(&worktree),
            vec![
                &PluginRef::new("cargo", "foo"),
                &PluginRef::new("cargo", "legacy")
            ]
        );
        assert_eq!(
            config.plugins.used_in(&worktree.join("tools")),
            vec![&PluginRef::new("cargo", "tool")]
        );

        fs::remove_file(worktree.join(".git")).unwrap();
        fs::remove_dir_all(&worktree).unwrap();
        assert_eq!(
            config.plugins.used_in(&main),
            vec![
                &PluginRef::new("cargo", "foo"),
                &PluginRef::new("cargo", "legacy")
            ]
        );
        assert_eq!(
            config.plugins.used_in(&main.join("tools")),
            vec![&PluginRef::new("cargo", "tool")]
        );
        if !tmp.path().ancestors().any(|a| a.join(".git").exists()) {
            assert!(config.plugins.used_in(tmp.path()).is_empty());
        }
    }

    #[test]
    fn a_use_entry_with_unknown_or_conflicting_fields_is_rejected() {
        for entry in [
            r#"{ name = "foo", repository = "/r/.git", paths = "tools" }"#,
            r#"{ name = "foo", repository = "/r/.git", workspace = "/r/tools" }"#,
            r#"{ name = "foo", workspace = "/r", typo = true }"#,
        ] {
            let toml = format!("[plugins]\nuse = [{entry}]\n");
            assert!(toml::from_str::<RawConfig>(&toml).is_err(), "{entry}");
        }
    }

    /// A bare `disable` entry turns off every plugin of its name, whichever
    /// package manager offers it: turning off too much is the safe way to be
    /// wrong. A qualified one turns off only its own.
    #[test]
    fn a_bare_disable_names_every_plugin_of_its_name() {
        let config = parse_config(indoc! {r#"
            [plugins]
            disable = ["noisy", { pm = "npm", name = "quiet" }]
        "#});
        let id = crate::pm::PackageId::any_version;
        assert!(
            config
                .plugins
                .is_disabled(&id(crate::pm::CARGO_PM, "noisy"), &Spellings::default())
        );
        assert!(config.plugins.is_disabled(
            &id("symposium-recommendations", "noisy"),
            &Spellings::default()
        ));
        assert!(
            config
                .plugins
                .is_disabled(&id("npm", "quiet"), &Spellings::default())
        );
        assert!(
            !config
                .plugins
                .is_disabled(&id(crate::pm::CARGO_PM, "quiet"), &Spellings::default())
        );
    }

    /// Consent must stay with the original PM even in a workspace where
    /// only a different PM offers the name. Reject ambiguous legacy entries.
    #[test]
    fn named_grants_require_a_package_manager() {
        let dir = tempfile::tempdir().unwrap();
        for grant in [
            r#"auto-enable = ["widget"]"#,
            r#"auto-enable = [{ name = "widget" }]"#,
            r#"use = ["widget"]"#,
            r#"use = [{ name = "widget", workspace = "/ws" }]"#,
            r#"use = [{ name = "widget", repository = "/ws/.git" }]"#,
        ] {
            fs::write(
                dir.path().join("config.toml"),
                format!("[plugins]\n{grant}"),
            )
            .unwrap();
            let (config, error) = load_config_from(dir.path());
            assert!(config.plugins.auto_enable.is_empty());
            assert!(config.plugins.used.is_empty());
            let error = error.unwrap();
            assert!(error.contains("requires a package manager"), "{error}");
            assert!(error.contains("widget"), "{error}");
        }
    }

    /// A writer that forgets the PM must fail before replacing valid config.
    #[test]
    fn saving_a_bare_approval_leaves_the_config_intact() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let original = "[plugins]\ndisable = [\"widget\"]\n";
        fs::write(&path, original).unwrap();
        let mut sym = Symposium::from_dir(dir.path());
        sym.config
            .plugins
            .auto_enable
            .push(PluginRef::bare("other"));
        let error = sym.save_config().unwrap_err();
        assert!(error.to_string().contains("auto-enable"), "{error}");
        assert_eq!(fs::read_to_string(path).unwrap(), original);
    }

    #[test]
    fn entries_are_written_as_they_were_read() {
        let config = parse_config(indoc! {r#"
            [plugins]
            auto-enable = [{ pm = "cargo", name = "widget-lib" }, { pm = "npm", name = "left-pad" }]
            disable = ["noisy-crate", { pm = "cargo", name = "quiet-crate" }]
            use = [
                { pm = "cargo", name = "everywhere" },
                { pm = "cargo", name = "scoped", workspace = "/ws/a" },
                { pm = "npm", name = "is-even" },
            ]
        "#});
        let written: toml::Table =
            toml::from_str(&toml::to_string_pretty(&config).unwrap()).unwrap();
        let plugins = &written["plugins"];
        let table =
            |s: &str| toml::from_str::<toml::Value>(&format!("x = {s}")).unwrap()["x"].clone();
        assert_eq!(
            plugins["auto-enable"],
            toml::Value::Array(vec![
                table(r#"{ pm = "cargo", name = "widget-lib" }"#),
                table(r#"{ pm = "npm", name = "left-pad" }"#),
            ])
        );
        assert_eq!(
            plugins["disable"],
            toml::Value::Array(vec![
                "noisy-crate".into(),
                table(r#"{ pm = "cargo", name = "quiet-crate" }"#),
            ])
        );
        let used = plugins["use"].as_array().unwrap();
        assert_eq!(used[0], table(r#"{ pm = "cargo", name = "everywhere" }"#));
        assert_eq!(
            used[1],
            table(r#"{ pm = "cargo", name = "scoped", workspace = "/ws/a" }"#)
        );
        assert_eq!(used[2]["pm"], "npm".into());

        assert_eq!(
            parse_config(&toml::to_string_pretty(&config).unwrap()).plugins,
            config.plugins
        );
    }

    /// A mistyped key in a `[plugins]` table is an error, not dropped: a
    /// misspelled `workspace` would otherwise make a scoped entry global.
    #[test]
    fn an_unknown_key_in_a_plugins_table_is_an_error() {
        for toml in [
            "[plugins]\nuse = [{ name = \"x\", workspce = \"/a\" }]",
            "[plugins]\ndisable = [{ name = \"x\", workspace = \"/a\" }]",
        ] {
            assert!(toml::from_str::<RawConfig>(toml).is_err(), "{toml}");
        }
    }

    /// Leaving out `pm` in a table is the same as a bare string.
    #[test]
    fn a_table_without_pm_is_a_bare_name() {
        let config = parse_config(indoc! {r#"
            [plugins]
            disable = [{ name = "noisy-crate" }]
        "#});
        assert_eq!(config.plugins.disable[0], PluginRef::bare("noisy-crate"));
    }

    #[test]
    fn auto_enable_wildcard_matches_every_name() {
        let id = crate::pm::PackageId::any_version;
        let deps = [id(crate::pm::CARGO_PM, "widget"), id("npm", "widget")];
        // A wildcard is the same entry in either spelling, and survives a
        // round trip as itself.
        for spelling in [r#""*""#, r#"{ name = "*" }"#] {
            let config = parse_config(&format!("[plugins]\nauto-enable = [{spelling}]\n"));
            assert!(
                config
                    .plugins
                    .is_auto_enabled(&deps[0], &Spellings::default())
            );
            assert!(
                config
                    .plugins
                    .is_auto_enabled(&deps[1], &Spellings::default())
            );
            let reparsed = parse_config(&toml::to_string_pretty(&config).unwrap());
            assert_eq!(reparsed.plugins, config.plugins);
        }
        let config = parse_config("[plugins]\nauto-enable = [{ pm = \"npm\", name = \"*\" }]\n");
        assert!(
            config
                .plugins
                .is_auto_enabled(&deps[1], &Spellings::default())
        );
        assert!(
            !config
                .plugins
                .is_auto_enabled(&deps[0], &Spellings::default())
        );
    }

    #[test]
    fn resolve_logs_dir_uses_xdg_state_home() {
        const CHILD_ROOT: &str = "SYMPOSIUM_LOG_PATH_TEST_ROOT";
        if let Some(root) = env::var_os(CHILD_ROOT) {
            let root = PathBuf::from(root);
            assert_eq!(
                resolve_logs_dir(&root),
                root.join("state").join("symposium").join("logs")
            );
            std::fs::write(root.join("checked"), "").unwrap();
            return;
        }

        let tmp = tempfile::tempdir().unwrap();
        let xdg_state = tmp.path().join("state");
        std::fs::create_dir_all(&xdg_state).unwrap();
        let before = (env::var_os("XDG_STATE_HOME"), env::var_os("SYMPOSIUM_HOME"));
        // Configure only the child. In-process mutation cannot exclude native
        // environment readers in the parallel Unix test harness.
        let output = std::process::Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                "config::tests::resolve_logs_dir_uses_xdg_state_home",
                "--nocapture",
            ])
            .env(CHILD_ROOT, tmp.path())
            .env("XDG_STATE_HOME", &xdg_state)
            .env_remove("SYMPOSIUM_HOME")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "child failed with {}\nstdout:\n{}\nstderr:\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            tmp.path().join("checked").is_file(),
            "child must execute the log-path assertion\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            (env::var_os("XDG_STATE_HOME"), env::var_os("SYMPOSIUM_HOME")),
            before,
            "the parent environment must remain unchanged"
        );
    }

    /// Ids route by name, so a configured package manager cannot take a name
    /// another package manager or a registry has, and the name must be a plain
    /// identifier. Such a config is an error, as an unparseable one is, rather
    /// than one entry silently shadowing another.
    #[test]
    fn a_package_manager_name_must_be_free_and_plain() {
        let check = |toml: &str| {
            toml::from_str::<RawConfig>(toml)
                .unwrap()
                .validate()
                .map(|_| ())
        };
        let pm = |name: &str| format!("[[package-manager]]\nname = {name:?}\ncommand = \"x\"\n");

        // Consent for one registry must never enable a second source.
        let registry = |name: &str| format!("[[registry]]\nname = {name:?}\npath = \"plugins\"\n");
        for name in [
            "cargo",
            "user-plugins",
            "symposium-recommendations",
            WORKSPACE_PM,
        ] {
            assert!(check(&registry(name)).is_err(), "{name}");
        }
        assert!(check(&registry("local")).is_ok());
        assert!(check(&registry("mine").repeat(2)).is_err());
        assert!(check(&format!("{}{}", pm("npm"), pm("pypi"))).is_ok());
        assert!(check(&pm("cargo")).is_ok(), "replaces the built-in cargo");
        assert!(check(&format!("{}{}", pm("npm"), pm("npm"))).is_err());
        assert!(check(&pm("user-plugins")).is_err());
        assert!(
            check(&format!(
                "[defaults]\nsymposium-audits = true\n{}",
                pm("symposium-audits")
            ))
            .is_err()
        );
        assert!(
            check(&format!(
                "[[registry]]\nname = \"mine\"\npath = \"mine\"\n{}",
                pm("mine")
            ))
            .is_err()
        );
        assert!(
            check(&format!(
                "[defaults]\nuser-plugins = false\n{}",
                pm("user-plugins")
            ))
            .is_ok()
        );
        for bad in ["", "../x", "/abs", "a:b"] {
            assert!(check(&pm(bad)).is_err(), "{bad:?}");
        }
        assert!(
            toml::from_str::<RawConfig>("[[package-manager]]\nname = \"npm\"\ncomand = \"x\"\n")
                .is_err(),
            "a misspelled key is an error, not ignored"
        );
    }
}
