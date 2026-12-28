//! Workspace dependency types and resolution.
//!
//! [`WorkspaceDeps`] resolves and caches the crate dependency graph for a Cargo
//! workspace: the `cargo metadata` invocation, its disk cache, and the types
//! that come out. This is the cargo PM's private business: Symposium learns
//! the workspace through the PM's `project_info` and `list_deps`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::SystemTime;
use std::{fmt::Write as _, fs};

use cargo_metadata::{CargoOpt, MetadataCommand};
use serde::{Deserialize, Serialize};

/// A crate in the workspace's direct dependency graph.
#[non_exhaustive]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceCrate {
    /// The crate name as published (e.g. `"serde"`, `"tokio"`).
    pub name: String,
    /// The resolved version.
    pub version: semver::Version,
    /// Local source path for path dependencies (unpublished, so `fetch` must
    /// resolve them locally). `None` for registry crates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
    /// The crate's extracted source directory, from `cargo metadata`'s
    /// `manifest_path`. Populated for *every* resolved dependency — registry
    /// crates included, since `cargo metadata` already extracted them — so the
    /// source can be inspected or fetched without a fresh cargo probe.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_dir: Option<PathBuf>,
}

impl WorkspaceCrate {
    /// A crate whose source lives at `path` (a path dependency), or a registry
    /// crate when `path` is `None`. `source_dir` defaults to `path`; use
    /// [`with_source_dir`](Self::with_source_dir) for a registry crate whose
    /// extracted source is known.
    pub fn new(name: String, version: semver::Version, path: Option<PathBuf>) -> Self {
        Self {
            name,
            version,
            source_dir: path.clone(),
            path,
        }
    }

    /// Set the extracted source directory (from `cargo metadata`).
    pub fn with_source_dir(mut self, source_dir: Option<PathBuf>) -> Self {
        self.source_dir = source_dir;
        self
    }
}

/// The resolved workspace: root path + dependency list + member directories.
#[non_exhaustive]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoadedWorkspace {
    /// Workspace root directory.
    pub root: PathBuf,
    /// Direct dependencies of all workspace members.
    pub crates: Vec<WorkspaceCrate>,
    pub member_crates: Vec<WorkspaceCrate>,
}

/// On-disk cache format. Adding a field is a compatible cache bump: an old
/// cache file fails to deserialize, reads as a miss, and is rebuilt.
#[derive(Serialize, Deserialize)]
struct DiskCache {
    inputs: BTreeMap<PathBuf, Option<SystemTime>>,
    root: PathBuf,
    crates: Vec<WorkspaceCrate>,
    member_crates: Vec<WorkspaceCrate>,
}

/// Lazy, cached workspace dependency resolver.
///
/// The first `load()` checks the disk cache (valid while `Cargo.lock` and the
/// root and member manifests keep their modification times); on
/// miss it runs `cargo metadata` (expensive) and writes through to disk, unless
/// `Cargo.lock` or the root manifest changed while it ran (the result may
/// predate the change). The
/// result is memoized in a [`OnceLock`], so resolution happens at most once per
/// instance and every method reads through a shared `&self` — which lets a
/// single resolver be shared (held as an [`Arc`] by a
/// [`CargoPm`](crate::CargoPm)) rather than each caller resolving its own.
pub struct WorkspaceDeps {
    cwd: PathBuf,
    config: crate::CargoPmConfig,
    cached: OnceLock<Result<Arc<LoadedWorkspace>, Option<String>>>,
}

impl WorkspaceDeps {
    pub fn new(cwd: impl Into<PathBuf>, config: crate::CargoPmConfig) -> Self {
        Self {
            cwd: cwd.into(),
            config,
            cached: OnceLock::new(),
        }
    }

    /// A pre-resolved resolver for tests: skips `cargo metadata` and returns
    /// exactly `crates` (rooted at `root`, no members).
    #[doc(hidden)]
    pub fn fixture(root: impl Into<PathBuf>, crates: Vec<WorkspaceCrate>) -> Arc<Self> {
        let root = root.into();
        let cached = OnceLock::new();
        let _ = cached.set(Ok(Arc::new(LoadedWorkspace {
            root: root.clone(),
            crates,
            member_crates: Vec::new(),
        })));
        Arc::new(Self {
            cwd: root,
            config: crate::CargoPmConfig::default(),
            cached,
        })
    }

