//! Sync command: `symposium sync`.
//!
//! Scans workspace dependencies, finds applicable skills from plugin sources,
//! installs them into each configured agent's skill directory, and cleans up
//! stale skills by looking for a `.symposium` marker file in each skill dir.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result};
use symposium_install::UpdateLevel;

use crate::agents::Agent;
use crate::compile;
use crate::config::{HookScope, INSTALLED_PLUGINS_SUBDIR, Symposium};
use crate::dir_walk::{self, EntryKind};
use crate::output::{Output, display_path};
use crate::plugins;
use crate::pm::Workspace;
use crate::skills;
use std::sync::Arc;

/// Marker file written into every skill directory symposium installs.
///
/// Cleanup walks each agent's skills parent dir and removes any subdir
/// containing this marker that isn't in the freshly-installed set, leaving
/// user-managed skill directories (which lack the marker) untouched.
pub(crate) const MARKER_FILE: &str = ".symposium";
const PLUGIN_DATA_DIR: &str = "plugin-data";

/// Older installations used an empty marker. It still marks a managed
/// directory, but it does not identify an owner for targeted cleanup.
pub(crate) fn installed_owner(dir: &Path) -> Option<crate::pm::PackageId> {
    serde_json::from_slice(&fs::read(dir.join(MARKER_FILE)).ok()?).ok()
}

fn write_install_marker(dir: &Path, owner: Option<&crate::pm::PackageId>) -> Result<()> {
    let path = dir.join(MARKER_FILE);
    let content = owner
        .map(serde_json::to_vec)
        .transpose()?
        .unwrap_or_default();
    fs::write(&path, content).with_context(|| format!("write {}", path.display()))
}

/// Create `path` and any missing ancestors up to `boundary`.
///
/// `boundary` is the workspace root — we never walk above it.
pub(crate) fn create_managed_dir_all(path: &Path, boundary: &Path) -> Result<()> {
    if path.exists() {
        return Ok(());
    }
    if path == boundary {
        fs::create_dir_all(path).with_context(|| format!("create {}", path.display()))?;
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        create_managed_dir_all(parent, boundary)?;
    }
    fs::create_dir(path).with_context(|| format!("create {}", path.display()))?;
    Ok(())
}

/// Skills parent directory for an agent (e.g. `.claude/skills/` or
/// `.agents/skills/`), derived from `Agent::project_skill_dir`.
fn skills_parent_dir(agent: Agent, project_root: &Path) -> PathBuf {
    agent
        .project_skill_dir(project_root, "_")
        .parent()
        .expect("skill dir must have parent")
        .to_path_buf()
}

fn resolved(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// Mark a directory as symposium-generated: drop the `.symposium` marker
/// and a `.gitignore` containing `*` so the directory is recognized on
/// future syncs and kept out of version control.
///
/// Idempotent — overwrites any pre-existing marker or `.gitignore` in
/// `dir`. Callers use this both for freshly-installed plugin skills and
/// for skills propagated by the agents-syncing feature.
fn mark_generated_skill_directory(dir: &Path, owner: Option<&crate::pm::PackageId>) -> Result<()> {
    write_install_marker(dir, owner)?;
    fs::write(dir.join(".gitignore"), "*\n")
        .with_context(|| format!("write .gitignore in {}", dir.display()))?;
    Ok(())
}

/// The install directory name a skill falls back to when its plain name is
/// unavailable: `<skill-name>-<origin-hash>`. The revocation cleanup rebuilds
/// the same names, so both go through here.
fn suffixed_skill_dir(skill_name: &str, origin_hash: &str) -> String {
    format!("{skill_name}-{origin_hash}")
}

fn slot_taken(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// Is `path` a real directory holding the `.symposium` marker, i.e. a
/// symposium-managed skill directory? Returns `false` for user-authored skills,
/// for any directory symposium did not create, and for any symlink.
fn is_managed_skill_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir()) && has_symposium_marker(path)
}

pub(crate) fn has_symposium_marker(dir: &Path) -> bool {
    dir.join(MARKER_FILE).is_file()
}

pub(crate) fn ignore_in_git(dir: &Path) -> Result<()> {
    let path = dir.join(".gitignore");
    if path.is_file() {
        return Ok(());
    }
    fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    fs::write(&path, "*\n").with_context(|| format!("write {}", path.display()))
}

/// One entry of a source tree as the installer sees it: a path relative to the
/// tree root, with symlinks already resolved.
type TreeEntry = (PathBuf, EntryKind);

/// Walk `root` depth-first with symlinks followed, returning every directory
/// and regular file under it as a path relative to `root`, sorted, together
/// with one message per entry the walk refused to follow.
///
/// Copying and comparing both go through this one walk, because they have to
/// agree entry for entry. A comparison scan that omitted something the copier
/// writes would see the destination differ from the source on every run, and
/// every sync would become a full delete-and-recopy.
///
/// Sorting by relative path puts each directory before its children, so a
/// caller may create or read the entries in order.
pub(crate) fn unfollowed_entries(root: &Path, package_root: Option<&Path>) -> Vec<String> {
    walk_tree(root, package_root)
        .map(|(_, skipped)| skipped)
        .unwrap_or_default()
}

fn walk_tree(root: &Path, package_root: Option<&Path>) -> Result<(Vec<TreeEntry>, Vec<String>)> {
    let mut skipped = Vec::new();
    let git_cache_meta = root.join(symposium_install::git::CACHE_META_FILENAME);
    let tree = dir_walk::walk_where(root, &mut |path| {
        if path == git_cache_meta {
            return false;
        }
        let outside = package_root.is_some_and(|package| !plugins::resolves_inside(package, path));
        if outside {
            skipped.push(format!(
                "skipping {}: resolves outside the package",
                display_path(path)
            ));
        }
        !outside
    })?;
    skipped.extend(
        tree.refused
            .into_iter()
            .filter_map(|refused| match refused {
                dir_walk::Refused::Loop(rel) => Some(format!(
                    "skipping {}: symlink re-enters a directory it is inside",
                    display_path(&root.join(rel))
                )),
                dir_walk::Refused::BrokenLink(rel, e) => Some(format!(
                    "skipping {}: broken symlink ({e})",
                    display_path(&root.join(rel))
                )),
                // A socket or a fifo. Never skill content, so never worth a word.
                dir_walk::Refused::Special(_) => None,
            }),
    );
    Ok((tree.entries, skipped))
}

/// Recursively copy the contents of `src` into `dst`. Creates `dst` if
/// missing. Symlinks are followed: a link to a file lands as a real file, a
/// link to a directory as a real directory holding a copy of its contents.
///
/// Entries the walk cannot follow are reported and skipped, so a single broken
/// link leaves the rest of the skill installed instead of failing the sync.
pub(crate) fn copy_dir_recursive(
    src: &Path,
    dst: &Path,
    package_root: Option<&Path>,
    warned: &mut BTreeSet<String>,
) -> Result<()> {
    let (entries, skipped) = walk_tree(src, package_root)?;
    report_skipped(skipped, warned);
    fs::create_dir_all(dst).with_context(|| format!("create {}", dst.display()))?;
    for (rel, kind) in entries {
        let dst_path = dst.join(&rel);
        match kind {
            EntryKind::Dir => {
                fs::create_dir_all(&dst_path)
                    .with_context(|| format!("create {}", dst_path.display()))?;
            }
            EntryKind::File => {
                let src_path = src.join(&rel);
                fs::copy(&src_path, &dst_path).with_context(|| {
                    format!("copy {} → {}", src_path.display(), dst_path.display())
                })?;
            }
        }
    }
    Ok(())
}

pub(crate) type TreeContents = Vec<(PathBuf, Option<Vec<u8>>)>;

