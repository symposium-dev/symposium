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
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::config::Symposium;
use crate::pm::{PackageId, WorkspaceInfo};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceState {
    /// `None` until the first successful sync.
    #[serde(default, rename = "last-sync")]
    pub last_sync: Option<LastSync>,
    #[serde(default)]
    pub surfaced: BTreeSet<PackageId>,
    /// New for each created state, so a token from before a cache reset settles nothing after it.
    #[serde(default)]
    pub epoch: u64,
    #[serde(default, rename = "notice-generation")]
    pub notice_generation: u64,
    #[serde(default, rename = "notice-settled")]
    pub notice_settled: u64,
    #[serde(default, rename = "notice-deferred")]
    pub notice_deferred: u64,
    #[serde(default, rename = "pending-reloads")]
    pub pending_reloads: BTreeMap<String, PendingReloads>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwedNotice {
    epoch: u64,
    generation: u64,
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

/// What a sync found: the workspace and its dependencies, with each input's
/// modification time then (`None` for a file that did not exist, or whose time
/// was not read before the sync resolved).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastSync {
    pub root: PathBuf,
    pub members: Vec<PathBuf>,
    pub deps: Vec<PackageId>,
    pub inputs: BTreeMap<PathBuf, Option<u64>>,
}

impl WorkspaceState {
    pub fn load(sym: &Symposium, dir: &Path) -> Self {
        read(&state_file_path(sym, dir))
    }

    /// Under a per-directory lock, so two hooks never overwrite each other's changes.
    pub fn update<R>(sym: &Symposium, dir: &Path, change: impl FnOnce(&mut Self) -> R) -> R {
        let path = state_file_path(sym, dir);
        let parent = path.parent().map(Path::to_path_buf).unwrap_or_default();
        let _ = fs::create_dir_all(&parent);
        let _lock = lock(&parent)
            .inspect_err(|error| {
                tracing::debug!(%error, dir = %parent.display(), "cannot lock the workspace state, changing it unlocked");
            })
            .ok();
        let before = read(&path);
        let mut state = before.clone();
        if state.epoch == 0 {
            state.epoch = new_epoch();
        }
        let result = change(&mut state);
        let changed = Self {
            epoch: before.epoch,
            ..state.clone()
        } != before;
        if changed {
            write(&state, &path, &parent);
        }
        result
    }

    pub fn owe_notice(&mut self) {
        self.notice_generation += 1;
    }

    pub fn owed_notice(&self) -> Option<OwedNotice> {
        (self.notice_generation > self.notice_settled).then_some(OwedNotice {
            epoch: self.epoch,
            generation: self.notice_generation,
        })
    }

    /// An event with unchanged inputs skips a notice an incomplete check set
    /// aside, so a failing package manager is asked again at the next sync
    /// rather than on every event.
    pub fn notice_to_check(&self) -> Option<OwedNotice> {
        self.owed_notice()
            .filter(|owed| owed.generation > self.notice_deferred)
    }

    pub fn defer_notice(&mut self, owed: OwedNotice) {
        if owed.epoch == self.epoch {
            self.notice_deferred = self.notice_deferred.max(owed.generation);
        }
    }

    pub fn settle_notice(&mut self, owed: OwedNotice) -> bool {
        let settles = owed.epoch == self.epoch && owed.generation > self.notice_settled;
        if settles {
            self.notice_settled = owed.generation;
        }
        settles
    }

    /// Read before resolving, so an input changed while a sync resolves leaves the state stale.
    pub fn sample_inputs(&self) -> BTreeMap<PathBuf, Option<u64>> {
        self.last_sync
            .iter()
            .flat_map(|last| last.inputs.keys())
            .map(|path| (path.clone(), crate::pm::file_mtime(path)))
            .collect()
    }

    /// The workspace and dependencies the last sync found, if every input is
    /// as it was then. A file that appeared or disappeared counts as changed.
    /// A workspace with no inputs is never fresh, since nothing would tell
    /// that its dependencies had changed.
    pub fn fresh(&self) -> Option<(WorkspaceInfo, Vec<PackageId>)> {
        let last = self.last_sync.as_ref()?;
        let unchanged = !last.inputs.is_empty()
            && last
                .inputs
                .iter()
                .all(|(path, mtime)| crate::pm::file_mtime(path) == *mtime);
        unchanged.then(|| {
            let info = WorkspaceInfo {
                root: last.root.clone(),
                members: last.members.clone(),
                inputs: last.inputs.keys().cloned().collect(),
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
    pub fn record_sync(
        &mut self,
        info: &WorkspaceInfo,
        deps: &[PackageId],
        sampled: &BTreeMap<PathBuf, Option<u64>>,
    ) {
        self.notice_deferred = 0;
        self.last_sync = Some(LastSync {
            root: info.root.clone(),
            members: info.members.clone(),
            deps: deps.to_vec(),
            inputs: info
                .inputs
                .iter()
                .map(|path| (path.clone(), sampled.get(path).copied().flatten()))
                .collect(),
        });
    }
}

fn read(path: &Path) -> WorkspaceState {
    let Ok(contents) = fs::read_to_string(path) else {
        return WorkspaceState::default();
    };
    serde_json::from_str(&contents).unwrap_or_default()
}

fn write(state: &WorkspaceState, path: &Path, dir: &Path) {
    let Ok(contents) = serde_json::to_string_pretty(state) else {
        return;
    };
    let Ok(mut temp) = tempfile::NamedTempFile::new_in(dir) else {
        return;
    };
    if temp.write_all(contents.as_bytes()).is_ok() {
        let _ = temp.persist(path);
    }
}

fn lock(dir: &Path) -> std::io::Result<fs::File> {
    let file = fs::File::options()
        .create(true)
        .write(true)
        .truncate(false)
        .open(dir.join("state.lock"))?;
    file.lock()?;
    Ok(file)
}

fn new_epoch() -> u64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos() as u64);
    (nanos ^ (u64::from(std::process::id()) << 32)).max(1)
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
        }
    }

    fn sampled(dir: &Path) -> BTreeMap<PathBuf, Option<u64>> {
        let lock = dir.join("lock");
        BTreeMap::from([(lock.clone(), file_mtime(&lock))])
    }

    #[test]
    fn an_input_not_read_before_the_sync_resolved_reads_as_changed() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("lock"), "").unwrap();

        let mut state = WorkspaceState::default();
        state.record_sync(&workspace_with_input(tmp.path()), &[], &BTreeMap::new());
        assert_eq!(state.fresh(), None);
        let sampled = state.sample_inputs();
        state.record_sync(&workspace_with_input(tmp.path()), &[], &sampled);
        assert!(state.fresh().is_some());
    }

    #[test]
    fn a_change_without_the_lock_is_still_saved() {
        let tmp = tempfile::tempdir().unwrap();
        let sym = Symposium::from_dir(tmp.path());
        let dir = tmp.path().join("project");
        fs::create_dir_all(&dir).unwrap();
        let path = state_file_path(&sym, &dir);
        fs::create_dir_all(path.parent().unwrap().join("state.lock")).unwrap();

        WorkspaceState::update(&sym, &dir, WorkspaceState::owe_notice);
        assert_eq!(WorkspaceState::load(&sym, &dir).notice_generation, 1);
    }

    #[test]
    fn roundtrip_save_load() {
        let tmp = tempfile::tempdir().unwrap();
        let sym = Symposium::from_dir(tmp.path());
        let workspace = tmp.path().join("project");
        fs::create_dir_all(&workspace).unwrap();
        fs::write(workspace.join("lock"), "").unwrap();

        let recorded = WorkspaceState::update(&sym, &workspace, |state| {
            state.record_sync(&workspace_with_input(&workspace), &[], &sampled(&workspace));
            state.last_sync.clone()
        });

        let loaded = WorkspaceState::load(&sym, &workspace);
        assert_eq!(loaded.last_sync, recorded);
        assert_eq!(
            loaded.fresh(),
            Some((workspace_with_input(&workspace), vec![]))
        );
    }

    #[test]
    fn never_synced_is_stale() {
        assert_eq!(WorkspaceState::default().fresh(), None);
    }

    /// With no inputs, nothing would show that the dependencies changed.
    #[test]
    fn a_workspace_without_inputs_is_never_fresh() {
        let tmp = tempfile::tempdir().unwrap();
        let mut state = WorkspaceState::default();
        let workspace = WorkspaceInfo {
            inputs: vec![],
            ..workspace_with_input(tmp.path())
        };
        state.record_sync(&workspace, &[], &BTreeMap::new());
        assert_eq!(state.fresh(), None);
    }

    #[test]
    fn fresh_until_an_input_changes() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("lock"), "").unwrap();

        let mut state = WorkspaceState::default();
        state.record_sync(&workspace_with_input(tmp.path()), &[], &sampled(tmp.path()));
        assert!(state.fresh().is_some());

        let last = state.last_sync.as_mut().unwrap();
        last.inputs.insert(tmp.path().join("lock"), Some(0));
        assert_eq!(state.fresh(), None);
    }

    #[test]
    fn an_input_that_appears_or_disappears_is_a_change() {
        let tmp = tempfile::tempdir().unwrap();
        let lock = tmp.path().join("lock");

        let mut state = WorkspaceState::default();
        state.record_sync(&workspace_with_input(tmp.path()), &[], &sampled(tmp.path()));
        assert!(state.fresh().is_some());
        fs::write(&lock, "").unwrap();
        assert_eq!(state.fresh(), None);

        state.record_sync(&workspace_with_input(tmp.path()), &[], &sampled(tmp.path()));
        assert_eq!(
            state.last_sync.as_ref().unwrap().inputs[&lock],
            file_mtime(&lock)
        );
        fs::remove_file(&lock).unwrap();
        assert_eq!(state.fresh(), None);
    }

    #[test]
    fn an_update_that_starts_during_another_is_not_lost() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("project");
        fs::create_dir_all(&dir).unwrap();
        let sym = || Symposium::from_dir(tmp.path());
        let examined = WorkspaceState::update(&sym(), &dir, |state| {
            state.owe_notice();
            state.owed_notice().unwrap()
        });

        let (loaded_tx, loaded_rx) = std::sync::mpsc::channel();
        let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
        let (owed_tx, owed_rx) = std::sync::mpsc::channel();
        let dir = dir.as_path();
        let landed_early = std::thread::scope(|scope| {
            scope.spawn(move || {
                WorkspaceState::update(&sym(), dir, |state| {
                    loaded_tx.send(()).unwrap();
                    go_rx.recv().unwrap();
                    state.settle_notice(examined)
                })
            });
            loaded_rx.recv().unwrap();
            scope.spawn(move || {
                WorkspaceState::update(&sym(), dir, WorkspaceState::owe_notice);
                owed_tx.send(()).unwrap();
            });
            let wait = std::time::Duration::from_millis(200);
            let landed_early = owed_rx.recv_timeout(wait).is_ok();
            go_tx.send(()).unwrap();
            landed_early
        });
        assert!(
            !landed_early,
            "a newer change landed while the settlement was still open"
        );

        let state = WorkspaceState::load(&sym(), dir);
        assert_eq!(state.notice_generation, 2);
        assert_eq!(state.notice_settled, 1);
        assert!(state.owed_notice().is_some());
    }

    #[test]
    fn a_deferred_notice_waits_for_the_next_sync_or_a_newer_change() {
        let tmp = tempfile::tempdir().unwrap();
        let mut state = WorkspaceState {
            epoch: 1,
            ..Default::default()
        };
        state.owe_notice();
        let deferred = state.owed_notice().unwrap();
        state.defer_notice(deferred);
        assert_eq!(state.notice_to_check(), None);
        assert_eq!(state.owed_notice(), Some(deferred));

        state.record_sync(&workspace_with_input(tmp.path()), &[], &BTreeMap::new());
        assert_eq!(state.notice_to_check(), Some(deferred));

        state.defer_notice(deferred);
        state.owe_notice();
        let newer = state.notice_to_check().unwrap();
        assert_ne!(newer, deferred);
    }

    #[test]
    fn a_notice_owed_before_a_reset_does_not_settle_one_owed_after_it() {
        let tmp = tempfile::tempdir().unwrap();
        let sym = Symposium::from_dir(tmp.path());
        let dir = tmp.path().join("project");
        fs::create_dir_all(&dir).unwrap();
        let before_reset = WorkspaceState::update(&sym, &dir, |state| {
            state.owe_notice();
            state.owed_notice().unwrap()
        });

        fs::remove_dir_all(sym.cache_dir()).unwrap();
        let after_reset = WorkspaceState::update(&sym, &dir, |state| {
            state.owe_notice();
            state.owed_notice().unwrap()
        });
        assert!(!WorkspaceState::update(&sym, &dir, |state| state.settle_notice(before_reset)));
        assert_eq!(
            WorkspaceState::load(&sym, &dir).owed_notice(),
            Some(after_reset)
        );

        assert!(WorkspaceState::update(&sym, &dir, |state| state.settle_notice(after_reset)));
        assert_eq!(WorkspaceState::load(&sym, &dir).owed_notice(), None);
    }
}