    /// A resolver pre-set to "no workspace" — it never runs `cargo metadata`.
    /// Backs workspace-independent operations (registry listing, crates.io
    /// search).
    pub fn detached() -> Self {
        let cached = OnceLock::new();
        let _ = cached.set(Err(None));
        Self {
            cwd: PathBuf::new(),
            config: crate::CargoPmConfig::default(),
            cached,
        }
    }

    /// The working directory this was constructed with.
    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    /// Load (or return cached) workspace metadata.
    /// Returns `None` if not inside a Cargo workspace.
    pub fn load(&self) -> Option<&Arc<LoadedWorkspace>> {
        self.cached.get_or_init(|| self.resolve()).as_ref().ok()
    }

    pub fn require(&self) -> anyhow::Result<&Arc<LoadedWorkspace>> {
        match self.cached.get_or_init(|| self.resolve()) {
            Ok(loaded) => Ok(loaded),
            Err(None) => anyhow::bail!("not in a Rust workspace"),
            Err(Some(e)) => anyhow::bail!("{e}"),
        }
    }

    /// The workspace, `None` outside one, or why `cargo metadata` could not
    /// describe it.
    pub fn try_load(&self) -> Result<Option<&Arc<LoadedWorkspace>>, String> {
        match self.cached.get_or_init(|| self.resolve()) {
            Ok(loaded) => Ok(Some(loaded)),
            Err(None) => Ok(None),
            Err(Some(e)) => Err(e.clone()),
        }
    }

    /// Convenience: crate list (empty slice if not in a workspace).
    pub fn crates(&self) -> &[WorkspaceCrate] {
        match self.load() {
            Some(w) => &w.crates,
            None => &[],
        }
    }

    pub fn member_crates(&self) -> &[WorkspaceCrate] {
        match self.load() {
            Some(w) => &w.member_crates,
            None => &[],
        }
    }

    /// The one-time resolution: disk cache, then `cargo metadata` on miss.
    fn resolve(&self) -> Result<Arc<LoadedWorkspace>, Option<String>> {
        let cache = self.workspace_cache();

        if let Some((_, dir)) = &cache
            && let Some(loaded) = try_disk_cache(dir)
        {
            return Ok(Arc::new(loaded));
        }

        let before = cache.as_ref().map(|(root, _)| cache_inputs(root, &[]));
        let loaded = load_workspace(&self.cwd, self.config.cargo.as_deref()).map_err(|e| {
            if !self
                .cwd
                .ancestors()
                .any(|dir| dir.join("Cargo.toml").is_file())
            {
                return None;
            }
            tracing::warn!(error = %e, "cargo metadata failed");
            Some(e)
        })?;

        if let Some((root, dir)) = &cache
            && before.as_ref() == Some(&cache_inputs(root, &[]))
        {
            write_disk_cache(dir, &loaded);
        }

        Ok(Arc::new(loaded))
    }

    /// The workspace root and its cache directory, via `cargo locate-project
    /// --workspace` (~10ms, no dep resolution). `None` when not in a workspace.
    fn workspace_cache(&self) -> Option<(PathBuf, PathBuf)> {
        let root = locate_workspace_root(&self.cwd, self.config.cargo.as_deref())?;
        let canonical = fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
        let dir = self
            .config
            .cache_dir
            .as_ref()?
            .join("workspaces")
            .join(workspace_dir_name(&canonical));
        Some((root, dir))
    }
}

fn try_disk_cache(ws_cache_dir: &Path) -> Option<LoadedWorkspace> {
    let cache_file = ws_cache_dir.join("workspace-deps.json");
    let contents = fs::read_to_string(&cache_file).ok()?;
    let cached: DiskCache = serde_json::from_str(&contents).ok()?;
    if cached.inputs != cache_inputs(&cached.root, &cached.member_crates) {
        return None;
    }

    Some(LoadedWorkspace {
        root: cached.root,
        crates: cached.crates,
        member_crates: cached.member_crates,
    })
}

fn write_disk_cache(ws_cache_dir: &Path, loaded: &LoadedWorkspace) {
    let disk = DiskCache {
        inputs: cache_inputs(&loaded.root, &loaded.member_crates),
        root: loaded.root.clone(),
        crates: loaded.crates.clone(),
        member_crates: loaded.member_crates.clone(),
    };

    let _ = fs::create_dir_all(ws_cache_dir);
    let _ = fs::write(
        ws_cache_dir.join("workspace-deps.json"),
        serde_json::to_string_pretty(&disk).unwrap_or_default(),
    );
}

