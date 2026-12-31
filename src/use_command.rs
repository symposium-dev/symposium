//! `symposium use`: explicit plugin enablement.
//!
//! Enablement is the consent axis: the workspace and the configured
//! registries are trust roots, but a dependency is not, so a plugin embedded
//! in a dependency runs only once the user says so. `use` is the durable,
//! by-name form of that decision — it writes a [`UseEntry`] into `[plugins]
//! use`, scoped to the current workspace by default or to every workspace
//! with `--global`.
//!
//! It is also what wakes a *dormant* registry plugin (one whose manifest
//! names no dependency, so nothing else would ever gate it on —
//! [`PluginManifest::requires_use`](crate::plugins::PluginManifest::requires_use)).
//!
//! `use` only adds to what *may* run; activation predicates still decide
//! when it applies. `--remove` is the inverse, and re-syncs so the plugin's
//! skills are reaped straight away.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use symposium_install::UpdateLevel;

use crate::config::{Symposium, UseEntry};
use crate::discovery::Names;
use crate::plugins::Plugin;
use crate::pm::{PackageId, PmRegistry, Workspace};
use crate::report::ReportEvent;
use crate::repository::RepoPath;

/// Every plugin a name could mean, from the nearest place that has one.
///
/// Registry plugins first, then the workspace's dependencies, the order a bare
/// `use` entry is read in ([`Names`](crate::discovery::Names)); then a search of
/// the ecosystem transports, which is how `use` names a package the workspace
/// does not depend on yet. The first with a match answers. So waking a
/// recommendation, or enabling a dependency, never reaches the network, and a
/// crates.io crate that happens to share a recommendation's name does not make
/// the name ambiguous.
///
/// Several matches within one are an ambiguity the user resolves with `--pm`,
/// which narrows each.
async fn candidates(
    names: &Names<'_>,
    registry: &[Plugin],
    pms: &PmRegistry,
    name: &str,
    pm: Option<&str>,
) -> Result<Vec<Candidate>> {
    let mut found = names.nearest(name, pm).await.map_err(anyhow::Error::msg)?;
    if found.is_empty() {
        found = crate::discovery::available(pms, name, pm, UpdateLevel::Check)
            .await
            .map_err(anyhow::Error::msg)?;
    }
    Ok(found
        .iter()
        .map(|id| match registry.iter().find(|p| p.canonical == *id) {
            Some(p) => Candidate::new(id, p.manifest.requires_use, true),
            None => Candidate::new(id, false, false),
        })
        .collect())
}

struct Candidate {
    id: PackageId,
    /// A dormant registry plugin: `use` is exactly its wake-up call.
    dormant: bool,
    /// Offered by a trust root, so it is already enabled unless dormant.
    trusted: bool,
}

impl Candidate {
    fn new(id: &PackageId, dormant: bool, trusted: bool) -> Self {
        Self {
            id: PackageId::any_version(&id.pm, &id.name),
            dormant,
            trusted,
        }
    }
}

/// Record an enablement for `name` and sync so its skills install now.
pub async fn use_plugin(
    sym: &mut Symposium,
    cwd: &Path,
    name: &str,
    global: bool,
    update: UpdateLevel,
) -> Result<()> {
    let deps = sym.workspace(cwd);
    use_in(sym, &deps, name, global, update).await
}

