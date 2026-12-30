//! `symposium status`: the enablement report.
//!
//! Enablement answers *whether a plugin may run at all*; activation
//! predicates answer *when it applies*. This command reports both, one line
//! per plugin, each naming its enablement root — so it answers "why is
//! serde-skills here?" with "enabled via serde".
//!
//! Five states, matching the axis:
//!
//! - **active** — enabled and its predicates hold for this workspace. The
//!   root names the trust root: workspace membership, a configured registry,
//!   `[plugins] auto-enable`, or a `[plugins] use` entry.
//! - **dormant** — loaded but waiting: a registry plugin that names no
//!   dependency ([`requires_use`](crate::plugins::PluginManifest::requires_use)),
//!   one whose predicates don't currently hold, or a dependency named by `use`
//!   that offers no plugin.
//! - **candidate** — discovered in a dependency and awaiting consent. These
//!   are exactly what the [consent prompt](crate::discovery::prompt_for_consent)
//!   asks about.
//! - **declined** — recorded in `[plugins] disable`, the record of pruned
//!   nodes and declined discoveries.
//! - **revoked** — the [audits list](crate::audits) revokes this release or
//!   payload, for the stated reason. It is not loaded, whatever `use` or
//!   `auto-enable` say; only `disable` outranks it, in which case the plugin
//!   shows as declined.
//!
//! A dependency plugin's line also says what the audits list says about it —
//! audited, or not audited (and, when the list audits the package but this
//! payload cannot be digested, why) — in the same words as the consent
//! prompt and the `SessionStart` hint. An audit changes nothing about what
//! loads.

use std::path::Path;

use crate::pm::Workspace;
use anyhow::Result;
use std::sync::Arc;
use symposium_install::UpdateLevel;

use crate::audits::{Answer, AuditIndex, Verdict};
use crate::config::Symposium;
use crate::discovery::{DiscoveredPlugin, Enablement};
use crate::report::ReportEvent;

/// What enablement decided about one plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusState {
    /// Enabled, and its predicates hold here.
    Active,
    /// Loaded but not contributing: awaiting `use`, or predicates unmet.
    Dormant,
    /// Discovered in a dependency, awaiting consent.
    Candidate,
    /// Declined, via `[plugins] disable`.
    Declined,
    /// Revoked by the audits list.
    Revoked,
}

impl StatusState {
    /// The wire/report spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Dormant => "dormant",
            Self::Candidate => "candidate",
            Self::Declined => "declined",
            Self::Revoked => "revoked",
        }
    }
}

/// One line of the status report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusEntry {
    pub name: String,
    pub version: Option<String>,
    /// The enablement root, or — for the states that don't have one — why
    /// the plugin will not load.
    pub root: String,
    pub state: StatusState,
    pub format: Option<&'static str>,
    /// What the audits list says about a dependency plugin; `None` when no
    /// list was read, when it is revoked (a revoked line's root says so, a
    /// declined one stays declined) or not looked up: a trust root's plugin,
    /// a `use`d crate that is not cached yet or a dependency that offers no
    /// plugin, and a declined name discovery never saw.
    pub audit: Option<Verdict>,
}