/// Collect `dir`'s tree for comparison: every directory and regular file under
/// it, as a path relative to `dir` paired with the file's contents (`None` for
/// a directory). Symlinks resolve exactly as [`copy_dir_recursive`] resolves
/// them, so the source of an installed skill and its destination compare equal.
///
/// Skips the `.symposium` marker and `.gitignore`, which are managed metadata
/// rather than skill content.
pub(crate) fn collect_dir_contents(
    dir: &Path,
    package_root: Option<&Path>,
) -> Result<(TreeContents, Vec<String>)> {
    let (entries, skipped) = walk_tree(dir, package_root)?;
    let mut out = Vec::with_capacity(entries.len());
    for (rel, kind) in entries {
        let name = rel.to_string_lossy();
        if name == MARKER_FILE || name == ".gitignore" {
            continue;
        }
        let contents = match kind {
            EntryKind::Dir => None,
            EntryKind::File => {
                let path = dir.join(&rel);
                Some(fs::read(&path).with_context(|| format!("read {}", path.display()))?)
            }
        };
        out.push((rel, contents));
    }
    Ok((out, skipped))
}

pub(crate) fn report_skipped(skipped: Vec<String>, warned: &mut BTreeSet<String>) {
    for message in skipped {
        if warned.insert(message.clone()) {
            tracing::info!(report = %crate::report::ReportEvent::Warning { message });
        }
    }
}

pub(crate) fn recently_synced(dir: &Path, debounce: Duration) -> bool {
    !debounce.is_zero()
        && fs::metadata(dir.join(MARKER_FILE))
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|mtime| SystemTime::now().duration_since(mtime).ok())
            .is_some_and(|elapsed| elapsed < debounce)
}

pub(crate) fn sync_tree(
    dest: &Path,
    sorted: &TreeContents,
    owner: Option<&crate::pm::PackageId>,
) -> Result<bool> {
    if slot_taken(dest) && !is_managed_skill_dir(dest) {
        anyhow::bail!("{} is not managed by symposium", display_path(dest));
    }
    if dest.is_dir() && collect_dir_contents(dest, None)?.0 == *sorted {
        write_install_marker(dest, owner)?;
        return Ok(false);
    }
    let parent = dest.parent().expect("plugin dir must have parent");
    fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    install_staged(dest, |staging| {
        write_install_marker(staging, owner)?;
        for (rel, data) in sorted {
            let path = staging.join(rel);
            match data {
                None => fs::create_dir_all(&path),
                Some(bytes) => fs::write(&path, bytes),
            }
            .with_context(|| format!("write {}", path.display()))?;
        }
        Ok(())
    })?;
    Ok(true)
}

pub(crate) fn sync_plugin_dir(source: &Path, dest: &Path, debounce: Duration) -> Result<bool> {
    let owner = installed_owner(source);
    if recently_synced(dest, debounce)
        && installed_owner(dest) == owner
        && crate::compile::skill_dir_names(source) == crate::compile::skill_dir_names(dest)
    {
        return Ok(false);
    }
    sync_tree(dest, &collect_dir_contents(source, None)?.0, owner.as_ref())
}

pub(crate) fn reap_unlisted(parent: &Path, keep: impl Fn(&Path) -> bool) {
    let Ok(entries) = fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !is_managed_skill_dir(&path) || keep(&path) {
            continue;
        }
        match fs::remove_dir_all(&path) {
            Ok(()) => {
                tracing::info!(
                    report = %crate::report::ReportEvent::SkillRemoved {
                        path: display_path(&path),
                    },
                );
            }
            Err(e) => {
                tracing::info!(
                    report = %crate::report::ReportEvent::Warning {
                        message: format!("failed to remove stale {}: {e}", display_path(&path)),
                    },
                );
            }
        }
    }
}

/// Returns true if the source directory's content differs from the
/// destination's content (ignoring managed metadata files).
fn dir_contents_differ(
    source_dir: &Path,
    dest_dir: &Path,
    package_root: Option<&Path>,
) -> Result<bool> {
    let (src, _) = collect_dir_contents(source_dir, package_root)?;
    let (dst, _) = collect_dir_contents(dest_dir, None)?;
    Ok(src != dst)
}

/// Synchronize a skill directory from `source_dir` into `dest_dir`.
///
/// This is the single function used by both the plugin-skill and
/// user-authored-skill code paths. It:
/// 1. Checks whether `dest_dir` is debounce-fresh (marker mtime < `debounce`)
///    — if so, skips entirely.
/// 2. Compares source and dest content — if identical, touches the marker
///    to reset the debounce window and returns without modifying content.
/// 3. Otherwise builds a complete, marked copy beside `dest_dir` and swaps it
///    in, so a failed copy leaves the slot as it was.
///
/// Returns `Ok(true)` if the destination was created or updated (callers
/// record it as installed). Returns `Ok(false)` if skipped (no-op).
fn sync_skill_dir(
    source_dir: &Path,
    dest_dir: &Path,
    project_root: &Path,
    debounce: Duration,
    warned: &mut BTreeSet<String>,
    package_root: Option<&Path>,
    owner: Option<&crate::pm::PackageId>,
) -> Result<bool> {
    if dest_dir == source_dir {
        return Ok(false);
    }

    // If the destination doesn't exist yet, do a fresh install.
    if !slot_taken(dest_dir) {
        install_skill_dir(
            source_dir,
            dest_dir,
            project_root,
            warned,
            package_root,
            owner,
        )?;
        return Ok(true);
    }

    // Debounce: if we synced recently, skip the content comparison.
    if recently_synced(dest_dir, debounce) && installed_owner(dest_dir).as_ref() == owner {
        tracing::debug!(dest = %dest_dir.display(), "skill sync debounced");
        return Ok(false);
    }

    // Compare content (excluding managed metadata).
    if !dir_contents_differ(source_dir, dest_dir, package_root)? {
        // Content is identical — just touch the marker to reset debounce.
        write_install_marker(dest_dir, owner)?;
        return Ok(false);
    }

    // Content changed: replace entirely.
    install_skill_dir(
        source_dir,
        dest_dir,
        project_root,
        warned,
        package_root,
        owner,
    )?;
    Ok(true)
}

fn install_skill_dir(
    source_dir: &Path,
    dest_dir: &Path,
    project_root: &Path,
    warned: &mut BTreeSet<String>,
    package_root: Option<&Path>,
    owner: Option<&crate::pm::PackageId>,
) -> Result<()> {
    let parent = dest_dir.parent().expect("skill dir must have parent");
    create_managed_dir_all(parent, project_root)?;
    install_staged(dest_dir, |staging| {
        mark_generated_skill_directory(staging, owner)?;
        copy_dir_recursive(source_dir, staging, package_root, warned)?;
        mark_generated_skill_directory(staging, owner)
    })
}

fn install_staged(dest: &Path, fill: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    let parent = dest.parent().expect("install slot must have parent");
    let mut staging = tempfile::Builder::new()
        .prefix(".symposium-tmp-")
        .tempdir_in(parent)
        .with_context(|| format!("create staging dir in {}", parent.display()))?;
    fill(staging.path())?;
    if slot_taken(dest) {
        fs::remove_dir_all(dest).with_context(|| format!("remove {}", dest.display()))?;
    }
    fs::rename(staging.path(), dest)
        .with_context(|| format!("rename {} -> {}", staging.path().display(), dest.display()))?;
    staging.disable_cleanup(true);
    Ok(())
}

/// Resolve custom predicate installations from the registry into entries
/// suitable for [`PredicateContext::with_custom_predicates`].
pub(crate) async fn resolve_custom_predicate_entries(
    sym: &Symposium,
    registry: &plugins::PluginRegistry,
    update: UpdateLevel,
) -> std::collections::HashMap<String, crate::predicate::ResolvedPredicateEntry> {
    use crate::predicate::ResolvedPredicateEntry;

    let mut entries = std::collections::HashMap::new();

    for (name, resolved) in registry.custom_predicates.iter() {
        let plugin = &registry.plugins[resolved.plugin_index];
        let Some(install) = plugin.manifest.get_installation(&resolved.command) else {
            tracing::warn!(
                predicate = name,
                command = &resolved.command,
                "custom predicate references unknown installation"
            );
            continue;
        };

        let acquired =
            match crate::installation::acquire_installation(sym, install, None, None, update, None)
                .await
            {
                Ok(a) => a,
                Err(e) => {
                    tracing::warn!(
                        predicate = name,
                        error = %e,
                        "failed to acquire custom predicate installation"
                    );
                    continue;
                }
            };

        let runnable =
            match crate::installation::resolve_runnable(acquired, &format!("predicate `{name}`")) {
                Ok(r) => r,
                Err(e) => {
                    tracing::warn!(
                        predicate = name,
                        error = %e,
                        "failed to resolve custom predicate runnable"
                    );
                    continue;
                }
            };

        entries.insert(
            name.clone(),
            ResolvedPredicateEntry {
                runnable,
                args: resolved.args.clone(),
            },
        );
    }

    entries
}