/// What `cargo metadata`'s answer depends on: the lockfile and the root and
/// member manifests, each with its modification time (`None` if absent).
fn cache_inputs(root: &Path, members: &[WorkspaceCrate]) -> BTreeMap<PathBuf, Option<SystemTime>> {
    let manifests = members
        .iter()
        .filter_map(|member| member.path.as_deref())
        .map(|dir| dir.join("Cargo.toml"));
    [root.join("Cargo.lock"), root.join("Cargo.toml")]
        .into_iter()
        .chain(manifests)
        .map(|path| {
            let modified = fs::metadata(&path).and_then(|m| m.modified()).ok();
            (path, modified)
        })
        .collect()
}

/// Find workspace root via `cargo locate-project --workspace`.
/// Fast (~10-50ms), no dep resolution.
fn locate_workspace_root(cwd: &Path, cargo_path: Option<&Path>) -> Option<PathBuf> {
    let cargo = cargo_path.unwrap_or(Path::new("cargo"));
    let output = std::process::Command::new(cargo)
        .args(["locate-project", "--workspace", "--message-format=plain"])
        .current_dir(cwd)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;

    if !output.status.success() {
        return None;
    }

    let manifest = String::from_utf8(output.stdout).ok()?;
    Path::new(manifest.trim()).parent().map(|p| p.to_path_buf())
}

/// Compute a human-readable, unique directory name for a workspace root.
///
/// Format: `<tail>-<8-hex-sha256-prefix>` where `tail` is the final path
/// component. Used to derive per-workspace cache directories.
pub fn workspace_dir_name(workspace_root: &Path) -> String {
    use sha2::{Digest, Sha256};

    let tail = workspace_root
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("workspace");

    let digest = Sha256::digest(workspace_root.as_os_str().as_encoded_bytes());
    let mut hash = String::with_capacity(8);
    for byte in &digest[..4] {
        write!(hash, "{byte:02x}").unwrap();
    }

    format!("{tail}-{hash}")
}

/// Nanoseconds since the Unix epoch. Several workspace or environment
/// changes can happen within one second.
/// Returns `None` if the file doesn't exist or its metadata can't be read.
pub fn file_mtime(path: &Path) -> Option<u64> {
    let meta = fs::metadata(path).ok()?;
    let mtime = meta.modified().ok()?;
    mtime
        .duration_since(SystemTime::UNIX_EPOCH)
        .ok()?
        .as_nanos()
        .try_into()
        .ok()
}

/// Run `cargo metadata` and extract workspace root + direct deps.
fn load_workspace(cwd: &Path, cargo_path: Option<&Path>) -> Result<LoadedWorkspace, String> {
    let mut cmd = MetadataCommand::new();
    cmd.features(CargoOpt::AllFeatures).current_dir(cwd);
    if let Some(path) = cargo_path {
        cmd.cargo_path(path);
    }
    let metadata = cmd.exec().map_err(|e| e.to_string())?;

    let root = metadata.workspace_root.clone().into_std_path_buf();

    let resolve = metadata
        .resolve
        .as_ref()
        .ok_or("`cargo metadata` returned no dependency resolution")?;

    let ws_members: HashSet<_> = metadata.workspace_members.iter().collect();
    let mut direct_dep_ids: HashSet<&cargo_metadata::PackageId> = HashSet::new();

    for node in &resolve.nodes {
        if ws_members.contains(&node.id) {
            for dep in &node.deps {
                direct_dep_ids.insert(&dep.pkg);
            }
        }
    }

    let path_overrides: HashMap<String, PathBuf> = metadata
        .packages
        .iter()
        .filter(|p| p.source.is_none())
        .filter_map(|p| {
            p.manifest_path
                .parent()
                .map(|dir| (p.name.clone(), dir.into()))
        })
        .collect();

    let mut crates: Vec<_> = metadata
        .packages
        .iter()
        .filter(|p| direct_dep_ids.contains(&p.id) && !ws_members.contains(&p.id))
        .filter_map(|p| {
            semver::Version::parse(&p.version.to_string())
                .ok()
                .map(|v| WorkspaceCrate {
                    path: path_overrides.get(&p.name).cloned(),
                    source_dir: p.manifest_path.parent().map(|dir| dir.into()),
                    name: p.name.to_string(),
                    version: v,
                })
        })
        .collect();

    crates.sort_by(|a, b| a.name.cmp(&b.name));
    crates.dedup_by(|a, b| a.name == b.name);

    let mut member_crates: Vec<WorkspaceCrate> = metadata
        .packages
        .iter()
        .filter(|p| ws_members.contains(&p.id))
        .filter_map(|p| {
            let version = semver::Version::parse(&p.version.to_string()).ok()?;
            let dir = p.manifest_path.parent()?.into();
            Some(WorkspaceCrate::new(p.name.to_string(), version, Some(dir)))
        })
        .collect();
    member_crates.sort_by(|a, b| a.path.cmp(&b.path));

    Ok(LoadedWorkspace {
        root,
        crates,
        member_crates,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn backdate(path: &Path) {
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(10))
            .unwrap();
    }

    #[test]
    fn the_disk_cache_holds_until_the_lockfile_or_a_member_manifest_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("workspace");
        let member = root.join("member");
        fs::create_dir_all(&member).unwrap();
        for manifest in [
            root.join("Cargo.toml"),
            root.join("Cargo.lock"),
            member.join("Cargo.toml"),
        ] {
            fs::write(manifest, "").unwrap();
        }
        let loaded = LoadedWorkspace {
            root: root.clone(),
            crates: Vec::new(),
            member_crates: vec![WorkspaceCrate::new(
                "member".into(),
                semver::Version::new(0, 1, 0),
                Some(member.clone()),
            )],
        };
        let cache = tmp.path().join("cache");

        write_disk_cache(&cache, &loaded);
        assert!(try_disk_cache(&cache).is_some());

        backdate(&member.join("Cargo.toml"));
        assert!(try_disk_cache(&cache).is_none());

        write_disk_cache(&cache, &loaded);
        assert!(try_disk_cache(&cache).is_some());
        fs::remove_file(root.join("Cargo.lock")).unwrap();
        assert!(try_disk_cache(&cache).is_none());
    }
}