/// Compute the enablement report for the workspace `deps` points at.
pub async fn workspace_status(
    sym: &Symposium,
    workspace: &Arc<Workspace>,
) -> Result<Vec<StatusEntry>> {
    let ws = workspace.require_info().await?;

    let mut entries = Vec::new();

    // Manifest plugins: workspace members and registry offerings. Both are
    // trust roots, so the only questions are the `use` gate for dormant
    // plugins and whether the predicates hold.
    let registry = crate::plugins::load_registry_with_workspace(sym, Some(ws)).await;
    let dep_ids = workspace.dep_ids().await;
    let pms = workspace.pms();
    let used = crate::discovery::used_plugins(sym, pms, &registry.plugins, &ws.root).await;
    let mut ctx = crate::predicate::PredicateContext::new(dep_ids)
        .with_workspace(Some(ws))
        .with_cwd(workspace.start())
        .with_used(&used);
    let mut shown = std::collections::HashSet::new();
    for parsed in &registry.plugins {
        if let Ok(id) = pms.identity(&parsed.canonical).await {
            shown.insert(id);
        }
        let root = if parsed.workspace_member {
            "workspace member".to_string()
        } else if parsed.manifest.requires_use && ctx.is_used(&parsed.canonical) {
            "`[plugins] use`".to_string()
        } else {
            format!("registry `{}`", parsed.canonical.pm)
        };
        let active = parsed.applies(&mut ctx);
        entries.push(StatusEntry {
            name: parsed.manifest.name.clone(),
            version: parsed.manifest.version.clone(),
            format: parsed.format(),
            root: if active || !parsed.manifest.requires_use {
                root
            } else {
                format!("{root} (dormant: awaiting `symposium use`)")
            },
            state: if active {
                StatusState::Active
            } else {
                StatusState::Dormant
            },
            audit: None,
        });
    }

    // Dependency-embedded plugins, with the decision the config made about
    // each. This is the same view the consent prompt works from.
    let discovery = crate::discovery::discover(sym, workspace, &registry).await;
    for found in discovery
        .active
        .iter()
        .chain(&discovery.auto_enabled)
        .chain(&discovery.candidates)
        .chain(&discovery.declined)
        .chain(&discovery.revoked)
    {
        let identity = pms.identity(&found.id).await.ok();
        let active = identity
            .as_ref()
            .is_some_and(|id| discovery.loaded.contains(id));
        shown.extend(identity);
        entries.push(entry_for(found, active));
    }

    // Crates enabled by `use` that are *not* dependency-embedded offers — e.g.
    // `symposium use <crate>` for a crate the workspace doesn't depend on.
    // Discovery only sees dependencies, so these are invisible above; surface
    // them from the config the same way sync loads them
    // ([`enabled_dependencies`](crate::discovery::enabled_dependencies)).
    let mut dependency_ids = std::collections::HashSet::new();
    for id in dep_ids {
        if let Ok(id) = pms.identity(id).await {
            dependency_ids.insert(id);
        }
    }
    let enabled = crate::discovery::enabled_dependencies(
        sym,
        pms,
        &registry.plugins,
        dep_ids,
        &ws.root,
        UpdateLevel::None,
    )
    .await;
    let used =
        crate::discovery::resolve_used(sym, pms, &registry.plugins, &ws.root, UpdateLevel::None)
            .await;
    for id in enabled {
        let Ok(identity) = pms.identity(&id).await else {
            continue;
        };
        if shown.contains(&identity) {
            continue;
        }
        let dependency = dependency_ids.contains(&identity);
        let named = used.iter().any(|(_, used)| *used == identity);
        if dependency && !named {
            continue;
        }
        // A `use`d crate the workspace does not depend on is loaded from
        // cargo's cache, so its release is known without fetching: the audits
        // apply to it like to any other dependency plugin.
        let mut audit = None;
        if !dependency && let Ok(fetched) = pms.fetch(&id, UpdateLevel::None).await {
            let audits = AuditIndex::configured(sym);
            match audits.answer(pms, &fetched.id).await {
                Answer::Revoked(revocation) => {
                    entries.push(StatusEntry {
                        name: id.name,
                        version: Some(fetched.id.version),
                        root: revocation.to_string(),
                        state: StatusState::Revoked,
                        format: None,
                        audit: None,
                    });
                    continue;
                }
                // As for discovered plugins: no verdict without a list read.
                Answer::Verdict(verdict) => audit = audits.is_read().then_some(verdict),
            }
        }
        entries.push(StatusEntry {
            name: id.name,
            version: None,
            root: if dependency {
                "`[plugins] use` (offers no plugin)"
            } else {
                "`[plugins] use` (not a dependency)"
            }
            .to_string(),
            state: if dependency {
                StatusState::Dormant
            } else {
                StatusState::Active
            },
            format: None,
            audit,
        });
    }
    let mut missing = std::collections::HashSet::new();
    for name in sym.config.plugins.used_names_in(&ws.root) {
        if !missing.insert(name)
            || pms
                .identify(&registry.plugins, name, UpdateLevel::None)
                .await
                .is_ok()
        {
            continue;
        }
        entries.push(StatusEntry {
            name: name.to_string(),
            version: None,
            root: "`[plugins] use` (not a registry plugin, a dependency or a cached crate)"
                .to_string(),
            state: StatusState::Dormant,
            format: None,
            audit: None,
        });
    }

    // Names declined without ever being discovered (a `disable` entry for a
    // dependency whose source isn't on disk, or one added by hand). A name no
    // package manager has can only be compared as written.
    let mut declined = std::collections::HashSet::new();
    for offer in &discovery.declined {
        if let Ok(id) = pms.identity(&offer.id).await {
            declined.insert(id);
        }
    }
    let mut unknown = std::collections::HashSet::new();
    for name in &sym.config.plugins.disable {
        if name == "*" {
            continue;
        }
        let first = match pms
            .identify(&registry.plugins, name, UpdateLevel::None)
            .await
        {
            Ok(id) => declined.insert(id),
            Err(_) => unknown.insert(name.as_str()),
        };
        if !first {
            continue;
        }
        entries.push(StatusEntry {
            name: name.clone(),
            version: None,
            root: "declined (`[plugins] disable`)".to_string(),
            state: StatusState::Declined,
            format: None,
            audit: None,
        });
    }

    Ok(entries)
}

/// Render one discovered dependency plugin as a status line, with the verdict
/// discovery looked up (none for a revoked offer, declined or not).
fn entry_for(found: &DiscoveredPlugin, active: bool) -> StatusEntry {
    let activation = if active {
        StatusState::Active
    } else {
        StatusState::Dormant
    };
    let (state, root) = match &found.enablement {
        Enablement::Used => (activation, "`[plugins] use`".to_string()),
        Enablement::AutoEnabled => (activation, "`[plugins] auto-enable`".to_string()),
        Enablement::Chained(by) => (StatusState::Active, format!("chained by `{by}`")),
        Enablement::Declined => (
            StatusState::Declined,
            "declined (`[plugins] disable`)".to_string(),
        ),
        Enablement::Revoked(revocation) => (StatusState::Revoked, revocation.to_string()),
        Enablement::Candidate => (
            StatusState::Candidate,
            format!(
                "found via dependency `{}`, awaiting consent (`symposium use {}`)",
                found.recommends,
                found.name()
            ),
        ),
    };
    StatusEntry {
        name: found.name().to_string(),
        version: Some(found.id.version.clone()),
        root,
        state,
        format: found.format,
        audit: found.audit.clone(),
    }
}

/// The `symposium status` entry point.
pub async fn status(sym: &Symposium, cwd: &Path) -> Result<()> {
    let deps = sym.workspace(cwd);
    let entries = workspace_status(sym, &deps).await?;
    if entries.is_empty() {
        tracing::info!(
            report = %ReportEvent::Info {
                message: "no plugins enabled for this workspace".to_string(),
            },
        );
        return Ok(());
    }
    for entry in entries {
        tracing::info!(
            report = %ReportEvent::PluginStatus {
                name: entry.name,
                version: entry.version,
                root: entry.root,
                state: entry.state.as_str().to_string(),
                format: entry.format.map(str::to_string),
                audit: entry.audit.as_ref().map(Verdict::to_string),
            },
        );
    }
    Ok(())
}