pub struct Synced {
    pub plugin_changes: Vec<(Agent, Vec<String>)>,
    pub skill_changes: Vec<(Agent, Vec<String>)>,
    pub skill_origins: BTreeSet<String>,
}

/// Run the full sync: discover applicable skills, install into agent dirs,
/// clean up stale installations.
pub async fn sync(sym: &Symposium, ws: &Arc<Workspace>, update: UpdateLevel) -> Result<Synced> {
    sync_disabling(sym, ws, update, &BTreeSet::new(), &BTreeSet::new()).await
}

pub(crate) async fn sync_disabling(
    sym: &Symposium,
    ws: &Arc<Workspace>,
    update: UpdateLevel,
    withdrawn_mcp_servers: &BTreeSet<String>,
    withdrawn_packages: &BTreeSet<crate::pm::PackageId>,
) -> Result<Synced> {
    ensure_config_readable(sym)?;
    sym.validate_disable_managers(ws.pms())?;
    let out = &Output::quiet();
    let loaded = ws.require_info().await?.clone();
    let project_root = loaded.root.clone();
    let dep_ids = ws.dep_ids().await.to_vec();
    let debounce = Duration::from_secs(sym.config.sync_debounce_secs);
    tracing::debug!(root = %project_root.display(), "resolved workspace root");

    // Load plugin registry (registry sources + workspace plugins)
    let registry = plugins::load_registry_with_workspace(sym, Some(&loaded)).await;

    for warning in &registry.warnings {
        tracing::info!(
            report = %crate::report::ReportEvent::Warning {
                message: format!("skipping {}: {}", display_path(&warning.path), warning.message),
            },
        );
    }

    tracing::info!(
        report = %crate::report::ReportEvent::Info {
            message: format!("scanning {} workspace dependencies", dep_ids.len()),
        },
    );

    // Resolve custom predicate installations.
    let custom_entries = resolve_custom_predicate_entries(sym, &registry, update).await;

    // Resolve the workspace once and build the predicate context shared by
    // skill resolution and MCP-server filtering. Attach the on-disk cache so
    // custom predicate results survive across sync runs; results are persisted
    // at the end of this evaluation pass.
    let pms = ws.pms();
    let used = crate::discovery::used(
        sym,
        &project_root,
        &crate::discovery::Names::new(&registry.plugins, &dep_ids, pms),
    )
    .await;
    let predicate_cache_path =
        crate::predicate_cache::PredicateCache::path_for_workspace(sym.cache_dir(), &project_root);
    let mut ctx =
        crate::predicate::PredicateContext::with_custom_predicates(&dep_ids, custom_entries)
            .with_used(&used)
            .with_cwd(ws.start())
            .with_disk_cache(&predicate_cache_path);

    // The active plugin set: registry plugins plus the crate-sourced plugins
    // reached through `[[plugins]]` chained references and dependency
    // enablement. Every facet resolves over this one set, so a crate plugin's
    // skills and MCP servers install exactly like a registry plugin's.
    let resolved_plugins = plugins::resolve_active_plugins(
        sym,
        &registry,
        pms,
        Some(&project_root),
        &mut ctx,
        UpdateLevel::Check,
    )
    .await;
    let active = &resolved_plugins.active;
    let revoked = &resolved_plugins.revoked;

    // Find all applicable skills.
    let applicable = skills::collect_skills(sym, active, &mut ctx, update).await;

    // The install directory names (plain and suffixed) of the skills a revoked
    // package would install. A revocation overrides the cleanup safety net
    // below: these come off even when cleanup is otherwise skipped. The
    // listing runs nothing from the revoked package: none of its predicates
    // is evaluated, and a `source.git` group is read from the git cache only.
    let revoked_dirs: BTreeSet<String> = skills::skills_on_disk(sym, revoked)
        .into_iter()
        .flat_map(|(name, origin_hash)| [suffixed_skill_dir(&name, &origin_hash), name])
        .collect();

    // Dedup by `(skill_name, origin_hash)`: two crate origins with the same
    // (name, version, skill-path-within-crate) collapse (the same skill bytes
    // reached through two plugins); skills from genuinely different locations —
    // including two skills at different paths within one crate — survive
    // independently. Skills that survive dedup are recorded with both their
    // plain name and their origin hash so we can decide later whether each one
    // needs an `<name>-<hash>` suffix to avoid collisions.
    let mut seen: BTreeSet<(String, String)> = BTreeSet::new();
    let mut to_install = Vec::new();

    for entry in &applicable {
        let name = entry.skill.name().to_string();
        if seen.insert((name.clone(), entry.origin_hash.clone())) {
            to_install.push((
                name,
                entry.origin_hash.clone(),
                &entry.skill.path,
                entry.agent_plugin_root.as_deref(),
                &active[entry.plugin_index].canonical,
            ));
        }
    }

    // Collect MCP servers from the same active plugin set.
    let mcp_servers = applicable_mcp_servers(sym, active, &mut ctx);
    let global = compile::global_plugins(sym, pms, &resolved_plugins, &mut ctx, update).await;
    let project = if Agent::Claude.is_configured(sym) {
        compile::project_plugins(active, &applicable, &global)
    } else {
        Vec::new()
    };
    if let Err(e) = ctx.persist_disk_cache(&predicate_cache_path) {
        tracing::warn!(
            path = %predicate_cache_path.display(),
            error = %e,
            "failed to persist predicate cache"
        );
    }

    // Sync each configured agent
    let agent_names: Vec<String> = sym.config.agents.iter().map(|a| a.name.clone()).collect();

    tracing::info!(
        workspace_deps = dep_ids.len(),
        agents = agent_names.len(),
        skills = to_install.len(),
        "sync started"
    );

    let plugins_root = sym.config_dir().join(INSTALLED_PLUGINS_SUBDIR);
    // A revoked package's staged plugin comes off first, so the hold-back
    // below cannot hand it to the agents again.
    let project_staging = compile::project_plugins_root(&project_root);
    let mut install_roots = user_install_roots(sym, &plugins_root);
    install_roots.insert(project_staging.clone());
    install_roots.extend(
        Agent::all()
            .iter()
            .filter_map(|&agent| skills_parent_dir(agent, &project_root).canonicalize().ok()),
    );
    let install_spellings = installed_disable_spellings(sym, pms, &install_roots).await;
    let withdrawn_owners = withdrawn_mcp_owners(sym, pms, withdrawn_packages).await;

    let _lock = lock_sync(sym)?;

    if agent_names.is_empty() {
        tracing::info!(
            report = %crate::report::ReportEvent::Info {
                message: "no agents configured, run `symposium init` to add one".into(),
            },
        );
    }

    // Track every skill directory this sync wants, even one whose refresh
    // failed. Anything we find later that has the marker file but isn't in
    // this set is stale.
    let mut installed_dirs: BTreeSet<PathBuf> = BTreeSet::new();
    let mut changed_skills: Vec<(PathBuf, String)> = Vec::new();
    // A package manager that failed answered nothing, not nothing-is-offered,
    // so its silence must not retire what it installed before: neither a skill
    // nor an MCP entry. Both cleanups read this one decision.
    let failed_pms = ws.failed();
    let skip_cleanup = cleanup_held_back(&registry, &failed_pms);

    let mut warned = BTreeSet::new();
    withdraw_disabled_plugins(sym, &install_roots, &install_spellings, out);
    if skip_cleanup {
        reap_revoked_plugins(revoked, &[&plugins_root, &project_staging]);
    }
    let compiled = compile::compile(&plugins_root, &global, debounce, &mut warned, skip_cleanup);
    crate::agents::sync_marketplace_index(sym, &compiled.plugins);
    let project_compiled =
        compile::compile_project(&project_root, &project, debounce, &mut warned, skip_cleanup);

    let mut plugin_changes = Vec::new();
    let mut copied: std::collections::BTreeMap<_, BTreeSet<_>> = std::collections::BTreeMap::new();
    let mut copies: std::collections::BTreeMap<&str, Vec<_>> = std::collections::BTreeMap::new();
    for agent_name in &agent_names {
        let Ok(agent) = Agent::from_config_name(agent_name) else {
            continue;
        };
        let user = agent.deliver_user_plugins(sym, &compiled.plugins);
        let project = agent.deliver_project_plugins(sym, &project_root, &project_compiled.plugins);
        let mut as_plugins = BTreeSet::new();
        if let Some(delivery) = &user {
            as_plugins.extend(compiled.skill_origins_of(&delivery.delivered));
        }
        if let Some(delivery) = &project {
            as_plugins.extend(project_compiled.skill_origins_of(&delivery.delivered));
        }
        if user.is_some() || project.is_some() {
            let updated = user.into_iter().chain(project).flat_map(|d| d.updated);
            plugin_changes.push((agent, updated.collect()));
        }
        let agent_copies: Vec<_> = to_install
            .iter()
            .filter(|(_, origin_hash, _, _, _)| !as_plugins.contains(origin_hash))
            .collect();
        copied
            .entry(skills_parent_dir(agent, &project_root))
            .or_default()
            .extend(
                agent_copies
                    .iter()
                    .map(|(name, origin_hash, _, _, _)| (name, origin_hash)),
            );
        copies.insert(agent_name, agent_copies);
    }

    for agent_name in &agent_names {
        let Ok(agent) = Agent::from_config_name(agent_name) else {
            tracing::info!(
                report = %crate::report::ReportEvent::Warning {
                    message: unknown_agent_warning(agent_name),
                },
            );
            continue;
        };

        let hook_scope = sym.config.hook_scope;
        match agent.register_hooks(hook_scope, &project_root, sym, out) {
            Ok(()) => warn_unremoved_hooks(
                agent_name,
                agent.unregister_hooks_outside(hook_scope, &project_root, sym, out),
            ),
            Err(e) => tracing::info!(
                report = %crate::report::ReportEvent::Warning {
                    message: format!("failed to register hooks for {agent_name}: {e:#}"),
                },
            ),
        }

        // MCP does not follow the hook scope: an agent's MCP file differs from
        // its hooks file, so the target is resolved per agent instead.
        let mcp_scope = match sym.config.hook_scope {
            crate::config::HookScope::Global => crate::agents::McpScope::User,
            crate::config::HookScope::Project => crate::agents::McpScope::Project,
        };
        // Reported, not logged: the user asked for project scope and is getting a
        // machine-wide entry.
        if mcp_scope == crate::agents::McpScope::Project
            && !agent.supports_project_mcp_scope()
            && !mcp_servers.servers.is_empty()
        {
            tracing::info!(
                report = %crate::report::ReportEvent::Info {
                    message: format!(
                        "{} has no project-level MCP config; registering its servers at user level",
                        agent.display_name(),
                    ),
                },
            );
        }
        if let Some(names) =
            register_mcp_servers(sym, agent, mcp_scope, &project_root, &mcp_servers, out)
        {
            let file = agent.mcp_config_path(mcp_scope, &project_root, sym);
            let project_file =
                agent.mcp_config_path(crate::agents::McpScope::Project, &project_root, sym);
            let user_file =
                agent.mcp_config_path(crate::agents::McpScope::User, &project_root, sym);
            let stale_file = |recorded: &Path| {
                recorded == project_file
                    || (mcp_scope == crate::agents::McpScope::Project && recorded == user_file)
            };
            let written = resolved(&file);
            if agent.supports_project_mcp_scope() && !skip_cleanup {
                unregister_recorded_mcp_servers(
                    sym,
                    |_, registration| {
                        registration.agent == *agent_name
                            && stale_file(&registration.file)
                            && !(resolved(&registration.file) == written
                                && names.contains(&registration.name))
                    },
                    out,
                );
            }
        }

        let mut name_counts = std::collections::BTreeMap::new();
        for (skill_name, _) in &copied[&skills_parent_dir(agent, &project_root)] {
            *name_counts.entry(*skill_name).or_default() += 1;
        }

        for (skill_name, origin_hash, skill_source, package_root, owner) in
            &copies[agent_name.as_str()]
        {
            // `skill_source` is the path to the SKILL.md file; the skill
            // directory is its parent.
            let source_dir = match skill_source.parent() {
                Some(p) => p,
                None => {
                    out.warn(format!(
                        "skill {skill_name}: cannot determine source directory"
                    ));
                    continue;
                }
            };

            let plain_dir = agent.project_skill_dir(&project_root, skill_name);
            let shared_dir = project_root.join(".agents").join("skills").join(skill_name);
            let is_source = |dir: &Path| match (source_dir.canonicalize(), dir.canonicalize()) {
                (Ok(a), Ok(b)) => a == b,
                _ => false,
            };
            let already_in_place = is_source(&plain_dir)
                || (agent.reads_vendor_neutral_skills() && is_source(&shared_dir));
            if already_in_place {
                continue;
            }

            // Pick the install dir name for this skill on *this* agent:
            // - If exactly one origin claims the name and the un-suffixed
            //   slot is "available" (nonexistent or symposium-managed),
            //   use the plain `<skill-name>/`.
            // - Otherwise fall back to `<skill-name>-<origin-hash>/` so
            //   distinct origins coexist and we never clobber a
            //   user-managed directory.
            let unique_name = name_counts.get(skill_name).copied().unwrap_or(0) == 1;
            let plain_available = !slot_taken(&plain_dir) || is_managed_skill_dir(&plain_dir);
            let dir_name = if unique_name && plain_available {
                skill_name.clone()
            } else {
                suffixed_skill_dir(skill_name, origin_hash)
            };
            let dest_dir = agent.project_skill_dir(&project_root, &dir_name);

            // If the dest exists but is user-managed, skip it.
            if slot_taken(&dest_dir) && !is_managed_skill_dir(&dest_dir) {
                tracing::info!(
                    report = %crate::report::ReportEvent::Warning {
                        message: format!(
                            "skipping {}: user-managed skill already present",
                            display_path(&dest_dir)
                        ),
                    },
                );
                continue;
            }

            installed_dirs.insert(dest_dir.clone());
            match sync_skill_dir(
                source_dir,
                &dest_dir,
                &project_root,
                debounce,
                &mut warned,
                *package_root,
                Some(owner),
            ) {
                Ok(true) => {
                    let parent = skills_parent_dir(agent, &project_root);
                    changed_skills.push((resolved(&parent), skill_name.clone()));
                    tracing::info!(
                        report = %crate::report::ReportEvent::SkillInstalled {
                            skill: dir_name.clone(),
                            agent: agent_name.clone(),
                            dest: display_path(&dest_dir),
                        },
                    );
                }
                Ok(false) => {}
                Err(e) => {
                    tracing::info!(
                        report = %crate::report::ReportEvent::Warning {
                            message: format!("failed to install skill {dir_name}: {e}"),
                        },
                    );
                }
            }
        }
    }

    // A revoked package's MCP servers come off wherever Symposium registered
    // them: every agent, every file in the ledger (user scope included, the
    // default), even while the cleanup below is held back. The names come
    // from its manifest, with no predicate evaluated; a name an active plugin
    // still declares stays, since the entry may now be that plugin's.
    unregister_withdrawn_mcp_servers(
        sym,
        Some(&declared_mcp_servers(revoked)),
        None,
        active,
        |_, _| true,
        out,
    );
    let in_reach = |agent: Agent, file: &Path| {
        file.starts_with(&project_root)
            || file == agent.mcp_config_path(crate::agents::McpScope::User, &project_root, sym)
    };
    unregister_withdrawn_mcp_servers(
        sym,
        (!skip_cleanup).then_some(withdrawn_mcp_servers),
        withdrawn_owners.as_ref(),
        active,
        in_reach,
        out,
    );

    // Stale-skill cleanup: scan every agent's skills parent directory (across
    // all known agents, so we also clean up after agents removed from config)
    // and remove subdirs containing the marker that we didn't just install.
    // Compared by resolved path, since one agent's skills dir can be a symlink
    // to another's. A symlink entry is user content and is never followed.
    let installed: BTreeSet<PathBuf> = installed_dirs
        .iter()
        .filter_map(|dir| dir.canonicalize().ok())
        .collect();
    let mut scanned: BTreeSet<PathBuf> = BTreeSet::new();
    for &agent in Agent::all() {
        let Ok(parent) = skills_parent_dir(agent, &project_root).canonicalize() else {
            continue;
        };
        if (skip_cleanup && revoked_dirs.is_empty()) || !scanned.insert(parent.clone()) {
            continue;
        }
        // While cleanup is skipped, only directories named like a revoked
        // package's skills are removed. A plain-named directory belonging
        // to another, currently unreadable origin can be removed too; its
        // source is untouched, so the next sync that can read it
        // reinstalls it.
        reap_unlisted(&parent, |dir| {
            installed.contains(dir)
                || compile::is_plugin_dir(dir)
                || (skip_cleanup
                    && !dir
                        .file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| revoked_dirs.contains(name)))
        });
    }
    for name in &registry.unreadable_registries {
        tracing::info!(
            report = %crate::report::ReportEvent::Warning {
                message: format!(
                    "registry `{name}` could not be fully read; skipped cleanup of installed skills and plugins"
                ),
            },
        );
    }
    for name in &failed_pms {
        tracing::info!(
            report = %crate::report::ReportEvent::Warning {
                message: format!(
                    "package manager `{name}` failed; skipped cleanup of installed skills"
                ),
            },
        );
    }

    // Hooks and MCP entries come off the user-level files and this
    // workspace's files; another workspace's project files wait for a sync
    // there.
    for &agent in Agent::all() {
        if !agent_names.contains(&agent.config_name().to_string()) {
            for scope in [HookScope::Global, HookScope::Project] {
                warn_unremoved_hooks(
                    agent.config_name(),
                    agent.unregister_hooks(scope, &project_root, sym, out),
                );
            }
        }
    }
    unregister_unconfigured_mcp_servers(sym, &agent_names, in_reach, out);
    if !skip_cleanup {
        unregister_user_plugins(sym);
        unregister_project_plugins(sym, &project_root);
    }

    if to_install.is_empty() {
        tracing::info!(
            report = %crate::report::ReportEvent::Info {
                message: "no applicable skills found for workspace dependencies".into(),
            },
        );
    }

    let skill_changes = agent_names
        .iter()
        .filter_map(|name| Agent::from_config_name(name).ok())
        .map(|agent| {
            let parent = resolved(&skills_parent_dir(agent, &project_root));
            let changed: BTreeSet<String> = changed_skills
                .iter()
                .filter(|(dir, _)| *dir == parent)
                .map(|(_, skill_name)| skill_name.clone())
                .collect();
            (agent, changed.into_iter().collect())
        })
        .collect();
    let skill_origins = to_install
        .iter()
        .map(|(_, origin_hash, _, _, _)| origin_hash)
        .chain(compiled.skill_origins.values().flatten())
        .cloned()
        .collect();
    Ok(Synced {
        plugin_changes,
        skill_changes,
        skill_origins,
    })
}

