//! Per-directory persistent state: what the last sync from a directory found.
//!
//! Keyed on the directory a session starts in, not on the workspace root:
//! the root is what the package managers report, so knowing it would mean
//! asking them, which is what the recorded state lets a hook event skip.
//!
//! Stored under `~/.symposium/cache/workspaces/<name>-<hash>/state.json`.
//! The directory name uses the directory's final component for readability
//! and an 8-hex-char SHA-256 prefix of the full path for uniqueness.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config::Symposium;
use crate::pm::{DependencyFormat, PackageId, WorkspaceInfo};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorkspaceState {
    /// `None` until the first successful sync.
    #[serde(default, rename = "last-sync")]
    pub last_sync: Option<LastSync>,
    #[serde(default)]
    pub surfaced: BTreeSet<PackageId>,
    #[serde(default, rename = "pending-reloads")]
    pub pending_reloads: BTreeMap<String, PendingReloads>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingReloads {
    #[serde(default)]
    pub plugins: BTreeSet<String>,
    #[serde(default)]
    pub skills: BTreeSet<String>,
}

impl PendingReloads {
    pub fn is_empty(&self) -> bool {
        self.plugins.is_empty() && self.skills.is_empty()
    }
}

/// The last workspace and its dependencies, plus the inputs to recheck on a hook.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastSync {
    pub root: PathBuf,
    pub members: Vec<PathBuf>,
    pub deps: Vec<PackageId>,
    pub inputs: BTreeMap<PathBuf, Option<u64>>,
    #[serde(default)]
    env: Vec<String>,
    /// Every workspace has at least one PM that found its root. An empty
    /// map marks an older snapshot without losing the rest of the state.
    #[serde(default, rename = "dependency-formats")]
    pub project_pms: BTreeMap<String, DependencyFormat>,
    #[serde(default, rename = "config-hash")]
    config_hash: Option<String>,
}

impl WorkspaceState {
    pub fn load(sym: &Symposium, dir: &Path) -> Self {
        let path = state_file_path(sym, dir);
        let Ok(contents) = fs::read_to_string(path) else {
            return Self::default();
        };
        serde_json::from_str(&contents).unwrap_or_default()
    }

    pub fn save(&self, sym: &Symposium, dir: &Path) {
        let path = state_file_path(sym, dir);
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(contents) = serde_json::to_string_pretty(self) {
            let _ = fs::write(path, contents);
        }
    }

    /// The workspace and dependencies the last sync found, if every input is
    /// as it was then. A file that appeared or disappeared counts as changed.
    /// A workspace with no inputs is never fresh, since nothing would tell
    /// that its dependencies had changed.
    pub fn fresh(&self, sym: &Symposium) -> Option<(WorkspaceInfo, Vec<PackageId>)> {
        let last = self.last_sync.as_ref()?;
        let unchanged = !last.project_pms.is_empty()
            && !last.inputs.is_empty()
            && last.config_hash == Some(config_hash(sym, &last.env)?)
            && last
                .inputs
                .iter()
                .all(|(path, mtime)| crate::pm::file_mtime(path) == *mtime);
        unchanged.then(|| {
            let info = WorkspaceInfo {
                root: last.root.clone(),
                members: last.members.clone(),
                env: last.env.clone(),
                inputs: last.inputs.keys().cloned().collect(),
                project_pms: last.project_pms.clone(),
            };
            (info, last.deps.clone())
        })
    }

    pub fn surface(&mut self, pending: &[PackageId]) -> Vec<PackageId> {
        pending
            .iter()
            .filter(|id| self.surfaced.insert((*id).clone()))
            .cloned()
            .collect()
    }

    pub fn forget_reloads(&mut self, agent: &str, told: &PendingReloads) -> bool {
        let Some(pending) = self.pending_reloads.get_mut(agent) else {
            return false;
        };
        let before = pending.clone();
        pending.plugins.retain(|name| !told.plugins.contains(name));
        pending.skills.retain(|name| !told.skills.contains(name));
        let changed = *pending != before;
        if pending.is_empty() {
            self.pending_reloads.remove(agent);
        }
        changed
    }