#[cfg(all(test, unix))]
mod cache_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;
    use std::time::Duration;

    fn workspace_with_an_old_lock(root: &Path) {
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"ws\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/lib.rs"), "").unwrap();
        let status = Command::new("cargo")
            .args(["generate-lockfile", "--offline"])
            .current_dir(root)
            .status()
            .unwrap();
        assert!(status.success());
        set_mtime(&root.join("Cargo.lock"), 100);
    }

    fn set_mtime(path: &Path, millis: u64) {
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(
                SystemTime::UNIX_EPOCH
                    + Duration::from_secs(1_000_000_000)
                    + Duration::from_millis(millis),
            )
            .unwrap();
    }

    fn cargo_running(dir: &Path, after_metadata: &str) -> PathBuf {
        let script = dir.join("mock-cargo");
        fs::write(
            &script,
            format!(
                "#!/bin/sh\nif [ \"$1\" = metadata ]; then\n  out=$(cargo \"$@\") || exit $?\n  {after_metadata}\n  printf '%s\\n' \"$out\"\n  exit 0\nfi\nexec cargo \"$@\"\n"
            ),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        script
    }

    fn resolve_with(root: &Path, cache: &Path, cargo: PathBuf) -> PathBuf {
        let deps = WorkspaceDeps::new(
            root,
            crate::CargoPmConfig {
                cache_dir: Some(cache.to_path_buf()),
                cargo: Some(cargo),
            },
        );
        assert!(deps.load().is_some());
        cache
            .join("workspaces")
            .join(workspace_dir_name(&fs::canonicalize(root).unwrap()))
            .join("workspace-deps.json")
    }

    #[test]
    fn a_lock_edited_while_metadata_runs_is_not_cached() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("ws");
        fs::create_dir_all(&root).unwrap();
        workspace_with_an_old_lock(&root);
        let later = tmp.path().join("later");
        fs::write(&later, "").unwrap();
        set_mtime(&later, 800);
        let cargo = cargo_running(
            tmp.path(),
            &format!(
                "touch -r '{}' '{}'",
                later.display(),
                root.join("Cargo.lock").display()
            ),
        );

        let cache_file = resolve_with(&root, &tmp.path().join("cache"), cargo);

        assert!(
            !cache_file.exists(),
            "dependencies resolved before the edit were cached under the edited lock's time"
        );
    }

    #[test]
    fn a_lock_left_alone_while_metadata_runs_is_cached() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("ws");
        fs::create_dir_all(&root).unwrap();
        workspace_with_an_old_lock(&root);
        let cargo = cargo_running(tmp.path(), ":");

        let cache_file = resolve_with(&root, &tmp.path().join("cache"), cargo);

        assert!(cache_file.is_file());
    }
}