pub(crate) async fn sync_user_plugins(
    sym: &Symposium,
    ws: &Arc<Workspace>,
    update: UpdateLevel,
    withdrawn_mcp_servers: &BTreeSet<String>,
    withdrawn_packages: &BTreeSet<crate::pm::PackageId>,
) -> Result<()> {
    ensure_config_readable(sym)?;
    let here = ws.start().context("no directory to resolve from")?;
    let dep_ids = ws.dep_ids().await.to_vec();
    let registry = plugins::load_registry(sym).await;
    let pms = ws.pms();
    sym.validate_disable_managers(pms)?;
    let used =
        crate::discovery::used_plugins(sym, Some(here), &registry.plugins, &dep_ids, pms).await;
    let custom_entries = resolve_custom_predicate_entries(sym, &registry, update).await;
    let mut ctx =
        crate::predicate::PredicateContext::with_custom_predicates(&dep_ids, custom_entries)
            .with_used(&used)
            .with_cwd(Some(here));
    let resolved_plugins = plugins::resolve_active_plugins(
        sym,
        &registry,
        pms,
        Some(here),
        &mut ctx,
        UpdateLevel::Check,
    )
    .await;
    let active = &resolved_plugins.active;
    let revoked = &resolved_plugins.revoked;
    let global = compile::global_plugins(sym, pms, &resolved_plugins, &mut ctx, update).await;
    let for_user = compile::installed_for_user(&sym.config.plugins, pms, active).await;
    let mcp_servers = applicable_mcp_servers(sym, for_user, &mut ctx);
    let register_mcp = sym.config.hook_scope == crate::config::HookScope::Global;

    let plugins_root = sym.config_dir().join(INSTALLED_PLUGINS_SUBDIR);
    let install_roots = user_install_roots(sym, &plugins_root);
    let install_spellings = installed_disable_spellings(sym, pms, &install_roots).await;
    let withdrawn_owners = withdrawn_mcp_owners(sym, pms, withdrawn_packages).await;

    let _lock = lock_sync(sym)?;
    let out = &Output::quiet();
    let skip_cleanup = cleanup_held_back(&registry, &ws.failed());
    withdraw_disabled_plugins(sym, &install_roots, &install_spellings, out);
    if skip_cleanup {
        reap_revoked_plugins(revoked, &[&plugins_root]);
    }
    let debounce = Duration::from_secs(sym.config.sync_debounce_secs);
    let mut warned = BTreeSet::new();
    let compiled = compile::compile(&plugins_root, &global, debounce, &mut warned, skip_cleanup);
    crate::agents::sync_marketplace_index(sym, &compiled.plugins);

    let mut left_out = Vec::new();
    for entry in &sym.config.agents {
        let Ok(agent) = Agent::from_config_name(&entry.name) else {
            continue;
        };
        if agent.deliver_user_plugins(sym, &compiled.plugins).is_none() {
            left_out.push(agent.display_name());
        }
        if register_mcp {
            let user = crate::agents::McpScope::User;
            register_mcp_servers(sym, agent, user, here, &mcp_servers, out);
        }
    }
    unregister_withdrawn_mcp_servers(
        sym,
        Some(&declared_mcp_servers(revoked)),
        None,
        active,
        |_, _| true,
        out,
    );
    if !skip_cleanup {
        unregister_user_plugins(sym);
    }
    unregister_withdrawn_mcp_servers(
        sym,
        (!skip_cleanup).then_some(withdrawn_mcp_servers),
        withdrawn_owners.as_ref(),
        active,
        |agent, file| file == agent.mcp_config_path(crate::agents::McpScope::User, here, sym),
        out,
    );
    if !compiled.plugins.is_empty() && !left_out.is_empty() {
        tracing::info!(
            report = %crate::report::ReportEvent::Info {
                message: format!(
                    "not installed for {}: the next sync in a workspace installs the skills there",
                    left_out.join(", ")
                ),
            },
        );
    }
    if !register_mcp && !mcp_servers.servers.is_empty() {
        tracing::info!(
            report = %crate::report::ReportEvent::Info {
                message: "MCP servers not registered: with `hook-scope = \"project\"` the next sync in a workspace registers them there".into(),
            },
        );
    }
    Ok(())
}

