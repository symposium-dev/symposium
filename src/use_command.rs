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

use crate::config::{PluginRef, Symposium, UseEntry};
use crate::discovery::Names;
use crate::plugins::Plugin;
use crate::pm::{PackageId, PmRegistry, Workspace};
use crate::report::ReportEvent;
use crate::repository::RepoPath;

/// Every plugin a name could mean, from the nearest place that has one.
///
/// Look in registries, then workspace dependencies, then other packages.
/// Only the last step can search the network. `--pm` narrows every step.
async fn candidates(
    names: &Names<'_>,
    registry: &[Plugin],
    pms: &PmRegistry,
    name: &str,
    pm: Option<&str>,
) -> Result<Vec<Candidate>> {
    let mut found = names.nearest(name, pm).await.map_err(anyhow::Error::msg)?;
    if found.is_empty() {
        for inst in pms
            .instances()
            .filter(|inst| !inst.trusted && pm.is_none_or(|pm| pm == inst.name))
        {
            if let Some(id) = inst.find(name, UpdateLevel::Check).await {
                found.push(id);
            } else if inst.has_failed() {
                // A failed lookup cannot establish that a competing name is absent.
                bail!("could not look up `{name}` with `{}`", inst.name);
            }
        }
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
///
/// `pm` picks between package managers when more than one offers the name.
pub async fn use_plugin(
    sym: &mut Symposium,
    cwd: &Path,
    name: &str,
    pm: Option<&str>,
    global: bool,
    update: UpdateLevel,
) -> Result<()> {
    let deps = sym.workspace(cwd);
    use_in(sym, &deps, name, pm, global, update).await
}

async fn use_in(
    sym: &mut Symposium,
    deps: &Arc<Workspace>,
    name: &str,
    pm: Option<&str>,
    global: bool,
    update: UpdateLevel,
) -> Result<()> {
    let pms = deps.pms();
    sym.validate_disable_managers(pms)?;
    let registry = crate::plugins::load_registry(sym).await;
    // A missing registry must never turn a bare query into consent for
    // an identically named dependency.
    if pm.is_none()
        && let Some(source) = registry.unreadable_registries.first()
    {
        bail!(
            "could not read all of registry `{source}`; select the source of `{name}` with `--pm`"
        );
    }
    let names = Names::new(&registry.plugins, deps.dep_ids().await, pms);
    let mut found = candidates(&names, &registry.plugins, pms, name, pm).await?;

    let chosen = match found.len() {
        0 => match pm {
            Some(pm) => bail!("no package manager `{pm}` offers `{name}`"),
            None => bail!("no package named `{name}` (try `symposium search {name}`)"),
        },
        1 => found.remove(0),
        _ => {
            let mut msg = format!("`{name}` is offered by more than one package manager:\n");
            for c in &found {
                msg.push_str(&format!("  --pm {}\n", c.id.pm));
            }
            msg.push_str("pick one with `--pm <name>`");
            bail!(msg);
        }
    };

    if pm.is_none()
        && !chosen.trusted
        && let Some(failed) = pms.instances().find(|i| !i.trusted && i.has_failed())
    {
        bail!(
            "could not check `{}` for `{name}`; select its package manager with `--pm`",
            failed.name
        );
    }

    // `disable` outranks every way of enabling a plugin, `use` included, so
    // recording an entry here would report success and then install nothing.
    // Re-enabling is dropping the `disable` entry, which is a deliberate edit
    // rather than something `use` undoes on the user's behalf.
    let mut spellings = names.spellings(&sym.config.plugins).await;
    names
        .spell(&sym.config.plugins, &chosen.id, &mut spellings)
        .await;
    if sym.config.plugins.is_disabled(&chosen.id, &spellings) {
        let manager = pm.map_or(String::new(), |pm| format!(" --pm {pm}"));
        bail!(
            "`{name}` is disabled in `[plugins] disable`; remove that entry to enable it again \
             (`symposium use {name} --remove{manager}` for a matching entry)"
        );
    }

    // Trust roots are already enabled, except dormant plugins and global installs.
    if chosen.trusted && !chosen.dormant && !global {
        tracing::info!(
            report = %ReportEvent::Info {
                message: format!(
                    "`{name}` is already available from registry `{}`; nothing to enable \
                     (pass `--pm` to name a package of another package manager)",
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

    let plugin = PluginRef::new(&chosen.id.pm, &chosen.id.name);
    let recorded = plugin.to_string();
    let entry = match &workspace_root {
        _ if global => UseEntry::global(plugin),
        Some(root) => UseEntry::in_workspace(plugin, root),
        None => unreachable!("checked above"),
    };

    let worktrees = entry.is_repository();
    let mut matching = Vec::new();
    for (index, e) in sym.config.plugins.used.iter().enumerate() {
        if !in_scope(e, global, workspace_root.as_deref()) {
            continue;
        }
        if entry_names(pms, e, &chosen.id.name, Some(&chosen.id.pm)).await {
            matching.push(index);
        }
    }
    if let [index] = matching.as_slice()
        && sym.config.plugins.used[*index] == entry
    {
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
        crate::sync::sync_user_plugins(sym, deps, update, &BTreeSet::new(), &BTreeSet::new())
            .await?;
    }
    Ok(())
}

/// Drop a previously recorded enablement and re-sync so the plugin's skills
/// are reaped now.
///
/// The scope must match: without `--global` this removes the entry recorded
/// for the current workspace, with it the unscoped entry. `pm` narrows the removal to one
/// package manager's entry when several name the same plugin.
/// The consent prompt's answer for the name, its `auto-enable` or `disable`
/// entry, has no scope and is dropped too, so the dependency is offered again.
/// Finding no entry at all is an error rather than a silent success.
pub async fn remove_plugin(
    sym: &mut Symposium,
    cwd: &Path,
    name: &str,
    pm: Option<&str>,
    global: bool,
    update: UpdateLevel,
) -> Result<()> {
    let deps = sym.workspace(cwd);
    let workspace_root = deps.root().await.map(Path::to_path_buf);
    let pms = deps.pms();
    let registry = crate::plugins::load_registry(sym).await;
    let dep_ids = deps.dep_ids().await;
    let names = Names::new(&registry.plugins, dep_ids, pms);

    // Removal also covers consent decisions for dependencies behind a
    // registry match. Batch comparisons and keep exact matches usable
    // even if one of the PMs cannot compare aliases.
    let request = PluginRef {
        pm: pm.map(str::to_owned),
        name: name.to_owned(),
    };
    // Compare against the saved decisions too. The dependency may have
    // disappeared, or the user may be revoking it from another workspace.
    let plugins = &sym.config.plugins;
    let decisions: Vec<_> = plugins
        .auto_enable
        .iter()
        .chain(&plugins.disable)
        .filter(|entry| entry.name != "*")
        .filter_map(|entry| Some(PackageId::any_version(entry.pm.as_ref()?, &entry.name)))
        .collect();
    let ids = registry
        .plugins
        .iter()
        .map(|p| &p.canonical)
        .chain(dep_ids)
        .chain(&decisions);
    let mut spellings = crate::config::Spellings::default();
    spellings
        .resolve(pms, std::iter::once(&request), ids.clone())
        .await;
    let mut answered: BTreeSet<_> = ids
        .filter(|id| name != "*" && spellings.names(&request, id))
        .map(|id| pms.identity(id))
        .collect();

    let used = std::mem::take(&mut sym.config.plugins.used);
    let before = used.len();
    let mut removed_global = Vec::new();
    let mut withdrawn = BTreeSet::new();
    for entry in used {
        let remove = in_scope(&entry, global, workspace_root.as_deref())
            && entry_names(pms, &entry, name, pm).await;
        if !remove {
            sym.config.plugins.used.push(entry);
            continue;
        }
        let plugin = names.resolve(entry.plugin()).await;
        if let Some(pm) = plugin.pm {
            let id = PackageId::any_version(pm, plugin.name);
            withdrawn.insert(id.clone());
            answered.insert(id);
        }
        if entry.is_global() && entry.plugin.pm.as_deref() == Some("user-plugins") {
            removed_global.push(entry.plugin.name);
        }
    }
    let removed_use = sym.config.plugins.used.len() != before;

    let plugins = &mut sym.config.plugins;
    spellings
        .resolve(
            pms,
            plugins.auto_enable.iter().chain(&plugins.disable),
            answered.iter(),
        )
        .await;
    let mut forgotten = BTreeSet::new();
    for (list, key) in [
        (&mut plugins.auto_enable, "auto-enable"),
        (&mut plugins.disable, "disable"),
    ] {
        let before = list.len();
        list.retain(|entry| {
            let keep = entry.name == "*"
                || pm.is_some_and(|pm| entry.pm.as_deref() != Some(pm))
                || (entry.name != name && !answered.iter().any(|id| spellings.names(entry, id)));
            if !keep
                && key == "auto-enable"
                && let Some(owner) = &entry.pm
            {
                withdrawn.insert(PackageId::any_version(owner, &entry.name));
            }
            keep
        });
        if list.len() != before {
            forgotten.insert(key);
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

    let mut disabled = BTreeSet::new();
    for id in &withdrawn {
        let local: Vec<_> = registry
            .plugins
            .iter()
            .filter(|plugin| pms.identity(&plugin.canonical) == *id)
            .collect();
        if local.is_empty() {
            disabled.extend(crate::sync::declared_mcp_servers(
                &pms.load_plugin(id, UpdateLevel::None).await,
            ));
        } else {
            disabled.extend(crate::sync::declared_mcp_servers(local));
        }
    }
    if workspace_root.is_some() {
        crate::sync::sync_disabling(sym, &deps, update, &disabled, &withdrawn).await?;
    } else {
        crate::sync::sync_user_plugins(sym, &deps, update, &disabled, &withdrawn).await?;
    }
    Ok(())
}

fn in_scope(entry: &UseEntry, global: bool, workspace_root: Option<&Path>) -> bool {
    if entry.is_global() {
        global
    } else {
        !global && workspace_root.is_some_and(|root| entry.applies_in(root))
    }
}

/// Exact revocation works even if the package manager is unavailable.
async fn entry_names(pms: &PmRegistry, entry: &UseEntry, name: &str, pm: Option<&str>) -> bool {
    let Some(owner) = entry.plugin().pm.as_deref() else {
        return false;
    };
    if entry.name() == "*" || pm.is_some_and(|pm| pm != owner) {
        return false;
    }
    entry.name() == name
        || pms
            .canonical_names(owner, &[entry.name().to_owned(), name.to_owned()])
            .await
            .is_ok_and(|names| names[0] == names[1])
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