    /// Record a sync over `info` and `deps`.
    pub fn record_sync(&mut self, sym: &Symposium, info: &WorkspaceInfo, deps: &[PackageId]) {
        self.last_sync = Some(LastSync {
            config_hash: config_hash(sym, &info.env),
            env: info.env.clone(),
            root: info.root.clone(),
            members: info.members.clone(),
            deps: deps.to_vec(),
            project_pms: info.project_pms.clone(),
            inputs: info
                .inputs
                .iter()
                .map(|path| (path.clone(), crate::pm::file_mtime(path)))
                .collect(),
        });
    }
}

/// Hash the configuration this invocation actually used. Reading config.toml
/// after sync could pair the old PM results with a concurrent edit.
fn config_hash(sym: &Symposium, env: &[String]) -> Option<String> {
    use sha2::{Digest, Sha256};
    // A malformed variable name from a PM must never reach var_os.
    if env
        .iter()
        .any(|name| name.is_empty() || name.contains(['=', '\0']))
    {
        return None;
    }
    let values: Vec<_> = env.iter().map(|name| (name, sym.env_var(name))).collect();
    let settings = serde_json::to_vec(&(&sym.config, values)).ok()?;
    Some(format!("{:x}", Sha256::digest(settings)))
}

fn state_file_path(sym: &Symposium, workspace_root: &Path) -> PathBuf {
    // Canonicalize so that symlink variants (e.g. /var vs /private/var on
    // macOS) hash to the same cache directory.
    let canonical =
        fs::canonicalize(workspace_root).unwrap_or_else(|_| workspace_root.to_path_buf());
    sym.cache_dir()
        .join("workspaces")
        .join(crate::pm::workspace_dir_name(&canonical))
        .join("state.json")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pm::{file_mtime, workspace_dir_name};

    #[test]
    fn workspace_dir_name_uses_tail_and_hash() {
        let name = workspace_dir_name(Path::new("/users/dev/symposium"));
        assert!(name.starts_with("symposium-"));
        assert_eq!(name.len(), "symposium-".len() + 8);
    }

    #[test]
    fn different_paths_same_tail_get_different_hashes() {
        let a = workspace_dir_name(Path::new("/home/alice/myproject"));
        let b = workspace_dir_name(Path::new("/home/bob/myproject"));
        assert_ne!(a, b);
        assert!(a.starts_with("myproject-"));
        assert!(b.starts_with("myproject-"));
    }

    /// A workspace whose one input is `lock` in `dir`.
    fn workspace_with_input(dir: &Path) -> WorkspaceInfo {
        WorkspaceInfo {
            root: dir.to_path_buf(),
            members: vec![dir.join("member")],
            inputs: vec![dir.join("lock")],
            env: vec!["VIRTUAL_ENV".into()],
            project_pms: BTreeMap::from([
                ("cargo".into(), DependencyFormat::Semver),
                ("pypi".into(), DependencyFormat::Python),
            ]),
        }
    }

    #[test]
    fn roundtrip_save_load() {
        let tmp = tempfile::tempdir().unwrap();
        let sym = Symposium::from_dir(tmp.path());
        let workspace = tmp.path().join("project");
        fs::create_dir_all(&workspace).unwrap();
        fs::write(workspace.join("lock"), "").unwrap();

        let mut state = WorkspaceState::default();
        state.record_sync(&sym, &workspace_with_input(&workspace), &[]);
        state.save(&sym, &workspace);

        let loaded = WorkspaceState::load(&sym, &workspace);
        assert_eq!(loaded.last_sync, state.last_sync);
        assert_eq!(
            loaded.fresh(&sym),
            Some((workspace_with_input(&workspace), vec![]))
        );
    }

    /// A project input can change more than once in the same second as
    /// packages are installed. Both changes must invalidate the snapshot.
    #[test]
    fn input_changes_within_a_second_are_visible() {
        use std::time::{Duration, SystemTime};
        let tmp = tempfile::tempdir().unwrap();
        let sym = Symposium::from_dir(tmp.path());
        let info = workspace_with_input(tmp.path());
        let input = &info.inputs[0];
        let file = fs::File::create(input).unwrap();
        let base = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let mut state = WorkspaceState::default();
        file.set_modified(base).unwrap();
        state.record_sync(&sym, &info, &[]);
        file.set_modified(base + Duration::from_millis(500))
            .unwrap();
        assert!(state.fresh(&sym).is_none());
    }

    #[test]
    fn old_snapshots_are_stale_but_keep_consent_notice_history() {
        let tmp = tempfile::tempdir().unwrap();
        let sym = Symposium::from_dir(tmp.path());
        let mut state = WorkspaceState::default();
        state.record_sync(&sym, &workspace_with_input(tmp.path()), &[]);
        let pending = PackageId::new("cargo", "example", "1.0.0");
        state.surface(std::slice::from_ref(&pending));
        let mut old = serde_json::to_value(&state).unwrap();
        old["last-sync"]
            .as_object_mut()
            .unwrap()
            .remove("dependency-formats");
        old["last-sync"]["project-pms"] = serde_json::json!(["cargo"]);
        let loaded = serde_json::from_value::<WorkspaceState>(old).unwrap();
        assert!(loaded.fresh(&sym).is_none());
        assert!(loaded.surfaced.contains(&pending));
    }

    #[test]
    fn a_config_edit_during_sync_invalidates_the_next_hook() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        fs::write(&path, "[[package-manager]]\nname='npm'\ncommand='node'").unwrap();
        let original = Symposium::from_dir(tmp.path());
        // The current hook already constructed its PMs from the old config.
        fs::write(&path, "[[package-manager]]\nname='npm'\ncommand='deno'").unwrap();
        let mut state = WorkspaceState::default();
        state.record_sync(&original, &workspace_with_input(tmp.path()), &[]);

        let next = Symposium::from_dir(tmp.path());
        assert!(state.fresh(&next).is_none());
        state.record_sync(&next, &workspace_with_input(tmp.path()), &[]);
        fs::write(
            &path,
            "# Same settings\n[[package-manager]]\nname='npm'\ncommand='deno'",
        )
        .unwrap();
        assert!(state.fresh(&Symposium::from_dir(tmp.path())).is_some());
    }

    #[test]
    fn never_synced_is_stale() {
        let tmp = tempfile::tempdir().unwrap();
        let sym = Symposium::from_dir(tmp.path());
        assert_eq!(WorkspaceState::default().fresh(&sym), None);
    }

    /// With no inputs, nothing would show that the dependencies changed.
    #[test]
    fn a_workspace_without_inputs_is_never_fresh() {
        let tmp = tempfile::tempdir().unwrap();
        let sym = Symposium::from_dir(tmp.path());
        let mut state = WorkspaceState::default();
        let workspace = WorkspaceInfo {
            inputs: vec![],
            ..workspace_with_input(tmp.path())
        };
        state.record_sync(&sym, &workspace, &[]);
        assert_eq!(state.fresh(&sym), None);
    }

    #[test]
    fn fresh_until_an_input_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let sym = Symposium::from_dir(tmp.path());
        fs::write(tmp.path().join("lock"), "").unwrap();

        let mut state = WorkspaceState::default();
        state.record_sync(&sym, &workspace_with_input(tmp.path()), &[]);
        assert!(state.fresh(&sym).is_some());

        let last = state.last_sync.as_mut().unwrap();
        last.inputs.insert(tmp.path().join("lock"), Some(0));
        assert_eq!(state.fresh(&sym), None);
    }

    #[test]
    fn an_input_that_appears_or_disappears_is_a_change() {
        let tmp = tempfile::tempdir().unwrap();
        let sym = Symposium::from_dir(tmp.path());
        let lock = tmp.path().join("lock");

        let mut state = WorkspaceState::default();
        state.record_sync(&sym, &workspace_with_input(tmp.path()), &[]);
        assert!(state.fresh(&sym).is_some());
        fs::write(&lock, "").unwrap();
        assert_eq!(state.fresh(&sym), None);

        state.record_sync(&sym, &workspace_with_input(tmp.path()), &[]);
        assert_eq!(
            state.last_sync.as_ref().unwrap().inputs[&lock],
            file_mtime(&lock)
        );
        fs::remove_file(&lock).unwrap();
        assert_eq!(state.fresh(&sym), None);
    }
}