fn ensure_config_readable(sym: &Symposium) -> Result<()> {
    if let Some(error) = sym.config_error() {
        anyhow::bail!(
            "not syncing: {} could not be read; fix or remove it, then run the command again\n{error}",
            display_path(&sym.config_dir().join("config.toml")),
        );
    }
    Ok(())
}

fn cleanup_held_back(registry: &plugins::PluginRegistry, failed_pms: &[String]) -> bool {
    !registry.unreadable_registries.is_empty() || !failed_pms.is_empty()
}

fn user_install_roots(sym: &Symposium, plugins_root: &Path) -> BTreeSet<PathBuf> {
    let mut roots = BTreeSet::from([plugins_root.to_path_buf()]);
    roots.extend(
        Agent::all()
            .iter()
            .filter_map(|agent| agent.user_plugin_copy_dir(sym)),
    );
    roots
}

/// Resolve aliases before taking the sync lock. Cleanup reads the current
/// owners again under the lock before touching any installed files.
async fn installed_disable_spellings(
    sym: &Symposium,
    pms: &crate::pm::PmRegistry,
    roots: &BTreeSet<PathBuf>,
) -> crate::config::Spellings {
    let disable = &sym.config.plugins.disable;
    if disable.is_empty() {
        return Default::default();
    }

    let mut owners = BTreeSet::new();
    for root in roots {
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        owners.extend(entries.flatten().filter_map(|entry| {
            let dir = entry.path();
            is_managed_skill_dir(&dir)
                .then(|| installed_owner(&dir))
                .flatten()
        }));
    }
    owners.extend(
        crate::state::mcp_registrations(sym.config_dir())
            .into_iter()
            .filter_map(|registration| registration.owner),
    );

    let mut spellings = crate::config::Spellings::default();
    spellings.resolve(pms, disable.iter(), owners.iter()).await;
    spellings
}