async fn use_in(
    sym: &mut Symposium,
    deps: &Arc<Workspace>,
    name: &str,
    global: bool,
    update: UpdateLevel,
) -> Result<()> {
    let pms = deps.pms();
    let registry = crate::plugins::load_registry(sym).await;
    let lookup = Names::new(&registry.plugins, deps.dep_ids().await, pms);
    let mut matches = candidates(&lookup, &registry.plugins, pms, name, None).await?;
    let chosen = match matches.len() {
        0 => bail!("no package named `{name}` (try `symposium search {name}`)"),
        1 => matches.remove(0),
        _ => bail!("`{name}` is offered by more than one package manager"),
    };
    let id = pms.identity(&chosen.id).await?;

    // `disable` outranks every way of enabling a plugin, `use` included, so
    // recording an entry here would report success and then install nothing.
    // Re-enabling is dropping the `disable` entry first with `use --remove`,
    // a deliberate step rather than something `use` undoes on the user's behalf.
    if sym.config.plugins.is_disabled(pms, &chosen.id).await {
        if sym.config.plugins.disable.iter().any(|entry| entry == "*") {
            bail!(
                "`{name}` is disabled by `\"*\"` in `[plugins] disable`; remove that entry to enable it"
            );
        }
        bail!(
            "`{name}` is disabled in `[plugins] disable`; `symposium use {name} --remove` drops that entry"
        );
    }

    // Trust roots are already enabled, except dormant plugins and global installs.
    if chosen.trusted && !chosen.dormant && !global {
        tracing::info!(
            report = %ReportEvent::Info {
                message: format!(
                    "`{name}` is already available from registry `{}`; nothing to enable",
                    chosen.id.pm
                ),
            },
        );
        return Ok(());
    }

    // A revocation outranks `use` just as `disable` does: the entry would
    // report success and load nothing. Checked against the release that would
    // load, the same check every load route makes.
    if !chosen.trusted {
        let audits = crate::audits::AuditIndex::configured(sym);
        for plugin in pms.load_plugin(&chosen.id, UpdateLevel::Check).await {
            if let Some(revocation) = audits.revocation(pms, &plugin.canonical).await {
                bail!("`{name}` is {revocation}; it cannot be enabled");
            }
        }
    }

    let workspace_root = deps.root().await.map(Path::to_path_buf);
    if !global && let Err(e) = deps.require_info().await {
        bail!("{e}; pass --global to enable `{name}` everywhere");
    }

    let recorded = &chosen.id.name;
    let entry = match &workspace_root {
        _ if global => UseEntry::global(recorded.clone()),
        Some(root) => UseEntry::in_workspace(recorded.clone(), root),
        None => unreachable!("checked above"),
    };

    let mut matching = Vec::new();
    for (index, e) in sym.config.plugins.used.iter().enumerate() {
        if in_scope(e, global, workspace_root.as_deref())
            && names(pms, &registry.plugins, e.name(), name, Some(&id)).await
        {
            matching.push(index);
        }
    }
    let worktrees = entry.is_repository();
    let replaceable = |e: &UseEntry| worktrees && !e.is_repository();
    let already_enabled = matching
        .iter()
        .any(|&index| !replaceable(&sym.config.plugins.used[index]));
    if already_enabled {
        tracing::info!(
            report = %ReportEvent::Info {
                message: format!("`{name}` is already enabled; nothing changed"),
            },
        );
    } else {
        for &index in matching.iter().rev() {
            sym.config.plugins.used.remove(index);
        }
        sym.config.plugins.used.push(entry);
        sym.save_config().context("failed to write user config")?;
        tracing::info!(
            report = %ReportEvent::PluginEnabled {
                name: recorded.clone(),
                global,
                worktrees,
            },
        );
    }

    // Install now rather than waiting for the next sync.
    if workspace_root.is_some() {
        crate::sync::sync(sym, deps, update).await?;
    } else {
        crate::sync::sync_user_plugins(sym, deps, update, &BTreeSet::new()).await?;
    }
    Ok(())
}

/// Drop a previously recorded enablement and re-sync so the plugin's skills
/// are reaped now.
///
/// The consent prompt's answer for the name, its `auto-enable` or `disable`
/// entry, has no scope and is dropped too, so the dependency is offered again.
/// Finding no entry at all is an error rather than a silent success.
pub async fn remove_plugin(
    sym: &mut Symposium,
    cwd: &Path,
    name: &str,
    global: bool,
    update: UpdateLevel,
) -> Result<()> {
    let deps = sym.workspace(cwd);
    let workspace_root = deps.root().await.map(Path::to_path_buf);
    let pms = deps.pms();
    let registry = crate::plugins::load_registry(sym).await;
    let found = pms
        .find(&registry.plugins, name, UpdateLevel::Check)
        .await
        .ok();
    let id = match &found {
        Some(found) => pms.identity(found).await.ok(),
        None => None,
    };

    let used = std::mem::take(&mut sym.config.plugins.used);
    let before = used.len();
    let mut removed_global = Vec::new();
    for entry in used {
        let remove = in_scope(&entry, global, workspace_root.as_deref())
            && names(pms, &registry.plugins, entry.name(), name, id.as_ref()).await;
        if !remove {
            sym.config.plugins.used.push(entry);
        } else if entry.is_global() {
            removed_global.push(entry.name().to_owned());
        }
    }
    let removed_use = sym.config.plugins.used.len() != before;

    let mut answered: Vec<PackageId> = found.iter().cloned().collect();
    for dep in deps.dep_ids().await {
        let dep = PackageId::any_version(&dep.pm, &dep.name);
        if !answered.contains(&dep)
            && crate::config::names_match(pms, std::iter::once(name), &dep)
                .await
                .unwrap_or(false)
        {
            answered.push(dep);
        }
    }
    let plugins = &mut sym.config.plugins;
    let mut forgotten = BTreeSet::new();
    for (list, key) in [
        (&mut plugins.auto_enable, "auto-enable"),
        (&mut plugins.disable, "disable"),
    ] {
        for entry in std::mem::take(list) {
            if answer_names(pms, &entry, name, &answered).await {
                forgotten.insert(key);
            } else {
                list.push(entry);
            }
        }
    }

    if !removed_use && forgotten.is_empty() {
        let scope = if global { "--global" } else { "this workspace" };
        bail!(
            "no `use` entry for `{name}` ({scope}), nor an `auto-enable` or `disable` one; see `symposium status`"
        );
    }
    sym.save_config().context("failed to write user config")?;
    for stored in &removed_global {
        crate::state::forget_trial_use(sym.config_dir(), stored);
    }
    if removed_use {
        tracing::info!(
            report = %ReportEvent::PluginRemoved {
                name: name.to_string(),
                global,
                worktrees: !global
                    && workspace_root
                        .as_deref()
                        .is_some_and(|root| RepoPath::of(root).is_some()),
            },
        );
    }
    for key in &forgotten {
        tracing::info!(
            report = %ReportEvent::Info {
                message: format!("removed `{name}` from `[plugins] {key}`"),
            },
        );
    }

    let registry_plugin = match &id {
        Some(id) => registry_plugin_of(pms, &registry.plugins, id)
            .await
            .ok()
            .flatten(),
        None => None,
    };
    let mut disabled = match (registry_plugin, &found) {
        (Some(plugin), _) => crate::sync::declared_mcp_servers([plugin]),
        (None, Some(found)) => {
            crate::sync::declared_mcp_servers(&pms.load_plugin(found, UpdateLevel::None).await)
        }
        (None, None) => BTreeSet::new(),
    };
    if !forgotten.is_empty() {
        for dep in answered.iter().filter(|dep| Some(*dep) != found.as_ref()) {
            disabled.extend(crate::sync::declared_mcp_servers(
                &pms.load_plugin(dep, UpdateLevel::None).await,
            ));
        }
    }
    if workspace_root.is_some() {
        crate::sync::sync_disabling(sym, &deps, update, &disabled).await?;
    } else {
        crate::sync::sync_user_plugins(sym, &deps, update, &disabled).await?;
    }
    Ok(())
}