/// Explicit disable decisions still apply while discovery is incomplete.
/// Require a known match before deleting anything from disk, even when an
/// uncertain alias is enough to keep a plugin out of the active set.
fn withdraw_disabled_plugins(
    sym: &Symposium,
    roots: &BTreeSet<PathBuf>,
    spellings: &crate::config::Spellings,
    out: &Output,
) {
    let disable = &sym.config.plugins.disable;
    if disable.is_empty() {
        return;
    }
    let disabled =
        |id: &crate::pm::PackageId| disable.iter().any(|entry| spellings.names(entry, id));
    for root in roots {
        reap_unlisted(root, |dir| {
            !installed_owner(dir).as_ref().is_some_and(disabled)
        });
    }
    unregister_recorded_mcp_servers(
        sym,
        |_, registration| registration.owner.as_ref().is_some_and(disabled),
        out,
    );
}

fn reap_revoked_plugins(revoked: &[plugins::Plugin], roots: &[&Path]) {
    let revoked: BTreeSet<String> = revoked
        .iter()
        .filter_map(|p| compile::normalize_name(&p.manifest.name))
        .collect();
    if revoked.is_empty() {
        return;
    }
    for root in roots {
        reap_unlisted(root, |dir| {
            !dir.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| revoked.contains(name))
        });
    }
}

fn lock_sync(sym: &Symposium) -> Result<fs::File> {
    let cache_dir = sym.cache_dir();
    fs::create_dir_all(cache_dir).with_context(|| format!("create {}", cache_dir.display()))?;
    let path = cache_dir.join("sync.lock");
    let file = fs::File::options()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&path)
        .with_context(|| format!("open {}", path.display()))?;
    file.lock()
        .with_context(|| format!("lock {}", path.display()))?;
    Ok(file)
}

pub(crate) fn unregister_user_plugins(sym: &Symposium) {
    for &agent in Agent::all() {
        if !agent.is_configured(sym) {
            agent.deliver_user_plugins(sym, &[]);
        }
    }
}

fn unregister_project_plugins(sym: &Symposium, project_root: &Path) {
    for &agent in Agent::all() {
        if !agent.is_configured(sym) {
            agent.deliver_project_plugins(sym, project_root, &[]);
        }
    }
}

fn warn_unremoved_hooks(agent_name: &str, result: Result<()>) {
    if let Err(e) = result {
        tracing::info!(
            report = %crate::report::ReportEvent::Warning {
                message: format!("failed to remove hooks for {agent_name}: {e:#}"),
            },
        );
    }
}

/// Bring the global hook files in line with the user config: hooks for every
/// configured agent at global scope, none at project scope or for an agent no
/// longer configured. Called from `init` after writing the user config.
pub fn register_hooks(sym: &Symposium, out: &Output) -> Result<()> {
    let agent_names: Vec<String> = sym.config.agents.iter().map(|a| a.name.clone()).collect();

    // `init` has no workspace to evaluate a plugin's gate against, so MCP
    // servers are left to `sync`, and so are project hook files.
    let home = sym.home_dir();
    for agent_name in &agent_names {
        let Ok(agent) = Agent::from_config_name(agent_name) else {
            out.warn(unknown_agent_warning(agent_name));
            continue;
        };
        match sym.config.hook_scope {
            HookScope::Global => agent.register_hooks(HookScope::Global, home, sym, out)?,
            HookScope::Project => warn_unremoved_hooks(
                agent_name,
                agent.unregister_hooks(HookScope::Global, home, sym, out),
            ),
        }
    }

    for &agent in Agent::all() {
        if !agent_names.contains(&agent.config_name().to_string()) {
            warn_unremoved_hooks(
                agent.config_name(),
                agent.unregister_hooks(HookScope::Global, home, sym, out),
            );
        }
    }
    unregister_unconfigured_mcp_servers(
        sym,
        &agent_names,
        |agent, file| file == agent.mcp_config_path(crate::agents::McpScope::User, home, sym),
        out,
    );

    Ok(())
}

#[derive(Default)]
struct McpOffers<'a> {
    servers: Vec<sacp::schema::McpServer>,
    owners: Vec<&'a crate::pm::PackageId>,
}

fn applicable_mcp_servers<'a>(
    sym: &Symposium,
    plugins: impl IntoIterator<Item = &'a plugins::Plugin>,
    ctx: &mut crate::predicate::PredicateContext,
) -> McpOffers<'a> {
    let mut offers = McpOffers::default();
    for plugin in plugins {
        if plugin.applies(ctx) {
            let applicable = plugin.manifest.applicable_mcp_servers(ctx);
            for server in package_mcp_servers(sym, plugin, applicable) {
                offers.servers.push(server);
                offers.owners.push(&plugin.canonical);
            }
        }
    }
    offers
}

fn register_mcp_servers(
    sym: &Symposium,
    agent: Agent,
    scope: crate::agents::McpScope,
    project_root: &Path,
    offers: &McpOffers<'_>,
    out: &Output,
) -> Option<Vec<String>> {
    match agent.register_mcp_server_indices(scope, project_root, sym, &offers.servers, out) {
        Ok(indices) => {
            let file = agent.mcp_config_path(scope, project_root, sym);
            let mut registrations = std::collections::BTreeMap::new();
            for index in indices {
                let name = crate::agents::mcp_server_name(&offers.servers[index]).to_string();
                registrations.insert(
                    name.clone(),
                    crate::state::McpRegistration {
                        agent: agent.config_name().to_string(),
                        file: file.clone(),
                        name,
                        owner: Some(offers.owners[index].clone()),
                    },
                );
            }
            let names = registrations.keys().cloned().collect();
            crate::state::record_mcp_registrations(
                sym.config_dir(),
                registrations.into_values().collect(),
            );
            Some(names)
        }
        Err(e) => {
            tracing::info!(
                report = %crate::report::ReportEvent::Warning {
                    message: format!(
                        "failed to register MCP servers for {}: {e:#}",
                        agent.config_name()
                    ),
                },
            );
            None
        }
    }
}

fn package_mcp_servers(
    sym: &Symposium,
    plugin: &plugins::Plugin,
    servers: Vec<sacp::schema::McpServer>,
) -> Vec<sacp::schema::McpServer> {
    let Some(root) = &plugin.agent_plugin_root else {
        return servers;
    };
    let stdio =
        |server: &sacp::schema::McpServer| matches!(server, sacp::schema::McpServer::Stdio(_));
    if !servers.iter().any(stdio) {
        return servers;
    }
    match plugin_data_dir(sym, &plugin.canonical) {
        Ok(data) => servers
            .into_iter()
            .map(|server| {
                plugins::launched_from(plugins::with_plugin_vars(server, root, &data), root)
            })
            .collect(),
        Err(e) => {
            tracing::info!(
                report = %crate::report::ReportEvent::Warning {
                    message: format!(
                        "skipping the stdio MCP servers of plugin `{}`: {e:#}",
                        plugin.manifest.name
                    ),
                },
            );
            servers
                .into_iter()
                .filter(|server| !stdio(server))
                .collect()
        }
    }
}

fn plugin_data_dir(sym: &Symposium, id: &crate::pm::PackageId) -> Result<PathBuf> {
    let dir = sym
        .config_dir()
        .join(PLUGIN_DATA_DIR)
        .join(&id.pm)
        .join(&id.name);
    fs::create_dir_all(&dir).with_context(|| format!("cannot create {}", display_path(&dir)))?;
    Ok(fs::canonicalize(&dir)?)
}

fn unknown_agent_warning(agent_name: &str) -> String {
    format!(
        "unknown agent `{agent_name}` in config.toml, skipped; remove it with `symposium init --remove-agent {agent_name}`"
    )
}

/// Remove the MCP entries Symposium wrote for agents that are not configured,
/// in the files `in_reach` accepts.
fn unregister_unconfigured_mcp_servers(
    sym: &Symposium,
    agent_names: &[String],
    in_reach: impl Fn(Agent, &Path) -> bool,
    out: &Output,
) {
    unregister_recorded_mcp_servers(
        sym,
        |agent, registration| {
            !agent_names.contains(&registration.agent) && in_reach(agent, &registration.file)
        },
        out,
    );
}

pub(crate) fn declared_mcp_servers<'a>(
    plugins: impl IntoIterator<Item = &'a plugins::Plugin>,
) -> BTreeSet<String> {
    plugins
        .into_iter()
        .flat_map(|p| p.manifest.mcp_servers.iter())
        .map(|s| crate::agents::mcp_server_name(&s.server).to_string())
        .collect()
}

/// A user-level server can outlive the workspace that supplied its manifest.
/// Match its recorded owner against the grants removed by `use --remove` and
/// keep it while another grant (even in another workspace) still covers it.
async fn withdrawn_mcp_owners(
    sym: &Symposium,
    pms: &crate::pm::PmRegistry,
    withdrawn: &BTreeSet<crate::pm::PackageId>,
) -> Option<BTreeSet<crate::pm::PackageId>> {
    if withdrawn.is_empty() {
        return None;
    }
    let removed: Vec<_> = withdrawn
        .iter()
        .map(|id| crate::config::PluginRef::new(&id.pm, &id.name))
        .collect();
    let registrations = crate::state::mcp_registrations(sym.config_dir());
    let owners = registrations
        .iter()
        .filter_map(|entry| entry.owner.as_ref())
        .filter(|owner| withdrawn.iter().any(|id| id.pm == owner.pm));
    let plugins = &sym.config.plugins;
    let remaining = plugins
        .auto_enable
        .iter()
        .chain(plugins.used.iter().map(|entry| entry.plugin()));
    let mut spellings = crate::config::Spellings::default();
    spellings
        .resolve(pms, removed.iter().chain(remaining.clone()), owners.clone())
        .await;
    let owners = owners
        .filter(|owner| {
            removed.iter().any(|entry| spellings.names(entry, owner))
                && !remaining
                    .clone()
                    .any(|entry| spellings.might_name(entry, owner))
        })
        .cloned()
        .collect();
    Some(owners)
}

fn unregister_withdrawn_mcp_servers(
    sym: &Symposium,
    withdrawn: Option<&BTreeSet<String>>,
    owners: Option<&BTreeSet<crate::pm::PackageId>>,
    active: &[plugins::Plugin],
    in_reach: impl Fn(Agent, &Path) -> bool,
    out: &Output,
) {
    if withdrawn.is_none_or(BTreeSet::is_empty) && owners.is_none_or(BTreeSet::is_empty) {
        return;
    }
    let still_declared = declared_mcp_servers(active);
    unregister_recorded_mcp_servers(
        sym,
        |agent, registration| {
            let removed = match (owners, &registration.owner) {
                (Some(owners), Some(owner)) => owners.contains(owner),
                _ => withdrawn.is_some_and(|names| names.contains(&registration.name)),
            };
            removed
                && !still_declared.contains(&registration.name)
                && in_reach(agent, &registration.file)
        },
        out,
    );
}