async fn registry_plugin_of<'a>(
    pms: &PmRegistry,
    plugins: &'a [Plugin],
    id: &PackageId,
) -> Result<Option<&'a Plugin>> {
    for plugin in plugins {
        if pms.identity(&plugin.canonical).await? == *id {
            return Ok(Some(plugin));
        }
    }
    Ok(None)
}

/// Does the `auto-enable` or `disable` entry `entry` name one of the packages
/// `answered` that `name` resolved to, compared the way those lists are? `"*"`
/// names no package in particular, so it is never one to drop.
async fn answer_names(pms: &PmRegistry, entry: &str, name: &str, answered: &[PackageId]) -> bool {
    if entry == "*" {
        return false;
    }
    if entry == name {
        return true;
    }
    for id in answered {
        if crate::config::names_match(pms, std::iter::once(entry), id)
            .await
            .unwrap_or(false)
        {
            return true;
        }
    }
    false
}

fn in_scope(entry: &UseEntry, global: bool, workspace_root: Option<&Path>) -> bool {
    if entry.is_global() {
        global
    } else {
        !global && workspace_root.is_some_and(|root| entry.applies_in(root))
    }
}

/// Does the `use` entry `entry` name the package `id` that `name` resolved
/// to? An entry or a name that no package manager has matches only as written.
async fn names(
    pms: &PmRegistry,
    plugins: &[Plugin],
    entry: &str,
    name: &str,
    id: Option<&PackageId>,
) -> bool {
    entry == name
        || (id.is_some()
            && pms
                .identify(plugins, entry, UpdateLevel::Check)
                .await
                .ok()
                .as_ref()
                == id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pm::{PackageManager, PluginKind, PmInstance, UnvalidatedPlugin};
    use std::sync::atomic::Ordering;

    #[tokio::test]
    async fn use_finds_cached_packages_before_searching() {
        let (cargo, network) = crate::test_utils::FakeCargo::instance(&["widget-lib"], &[]);
        let pms = PmRegistry::new(vec![cargo]);
        let names = Names::new(&[], &[], &pms);
        let found = candidates(&names, &[], &pms, "widget_lib", None)
            .await
            .unwrap();
        assert_eq!(found.len(), 1, "a cached package must be usable offline");
        assert_eq!(found[0].id, PackageId::any_version("cargo", "widget-lib"));
        assert_eq!(network.load(Ordering::SeqCst), 0);
    }

    struct UnrelatedPm;

    #[async_trait::async_trait]
    impl PackageManager for UnrelatedPm {
        fn name(&self) -> &str {
            "unrelated"
        }

        async fn load_plugin(
            &self,
            _: &PackageId,
            _: UpdateLevel,
        ) -> Result<Vec<UnvalidatedPlugin>> {
            unreachable!("a qualified lookup must not load from another PM")
        }

        async fn search(&self, _: &str) -> Result<Vec<crate::pm::PluginInfo>> {
            panic!("a qualified lookup must not search another PM")
        }
    }

    #[tokio::test]
    async fn use_searches_only_the_selected_package_manager() {
        let (cargo, network) = crate::test_utils::FakeCargo::instance(&[], &["widget-lib"]);
        let unrelated = PmInstance::new(
            "unrelated",
            false,
            PluginKind::Package,
            Box::new(UnrelatedPm),
        );
        let pms = PmRegistry::new(vec![unrelated, cargo]);
        let names = Names::new(&[], &[], &pms);
        let found = candidates(&names, &[], &pms, "widget_lib", Some("cargo"))
            .await
            .unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, PackageId::any_version("cargo", "widget-lib"));
        assert_eq!(network.load(Ordering::SeqCst), 1);
    }
}

#[cfg(test)]
#[path = "use_command/tests.rs"]
mod integration_tests;