/// An entry whose removal fails is reported and stays recorded. A sync retries it while it is
/// still stale; one withdrawn by `use --remove` or `plugin try --remove` is not retried, so the
/// warning is what names it for the user to remove.
fn unregister_recorded_mcp_servers(
    sym: &Symposium,
    stale: impl Fn(Agent, &crate::state::McpRegistration) -> bool,
    out: &Output,
) {
    let mut removed = Vec::new();
    for registration in crate::state::mcp_registrations(sym.config_dir()) {
        let Ok(agent) = Agent::from_config_name(&registration.agent) else {
            continue;
        };
        if !stale(agent, &registration) {
            continue;
        }
        match agent.unregister_mcp_servers(&registration.file, &[&registration.name], out) {
            Ok(()) => removed.push(registration),
            Err(e) => tracing::info!(
                report = %crate::report::ReportEvent::Warning {
                    message: format!(
                        "failed to remove MCP server {} from {}: {e:#}",
                        registration.name,
                        display_path(&registration.file),
                    ),
                },
            ),
        }
    }
    crate::state::forget_mcp_registrations(sym.config_dir(), &removed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_tree_write_keeps_the_installed_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("plugin");
        let installed: TreeContents = vec![(PathBuf::from("a.txt"), Some(b"one".to_vec()))];
        assert!(sync_tree(&dest, &installed, None).unwrap());

        let broken: TreeContents = vec![(PathBuf::from("missing/b.txt"), Some(b"two".to_vec()))];
        assert!(sync_tree(&dest, &broken, None).is_err());

        assert_eq!(fs::read_to_string(dest.join("a.txt")).unwrap(), "one");
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 1);
    }

    /// A source tree holding, in order: a plain file, a nested directory, an
    /// empty directory, a link to a file outside the tree, a link to a
    /// directory outside the tree, a broken link, and a link back to the root.
    #[cfg(unix)]
    fn tree_with_symlinks(root: &Path) -> PathBuf {
        use std::os::unix::fs::symlink;

        let outside = root.join("outside");
        fs::create_dir_all(outside.join("nested")).unwrap();
        fs::write(outside.join("lib.txt"), "shared").unwrap();
        fs::write(outside.join("nested/deep.txt"), "deep").unwrap();

        let src = root.join("src");
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::create_dir(src.join("empty")).unwrap();
        fs::write(src.join("SKILL.md"), "skill").unwrap();
        fs::write(src.join("sub/plain.txt"), "plain").unwrap();
        symlink("../outside/lib.txt", src.join("lib.txt")).unwrap();
        // A chain: the first link resolves to a second one, itself relative to
        // a third directory. Whole chains are followed, not just one hop.
        symlink("../outside/hop.txt", src.join("chain.txt")).unwrap();
        symlink("nested/../lib.txt", outside.join("hop.txt")).unwrap();
        symlink("../outside", src.join("vendor")).unwrap();
        symlink("gone.txt", src.join("broken.txt")).unwrap();
        symlink(".", src.join("loop")).unwrap();
        src
    }

    /// The installed copy is the content behind the links, as real files, and
    /// the comparison that guards the next sync agrees with what was written.
    #[cfg(unix)]
    #[test]
    fn copy_follows_symlinks_and_compares_equal_afterwards() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tree_with_symlinks(tmp.path());
        let dst = tmp.path().join("dst");

        copy_dir_recursive(&src, &dst, None, &mut BTreeSet::new()).unwrap();

        assert!(
            !fs::symlink_metadata(dst.join("lib.txt"))
                .unwrap()
                .is_symlink()
        );
        assert_eq!(fs::read_to_string(dst.join("lib.txt")).unwrap(), "shared");
        assert_eq!(
            fs::read_to_string(dst.join("chain.txt")).unwrap(),
            "shared",
            "a link chain resolves to its final target"
        );
        assert_eq!(
            fs::read_to_string(dst.join("vendor/lib.txt")).unwrap(),
            "shared"
        );
        assert_eq!(
            fs::read_to_string(dst.join("vendor/nested/deep.txt")).unwrap(),
            "deep"
        );
        assert_eq!(
            fs::read_to_string(dst.join("sub/plain.txt")).unwrap(),
            "plain"
        );
        assert!(
            dst.join("empty").is_dir(),
            "an empty directory still copies"
        );
        assert!(!dst.join("broken.txt").exists(), "a broken link is skipped");
        assert!(
            !dst.join("loop").exists(),
            "a link back to the root is skipped"
        );

        assert!(
            !dir_contents_differ(&src, &dst, None).unwrap(),
            "the source scan must see exactly what the copier wrote, or every \
             sync turns into a full recopy"
        );
    }

    #[cfg(unix)]
    #[test]
    fn unfollowable_entries_are_reported() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tree_with_symlinks(tmp.path());

        let (_, skipped) = walk_tree(&src, None).unwrap();

        assert!(
            skipped
                .iter()
                .any(|m| m.contains("broken.txt") && m.contains("broken symlink")),
            "{skipped:?}"
        );
        assert!(
            skipped
                .iter()
                .any(|m| m.contains("loop") && m.contains("re-enters")),
            "{skipped:?}"
        );
    }

    /// A change behind a link is a change to the skill.
    #[cfg(unix)]
    #[test]
    fn editing_a_linked_file_is_seen_as_a_difference() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tree_with_symlinks(tmp.path());
        let dst = tmp.path().join("dst");
        copy_dir_recursive(&src, &dst, None, &mut BTreeSet::new()).unwrap();

        fs::write(tmp.path().join("outside/lib.txt"), "edited").unwrap();

        assert!(dir_contents_differ(&src, &dst, None).unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn a_package_root_skips_what_resolves_outside_it() {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        fs::create_dir(root.join("outside")).unwrap();
        fs::write(root.join("outside/lib.txt"), "outside").unwrap();
        let package = root.join("package");
        let skill = package.join("skills/s");
        fs::create_dir_all(&skill).unwrap();
        fs::create_dir(package.join("shared")).unwrap();
        fs::write(package.join("shared/notes.txt"), "inside").unwrap();
        fs::write(skill.join("SKILL.md"), "skill").unwrap();
        symlink("../../shared/notes.txt", skill.join("notes.txt")).unwrap();
        symlink("../../shared", skill.join("shared")).unwrap();
        symlink("../../../outside/lib.txt", skill.join("lib.txt")).unwrap();
        symlink("../../../outside", skill.join("vendor")).unwrap();
        symlink("../../outside", package.join("skills/linked")).unwrap();

        let inside = ["SKILL.md", "notes.txt", "shared", "shared/notes.txt"];
        let cases: [(&str, &[&str], usize); 2] =
            [("skills/s", &inside, 2), ("skills/linked", &[], 1)];
        for (dir, kept, refused) in cases {
            let (entries, skipped) = walk_tree(&package.join(dir), Some(&package)).unwrap();
            let entries: Vec<&str> = entries
                .iter()
                .map(|(rel, _)| rel.to_str().unwrap())
                .collect();
            assert_eq!(entries, kept, "{dir}");
            assert_eq!(skipped.len(), refused, "{dir}: {skipped:?}");
        }
    }

    #[test]
    fn only_a_marker_file_marks_a_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let marked = tmp.path().join("marked");
        let project = tmp.path().join("project");
        let plain = tmp.path().join("plain");
        for dir in [&marked, &project, &plain] {
            fs::create_dir_all(dir.join("guide")).unwrap();
            fs::write(dir.join("guide/SKILL.md"), "").unwrap();
        }
        fs::write(marked.join(MARKER_FILE), "").unwrap();
        fs::create_dir(project.join(MARKER_FILE)).unwrap();

        for (dir, is_marked) in [(&marked, true), (&project, false), (&plain, false)] {
            assert_eq!(has_symposium_marker(dir), is_marked, "{}", dir.display());
            let mut found = Vec::new();
            skills::find_skill_files_recursive(dir, &mut found);
            assert_eq!(found.is_empty(), is_marked, "{}", dir.display());
        }
    }

    #[test]
    fn a_plain_tree_copies_and_compares_equal() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::write(src.join("SKILL.md"), "skill").unwrap();
        fs::write(src.join("sub/a.txt"), "a").unwrap();
        let dst = tmp.path().join("dst");

        copy_dir_recursive(&src, &dst, None, &mut BTreeSet::new()).unwrap();

        assert_eq!(fs::read_to_string(dst.join("sub/a.txt")).unwrap(), "a");
        assert!(!dir_contents_differ(&src, &dst, None).unwrap());
    }

    /// Managed metadata is excluded from the comparison, so writing the marker
    /// and gitignore into the destination does not make it look changed.
    #[test]
    fn managed_metadata_is_not_skill_content() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("SKILL.md"), "skill").unwrap();
        let dst = tmp.path().join("dst");

        copy_dir_recursive(&src, &dst, None, &mut BTreeSet::new()).unwrap();
        mark_generated_skill_directory(&dst, None).unwrap();

        assert!(!dir_contents_differ(&src, &dst, None).unwrap());
    }

    #[test]
    fn install_preserves_unmarked_directory_at_staging_path() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("SKILL.md"), "skill").unwrap();

        let skills = tmp.path().join("skills");
        let user_dir = skills.join(".symposium-tmp-alpha");
        fs::create_dir_all(&user_dir).unwrap();
        let notes = user_dir.join("notes.txt");
        fs::write(&notes, "user-owned notes").unwrap();
        assert!(!user_dir.join(MARKER_FILE).exists());

        // Either choose another staging path or fail safely. Neither outcome
        // may delete or adopt this pre-existing, unmarked directory.
        let _ = sync_skill_dir(
            &src,
            &skills.join("alpha"),
            tmp.path(),
            Duration::ZERO,
            &mut BTreeSet::new(),
            None,
            None,
        );

        assert_eq!(
            fs::read_to_string(&notes).expect("install must preserve user-owned files"),
            "user-owned notes"
        );
        assert!(!user_dir.join(MARKER_FILE).exists());
    }

    #[cfg(unix)]
    #[test]
    fn failed_install_leaves_the_slot_free() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("SKILL.md"), "skill").unwrap();
        let notes = src.join("notes.txt");
        fs::write(&notes, "notes").unwrap();
        fs::set_permissions(&notes, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read(&notes).is_ok() {
            return;
        }
        let skills = tmp.path().join("skills");
        let dst = skills.join("alpha");

        assert!(
            sync_skill_dir(
                &src,
                &dst,
                tmp.path(),
                Duration::ZERO,
                &mut BTreeSet::new(),
                None,
                None,
            )
            .is_err()
        );
        assert_eq!(fs::read_dir(&skills).unwrap().count(), 0);

        fs::set_permissions(&notes, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(
            sync_skill_dir(
                &src,
                &dst,
                tmp.path(),
                Duration::ZERO,
                &mut BTreeSet::new(),
                None,
                None,
            )
            .unwrap()
        );
        assert!(dst.join(MARKER_FILE).exists());
        assert_eq!(fs::read_to_string(dst.join("notes.txt")).unwrap(), "notes");
    }
}
