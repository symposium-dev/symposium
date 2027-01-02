//! Acquisition and caching of tool binaries for symposium plugins.
//!
//! This crate provides the machinery to install cargo binaries and clone GitHub
//! repositories into a local cache. It is used by both the main `symposium`
//! binary and by hook handlers that need to invoke external tools.
#![deny(missing_docs)]

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

pub mod git;
pub mod process_tree;

/// Records the crates.io version resolved by the last freshness check, so a
/// `None` acquire can reuse it without re-querying. Lives at
/// `<cache>/binaries/<crate>/current`.
const CURRENT_VERSION_FILENAME: &str = "current";

/// Records the git commit a `cargo + git` binary was last installed from, so a
/// freshness check can skip the reinstall when the branch hasn't moved. Lives
/// inside the binary's version-keyed cache dir.
const COMMIT_SHA_FILENAME: &str = ".commit-sha";

/// Marks a crates.io release that a source pinning its version was served
/// from, so an install that pins no version does not remove it.
const PINNED_RELEASE_FILENAME: &str = ".pinned";

const FAILURE_SUFFIX: &str = ".failed";

const FAILURE_LIFETIME: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

// cargo builds an install in a fresh directory under `$TMPDIR`, which a killed
// build leaves behind, along with the temporary files of the compilers it was
// running. A fixed directory in the cache, holding both, is found again by the
// next attempt and removed once cargo exits, whether the install succeeded or
// failed. cargo releases its own lock on it before that, so installs of one
// crate take turns on `install.lock`.
const BUILD_DIRNAME: &str = "build";

const INSTALL_LOCK_FILENAME: &str = "install.lock";

const INSTALL_LOCK_POLL: std::time::Duration = std::time::Duration::from_millis(50);

/// Minimal context needed for acquisition.
///
/// Replaces the full `Symposium` config struct — hook handlers construct this
/// directly from environment or hardcoded paths.
#[derive(Debug, Clone)]
pub struct InstallContext {
    cache_dir: PathBuf,
    cargo_bin: Option<PathBuf>,
    foreground: bool,
}

impl InstallContext {
    /// Create a new context rooted at the given cache directory.
    ///
    /// Acquired binaries and cloned repositories are stored under this path.
    pub fn new(cache_dir: PathBuf) -> Self {
        Self {
            cache_dir,
            cargo_bin: None,
            foreground: false,
        }
    }

    /// Run installers and the git probe in the caller's process group, so
    /// Ctrl-C and terminal prompts reach them. Dropping an acquisition then
    /// stops only the command itself, not what it started.
    pub fn in_foreground(mut self) -> Self {
        self.foreground = true;
        self
    }

    /// Override the cargo binary used for `cargo install` / `cargo binstall`.
    ///
    /// If not set, the plain `"cargo"` from `$PATH` is used.
    pub fn with_cargo_bin(mut self, path: PathBuf) -> Self {
        self.cargo_bin = Some(path);
        self
    }

    /// The root directory where cached artifacts are stored.
    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    /// Build a [`Command`](std::process::Command) for the configured cargo binary.
    pub fn cargo_command(&self) -> std::process::Command {
        match &self.cargo_bin {
            Some(path) => std::process::Command::new(path),
            None => std::process::Command::new("cargo"),
        }
    }
}

/// Controls how aggressively cached sources are updated.
///
/// Also the `update` a package manager is sent over the wire, spelled
/// `"none"`, `"check"` or `"fetch"`.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(feature = "clap", derive(clap::ValueEnum))]
pub enum UpdateLevel {
    /// Debounced: skip the API check if fetched recently.
    #[default]
    None,
    /// Always check freshness via API, but only download if stale.
    Check,
    /// Always re-download regardless of staleness.
    Fetch,
}

/// How to acquire bits onto disk.
///
/// `Source` describes acquisition only: cargo install, github clone. The
/// "what to run" lives separately on the installation as `executable` or
/// `script` (which resolve relative to the acquired source). An installation
/// can omit `Source` entirely — in that case `executable` / `script` are
/// taken as paths on disk and `install_commands` does any setup.
#[non_exhaustive]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "source", rename_all = "lowercase")]
pub enum Source {
    /// Install via `cargo install` or `cargo binstall`.
    Cargo(CargoSource),
    /// Clone from a GitHub repository.
    Github(GithubSource),
}

/// A binary obtained by `cargo install` (with optional binstall fast-path).
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CargoSource {
    /// The crate name (on crates.io, or as named in the git repo).
    #[serde(rename = "crate")]
    pub crate_name: String,
    /// Optional version (defaults to latest stable from crates.io; for git
    /// sources, used to derive a cache key).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Install from a git URL (`cargo install --git`) instead of crates.io.
    /// When set, the user must specify `executable` on the installation since
    /// crates.io is not consulted to discover binary names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git: Option<String>,
    /// Install into the user's global cargo location (`~/.cargo/bin`) instead
    /// of a symposium-managed cache. The default (`false`) uses
    /// `cargo install --root <symposium-cache>` so binaries don't pollute the
    /// global namespace; hook execution adds the cache `bin/` to `$PATH` so
    /// scripts can still invoke them by name.
    #[serde(default, skip_serializing_if = "is_false")]
    pub global: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl CargoSource {
    /// Create a source for the given crate name, defaulting to the latest
    /// stable version from crates.io.
    pub fn new(crate_name: impl Into<String>) -> Self {
        Self {
            crate_name: crate_name.into(),
            version: None,
            git: None,
            global: false,
        }
    }

    /// Pin to a specific version (e.g. `"1.2.3"`).
    pub fn with_version(mut self, version: impl Into<String>) -> Self {
        self.version = Some(version.into());
        self
    }

    /// Install from a git repository URL instead of crates.io.
    ///
    /// When set, an `executable` hint is required since crates.io is not
    /// consulted to discover binary names.
    pub fn with_git(mut self, git_url: impl Into<String>) -> Self {
        self.git = Some(git_url.into());
        self
    }
}

/// A directory of files acquired from a GitHub repository (or subtree).
/// The file to run inside the cloned tree is picked by `executable` /
/// `script` on the installation or hook.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GithubSource {
    /// The GitHub URL to clone.
    #[serde(alias = "git")]
    pub url: String,
}

impl GithubSource {
    /// Create a source for the given GitHub URL.
    pub fn new(url: impl Into<String>) -> Self {
        Self { url: url.into() }
    }
}

fn platform_binary_exe(binary_name: &str) -> String {
    if cfg!(windows) {
        format!("{}.exe", binary_name)
    } else {
        binary_name.to_string()
    }
}

/// Response from crates.io version endpoint
#[derive(Debug, Deserialize)]
struct CratesIoVersionResponse {
    version: CratesIoVersion,
}

#[derive(Debug, Deserialize)]
struct CratesIoVersion {
    bin_names: Vec<String>,
}

/// Response from crates.io crate endpoint (for getting latest version)
#[derive(Debug, Deserialize)]
struct CratesIoCrateResponse {
    #[serde(rename = "crate")]
    krate: CratesIoCrate,
}

#[derive(Debug, Deserialize)]
struct CratesIoCrate {
    max_stable_version: Option<String>,
    max_version: String,
}

/// Query crates.io for binary names of a crate
async fn query_crate_binaries(
    crate_name: &str,
    version: Option<&str>,
) -> Result<(String, Vec<String>)> {
    let client = reqwest::Client::builder()
        .user_agent("symposium (https://github.com/symposium-dev/symposium)")
        .build()?;

    // If no version specified, get the latest
    let version = match version {
        Some(v) => v.to_string(),
        None => {
            let url = format!("https://crates.io/api/v1/crates/{}", crate_name);
            let response = client
                .get(&url)
                .send()
                .await
                .with_context(|| format!("Failed to fetch crate info for {}", crate_name))?;

            if !response.status().is_success() {
                bail!("Crate '{}' not found on crates.io", crate_name);
            }

            let crate_info: CratesIoCrateResponse = response
                .json()
                .await
                .context("Failed to parse crates.io response")?;

            crate_info
                .krate
                .max_stable_version
                .unwrap_or(crate_info.krate.max_version)
        }
    };

    // Now get the version-specific info with bin_names
    let url = format!("https://crates.io/api/v1/crates/{}/{}", crate_name, version);
    let response = client.get(&url).send().await.with_context(|| {
        format!(
            "Failed to fetch version info for {}@{}",
            crate_name, version
        )
    })?;

    if !response.status().is_success() {
        bail!(
            "Version {} of crate '{}' not found on crates.io",
            version,
            crate_name
        );
    }

    let version_info: CratesIoVersionResponse = response
        .json()
        .await
        .context("Failed to parse crates.io version response")?;

    Ok((version, version_info.version.bin_names))
}

/// Why a cargo source was built from source rather than installed as a
/// prebuilt binary.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceBuild {
    /// `cargo-binstall` is not installed.
    BinstallMissing,
    /// `cargo binstall` found no prebuilt binary for this platform.
    NoPrebuiltBinary,
    /// `cargo binstall` failed for another reason, such as a network error.
    BinstallFailed,
}

const BINSTALL_NO_FALLBACK_EXIT_CODE: i32 = 94;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OtherReleases {
    Keep,
    Remove,
}

/// Install a crate using cargo binstall (fast) or cargo install (fallback).
///
/// `cache_dir` is `Some` for scoped installs (passed via `--root`) and `None`
/// for global installs (uses cargo's default location).
#[allow(clippy::too_many_arguments)]
async fn install_cargo_crate(
    ctx: &InstallContext,
    crate_name: &str,
    version: &str,
    binary_name: Option<String>,
    cache_dir: Option<PathBuf>,
    git: Option<String>,
    force: bool,
    other_releases: OtherReleases,
) -> Result<Option<SourceBuild>> {
    use std::fs;

    let cache_dir = cache_dir.as_deref();
    let crate_dir = crate_cache_dir(ctx, crate_name)?;
    let _lock = lock_install(&crate_dir).await?;

    let binary_path = match (cache_dir, binary_name.as_ref()) {
        (Some(dir), Some(bin)) => Some(dir.join("bin").join(platform_binary_exe(bin))),
        _ => None,
    };
    if !force && binary_path.as_ref().is_some_and(|bin| bin.exists()) {
        return Ok(None);
    }

    if let Some(cache_dir) = cache_dir {
        fs::create_dir_all(cache_dir)?;
    }

    // Empty version → just the crate name. Avoids `cargo install rtk@` which
    // cargo rejects.
    let crate_spec = if version.is_empty() {
        crate_name.to_string()
    } else {
        format!("{}@{}", crate_name, version)
    };
    let cache_dir_str = cache_dir.map(|p| p.to_str().unwrap().to_string());

    // Try cargo binstall first (faster, uses prebuilt binaries).
    tracing::info!("Attempting cargo binstall for {}", crate_spec);
    let mut binstall_args: Vec<&str> = vec![
        "binstall",
        "--no-confirm",
        "--disable-strategies",
        "compile",
    ];
    if force {
        binstall_args.push("--force");
    }
    if let Some(dir) = cache_dir_str.as_deref() {
        binstall_args.push("--root");
        binstall_args.push(dir);
    }
    if let Some(git) = &git {
        binstall_args.push("--git");
        binstall_args.push(git);
    }
    binstall_args.push(&crate_spec);
    let build_dir = cache_dir.unwrap_or(&crate_dir).join(BUILD_DIRNAME);
    let binstall_result = cargo_output(ctx, &binstall_args, &build_dir).await;

    let source_build = match binstall_result {
        Ok(output) if output.status.success() => {
            match complete_cargo_install(cache_dir, binary_name.as_deref(), other_releases) {
                Ok(()) => {
                    tracing::info!("Successfully installed {} via cargo binstall", crate_spec);
                    None
                }
                Err(error) => {
                    tracing::debug!(%error, "cargo binstall did not produce the expected binary");
                    Some(SourceBuild::NoPrebuiltBinary)
                }
            }
        }
        Ok(output) => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            tracing::debug!(
                "cargo binstall failed: {}{}",
                String::from_utf8_lossy(&output.stdout),
                stderr
            );
            if stderr.contains("no such command: `binstall`") {
                Some(SourceBuild::BinstallMissing)
            } else if output.status.code() == Some(BINSTALL_NO_FALLBACK_EXIT_CODE) {
                Some(SourceBuild::NoPrebuiltBinary)
            } else {
                Some(SourceBuild::BinstallFailed)
            }
        }
        Err(e) => {
            tracing::debug!("cargo binstall not available: {}", e);
            Some(SourceBuild::BinstallMissing)
        }
    };

    if source_build.is_some() {
        tracing::info!("Falling back to cargo install for {}", crate_spec);
        let mut args: Vec<&str> = vec!["install"];
        if force {
            args.push("--force");
        }
        if let Some(dir) = cache_dir_str.as_deref() {
            args.push("--root");
            args.push(dir);
        }
        if let Some(git) = &git {
            args.push("--git");
            args.push(git);
        }
        args.push(&crate_spec);
        let install_result = cargo_output(ctx, &args, &build_dir)
            .await
            .context("Failed to run cargo install")?;

        if !install_result.status.success() {
            let _ = fs::remove_dir_all(&build_dir);
            bail!(
                "cargo install failed for {}: {}",
                crate_spec,
                String::from_utf8_lossy(&install_result.stderr)
            );
        }

        if let Err(error) =
            complete_cargo_install(cache_dir, binary_name.as_deref(), other_releases)
        {
            let _ = fs::remove_dir_all(&build_dir);
            return Err(error);
        }

        tracing::info!("Successfully installed {} via cargo install", crate_spec);
    }

    let _ = fs::remove_dir_all(&build_dir);
    Ok(source_build)
}

async fn lock_install(crate_dir: &Path) -> Result<std::fs::File> {
    std::fs::create_dir_all(crate_dir)
        .with_context(|| format!("create {}", crate_dir.display()))?;
    let path = crate_dir.join(INSTALL_LOCK_FILENAME);
    let file = std::fs::File::options()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&path)
        .with_context(|| format!("open {}", path.display()))?;
    // Polled rather than `lock()`, so a dropped future (the hook deadline) stops the wait.
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) => tokio::time::sleep(INSTALL_LOCK_POLL).await,
            Err(std::fs::TryLockError::Error(e)) => {
                return Err(e).with_context(|| format!("lock {}", path.display()));
            }
        }
    }
}

/// Validate the replacement before discarding any older cached installation.
/// Global installs have no Symposium-owned versions to validate or remove.
fn complete_cargo_install(
    cache_dir: Option<&Path>,
    binary_name: Option<&str>,
    other_releases: OtherReleases,
) -> Result<()> {
    let Some(cache_dir) = cache_dir else {
        return Ok(());
    };
    let bin_dir = cache_dir.join("bin");
    match binary_name {
        Some(name) => {
            let executable = bin_dir.join(platform_binary_exe(name));
            if !executable.is_file() {
                bail!(
                    "installation did not produce expected executable {}",
                    executable.display()
                );
            }
        }
        None => {
            let mut found_binary = false;
            for entry in std::fs::read_dir(&bin_dir).with_context(|| {
                format!(
                    "could not inspect installed binaries in {}",
                    bin_dir.display()
                )
            })? {
                if entry?.path().is_file() {
                    found_binary = true;
                    break;
                }
            }
            if !found_binary {
                bail!(
                    "installation did not produce any binaries in {}",
                    bin_dir.display()
                );
            }
        }
    }
    // Cleanup is best-effort: an old version in use on Windows must not make
    // a successfully installed replacement appear to have failed.
    if other_releases == OtherReleases::Remove
        && let Err(error) = remove_older_cargo_versions(cache_dir)
    {
        tracing::warn!(%error, path = %cache_dir.parent().unwrap_or(cache_dir).display(), "could not list older cached cargo versions");
    }
    Ok(())
}

/// Only a release replaces the crate's other releases: a `git` source's install
/// is keyed by a hash, so two sources of one crate never remove each other's.
fn remove_older_cargo_versions(cache_dir: &Path) -> std::io::Result<()> {
    let (Some(parent), Some(name)) = (cache_dir.parent(), cache_dir.file_name()) else {
        return Ok(());
    };
    if !is_exact_version(&name.to_string_lossy()) {
        return Ok(());
    }
    remove_older_cargo_entries(cache_dir, std::fs::read_dir(parent)?);
    Ok(())
}

fn remove_older_cargo_entries(
    cache_dir: &Path,
    entries: impl IntoIterator<Item = std::io::Result<std::fs::DirEntry>>,
) {
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                tracing::warn!(%error, path = %cache_dir.parent().unwrap_or(cache_dir).display(), "could not read older cached cargo entry");
                continue;
            }
        };
        let path = entry.path();
        if path == cache_dir
            || !is_exact_version(&entry.file_name().to_string_lossy())
            || path.join(PINNED_RELEASE_FILENAME).exists()
        {
            continue;
        }
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => {
                if let Err(error) = std::fs::remove_dir_all(&path) {
                    tracing::warn!(%error, path = %path.display(), "could not remove older cached cargo version");
                }
            }
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(%error, path = %path.display(), "could not inspect older cached cargo version");
            }
        }
    }
}

async fn cargo_output(
    ctx: &InstallContext,
    args: &[&str],
    build_dir: &Path,
) -> std::io::Result<std::process::Output> {
    let mut command = ctx.cargo_command();
    command.args(args).env("CARGO_TARGET_DIR", build_dir);
    let temp_dir = build_dir.join("tmp");
    if std::fs::create_dir_all(&temp_dir).is_ok() {
        for variable in ["TMPDIR", "TMP", "TEMP"] {
            command.env(variable, &temp_dir);
        }
    }
    run(ctx, command).await
}

async fn run(
    ctx: &InstallContext,
    mut command: std::process::Command,
) -> std::io::Result<std::process::Output> {
    if !ctx.foreground {
        process_tree::own_group(&mut command);
    }
    process_tree::output(command).await
}

/// Whether `name` is a crate name: 1 to 64 ASCII letters, digits, `-` or `_`,
/// starting with a letter. A [`CargoSource`] whose `crate_name` is not one is
/// refused before any path is built from it.
pub fn is_crate_name(name: &str) -> bool {
    name.len() <= 64
        && name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn crate_cache_dir(ctx: &InstallContext, crate_name: &str) -> Result<PathBuf> {
    if !is_crate_name(crate_name) {
        bail!("{crate_name:?} is not a crate name");
    }
    Ok(ctx.cache_dir().join("binaries").join(crate_name))
}

/// Whether `version` is an exact semver version, such as `"1.2.3"`. A
/// [`CargoSource`] installed from crates.io is refused when its `version`, or
/// the version crates.io answers with, is not one, before any path is built
/// from it.
pub fn is_exact_version(version: &str) -> bool {
    semver::Version::parse(version).is_ok()
}

fn exact_version(version: &str) -> Result<&str> {
    if !is_exact_version(version) {
        bail!("{version:?} is not an exact version");
    }
    Ok(version)
}

fn get_binary_cache_dir(ctx: &InstallContext, krate: &str, version: &str) -> Result<PathBuf> {
    Ok(crate_cache_dir(ctx, krate)?.join(version))
}

/// Cache key for a git-sourced cargo install. The user-supplied `version` (or
/// the literal `"git"` if absent) folds in with the URL so re-installs are
/// triggered when either changes.
fn git_cache_version(git_url: &str, version: Option<&str>) -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    git_url.hash(&mut hasher);
    version.unwrap_or("git").hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// Outcome of acquiring a cargo source.
struct AcquiredCargo {
    /// Symposium-managed cache dir, or `None` for global installs (no --root).
    cache_dir: Option<PathBuf>,
    /// The resolved binary name, when known.
    resolved_executable: Option<String>,
    built_from_source: Option<SourceBuild>,
}

/// Acquire a cargo installation: install if missing.
///
/// Three branches, in priority order:
/// - `global = true`: skip crates.io, install with no `--root` (binary lands
///   in the user's `$CARGO_HOME/bin`). Validation guarantees the caller has
///   set `executable`, so no inference needed. `cache_dir = None` is the
///   signal that the source is unmanaged.
/// - `git` source: skip crates.io, install with `--root <cache>` and
///   `--git <url>`. Validation guarantees `executable`.
/// - Plain crates.io: query for version + bin_names, unless the source gives
///   both a version and an executable; auto-infer the binary when the crate
///   has exactly one.
async fn acquire_cargo(
    ctx: &InstallContext,
    cargo: &CargoSource,
    executable_hint: Option<&str>,
    update: UpdateLevel,
) -> Result<AcquiredCargo> {
    let crate_dir = crate_cache_dir(ctx, &cargo.crate_name)?;
    if cargo.global {
        // Validation requires `executable` for global cargo.
        let resolved = executable_hint
            .expect("validate_installation enforces `executable` for cargo + global")
            .to_string();
        let built_from_source = install_cargo_crate(
            ctx,
            &cargo.crate_name,
            cargo.version.as_deref().unwrap_or(""),
            Some(resolved.clone()),
            None,
            cargo.git.clone(),
            false,
            OtherReleases::Remove,
        )
        .await?;
        return Ok(AcquiredCargo {
            cache_dir: None,
            resolved_executable: Some(resolved),
            built_from_source,
        });
    }

    if let Some(git_url) = cargo.git.as_deref() {
        let resolved = match executable_hint {
            Some(name) => name.to_string(),
            None => bail!(
                "cargo source for crate `{}` with `git` requires `executable` to be set \
                 (crates.io is not consulted, so the binary name is unknown)",
                cargo.crate_name
            ),
        };
        let cache_version = git_cache_version(git_url, cargo.version.as_deref());
        let cache_dir = crate_dir.join(&cache_version);
        let probe = cache_dir.join("bin").join(platform_binary_exe(&resolved));
        let sha_file = cache_dir.join(COMMIT_SHA_FILENAME);

        // The cache key folds in only the URL + user version, not the resolved
        // commit, so a moved branch never invalidates it on its own. Under
        // `Check`/`Fetch` we resolve the remote `HEAD` with a cheap `git
        // ls-remote` and reinstall only when it differs from the commit we last
        // installed; under `None` we never touch the network.
        let remote_sha = if matches!(update, UpdateLevel::Check | UpdateLevel::Fetch) {
            remote_git_head_sha(ctx, git_url).await
        } else {
            None
        };
        let stored_sha = std::fs::read_to_string(&sha_file)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let sha_changed = match (&remote_sha, &stored_sha) {
            (Some(remote), Some(stored)) => remote != stored,
            // Remote resolved but nothing recorded yet → (re)install to capture it.
            (Some(_), None) => true,
            // Couldn't resolve the remote → don't reinstall on SHA grounds.
            (None, _) => false,
        };

        let mut built_from_source = None;
        if !probe.exists() || matches!(update, UpdateLevel::Fetch) || sha_changed {
            // `--force` only needed to overwrite an existing install.
            let overwrite = probe.exists();
            built_from_source = install_cargo_crate(
                ctx,
                &cargo.crate_name,
                cargo.version.as_deref().unwrap_or(""),
                Some(resolved.clone()),
                Some(cache_dir.clone()),
                Some(git_url.to_string()),
                overwrite,
                OtherReleases::Remove,
            )
            .await?;
            // Record the commit we just installed so the next check can compare.
            let installed_sha = match remote_sha {
                Some(sha) => Some(sha),
                None => remote_git_head_sha(ctx, git_url).await,
            };
            if let Some(sha) = installed_sha {
                let _ = std::fs::write(&sha_file, sha);
            }
        }
        return Ok(AcquiredCargo {
            cache_dir: Some(cache_dir),
            resolved_executable: Some(resolved),
            built_from_source,
        });
    }

    // Plain crates.io. Under `None` a cached source is served without a
    // crates.io query: the release it pins, or with no pin the version last
    // recorded for it. Otherwise the version is resolved, with a query unless
    // the source gives both a version and an executable, and installed when
    // that release is not cached or the level is `Fetch`. With no pin the
    // pointer is then refreshed.
    let pinned = cargo.version.as_deref().map(exact_version).transpose()?;
    let pointer = crate_dir.join(CURRENT_VERSION_FILENAME);
    if matches!(update, UpdateLevel::None)
        && let Some((cache_dir, resolved)) =
            cached_crates_io_release(&crate_dir, pinned, executable_hint)
    {
        if pinned.is_some() {
            keep_pinned_release(&cache_dir);
        }
        return Ok(AcquiredCargo {
            cache_dir: Some(cache_dir),
            resolved_executable: resolved,
            built_from_source: None,
        });
    }

    let (version, bin_names) = match (pinned, executable_hint) {
        (Some(version), Some(_)) => (version.to_string(), Vec::new()),
        _ => query_crate_binaries(&cargo.crate_name, pinned).await?,
    };

    let resolved = match executable_hint {
        Some(name) => Some(name.to_string()),
        None => match bin_names.as_slice() {
            [] => None,
            [single] => Some(single.clone()),
            multiple => bail!(
                "crate '{}' has multiple binaries {:?}, set `executable` to pick one",
                cargo.crate_name,
                multiple
            ),
        },
    };

    let cache_dir = crate_dir.join(exact_version(&version)?);
    let probe_path = resolved
        .as_ref()
        .map(|n| cache_dir.join("bin").join(platform_binary_exe(n)));

    // The cache dir is keyed on the resolved version, so a newer published
    // version installs into a fresh dir on its own. Only `Fetch` forces a
    // reinstall of the same version.
    let force = matches!(update, UpdateLevel::Fetch);
    let already = probe_path.as_ref().is_some_and(|p| p.exists());
    let other_releases = match pinned {
        Some(_) => OtherReleases::Keep,
        None => OtherReleases::Remove,
    };
    let mut built_from_source = None;
    if !already || force {
        built_from_source = install_cargo_crate(
            ctx,
            &cargo.crate_name,
            &version,
            resolved.clone(),
            Some(cache_dir.clone()),
            None,
            force,
            other_releases,
        )
        .await?;
    }

    if pinned.is_some() {
        keep_pinned_release(&cache_dir);
    }
    // Record the resolved version so future `None` acquires can skip the query.
    if pinned.is_none()
        && let Err(e) =
            std::fs::create_dir_all(&crate_dir).and_then(|()| std::fs::write(&pointer, &version))
    {
        tracing::debug!(error = %e, "failed to record current cargo version pointer");
    }

    Ok(AcquiredCargo {
        cache_dir: Some(cache_dir),
        resolved_executable: resolved,
        built_from_source,
    })
}

fn keep_pinned_release(release_dir: &Path) {
    let marker = release_dir.join(PINNED_RELEASE_FILENAME);
    if !marker.exists()
        && let Err(error) = std::fs::write(&marker, "")
    {
        tracing::debug!(%error, path = %marker.display(), "could not mark a pinned cargo release");
    }
}

/// Resolve a cargo binary cache from the recorded `current` version pointer,
/// without consulting crates.io. Returns the version's cache dir and the binary
/// name to run, or `None` when there's no usable cached version (so the caller
/// falls back to a registry query).
fn cached_cargo_version(
    registry_dir: &Path,
    pointer: &Path,
    executable_hint: Option<&str>,
) -> Option<(PathBuf, Option<String>)> {
    let version = std::fs::read_to_string(pointer).ok()?;
    cached_release(registry_dir, version.trim(), executable_hint)
}

fn cached_crates_io_release(
    registry_dir: &Path,
    pinned: Option<&str>,
    executable_hint: Option<&str>,
) -> Option<(PathBuf, Option<String>)> {
    match pinned {
        Some(version) => cached_release(registry_dir, version, executable_hint),
        None => cached_cargo_version(
            registry_dir,
            &registry_dir.join(CURRENT_VERSION_FILENAME),
            executable_hint,
        ),
    }
}

fn cached_release(
    registry_dir: &Path,
    version: &str,
    executable_hint: Option<&str>,
) -> Option<(PathBuf, Option<String>)> {
    let cache_dir = registry_dir.join(exact_version(version).ok()?);
    let bin_dir = cache_dir.join("bin");
    let resolved = match executable_hint {
        Some(name) => {
            if !bin_dir.join(platform_binary_exe(name)).exists() {
                return None;
            }
            Some(name.to_string())
        }
        // No hint: only safe to serve from cache when there's exactly one binary.
        None => Some(single_cached_binary(&bin_dir)?),
    };
    Some((cache_dir, resolved))
}

/// The sole binary name (platform extension stripped) in `bin_dir`, or `None`
/// when there are zero or several — in which case the caller re-queries to
/// disambiguate.
fn single_cached_binary(bin_dir: &Path) -> Option<String> {
    let mut found: Option<String> = None;
    for entry in std::fs::read_dir(bin_dir).ok()?.flatten() {
        if !entry.path().is_file() {
            continue;
        }
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if found.is_some() {
            return None;
        }
        let name = name
            .strip_suffix(".exe")
            .map(str::to_string)
            .unwrap_or(name);
        found = Some(name);
    }
    found
}

/// Resolve the remote default-branch (`HEAD`) commit of a git URL via `git
/// ls-remote` — cheap, no clone. `None` on any failure, leaving the caller to
/// fall back to a force reinstall.
async fn remote_git_head_sha(ctx: &InstallContext, url: &str) -> Option<String> {
    let mut command = std::process::Command::new("git");
    command
        .args(["ls-remote", url, "HEAD"])
        .env("GIT_TERMINAL_PROMPT", "0");
    let output = run(ctx, command).await.ok()?;
    if !output.status.success() {
        return None;
    }
    parse_ls_remote_sha(&String::from_utf8_lossy(&output.stdout))
}

/// Parse the commit SHA from `git ls-remote <url> HEAD` output, whose first
/// field is the hash (`<sha>\tHEAD`).
fn parse_ls_remote_sha(output: &str) -> Option<String> {
    let sha = output.split_whitespace().next()?;
    (sha.len() >= 7 && sha.chars().all(|c| c.is_ascii_hexdigit())).then(|| sha.to_string())
}

/// Acquire a github source: returns the cache directory containing the repo
/// (or its requested subtree).
async fn acquire_github(
    ctx: &InstallContext,
    git: &GithubSource,
    update: UpdateLevel,
) -> Result<PathBuf> {
    let cache_mgr = crate::git::GitCacheManager::new(ctx, "plugins");
    cache_mgr.fetch_url(&git.url, update).await
}

/// Intermediate result of acquiring a `Source`: where the bits landed and
/// the layout-specific hooks needed to turn an `executable` / `script` name
/// into a concrete path. Consumed by `hook::acquire_installation`, which
/// wraps this together with the installation's name, `install_commands`,
/// and (for no-source installs) absolute path defaults to produce the
/// fully-resolved `AcquiredInstallation`.
pub struct AcquiredSource {
    /// Where bits landed. `None` for global cargo (binary is in
    /// `~/.cargo/bin`, which we don't manage).
    pub base: Option<PathBuf>,
    /// For cargo, the binary name that was installed. Used as the fallback
    /// when neither the installation nor the hook supplies an explicit
    /// `executable`. `None` for github (which has no notion of "default
    /// binary").
    pub resolved_executable: Option<String>,
    /// Layout discriminator — cargo binaries live under `<base>/bin/`,
    /// github paths live under `<base>/` directly.
    pub kind: AcquiredKind,
    /// Why this acquisition built a cargo source from source, when it did.
    pub built_from_source: Option<SourceBuild>,
}

/// How an [`AcquiredSource`] was obtained.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcquiredKind {
    /// Installed via `cargo install` / `cargo binstall`.
    Cargo,
    /// Cloned from a GitHub repository.
    Github,
}

impl AcquiredSource {
    /// Path to the executable, using `resolved_executable` as the name.
    /// Use [`Self::executable_named`] to specify the executable name from the outside.
    ///
    /// Returns `None` if no executable name was resolved (e.g., a GitHub
    /// source with no hint).
    pub fn executable(&self) -> Option<PathBuf> {
        let name = self.resolved_executable.as_deref()?;
        Some(self.executable_named(name))
    }

    /// Path of an `executable` declared on installation/hook.
    pub fn executable_named(&self, name: &str) -> PathBuf {
        let base = self
            .base
            .as_ref()
            .expect("resolve_executable called on unmanaged source");

        match self.kind {
            AcquiredKind::Cargo => base.join("bin").join(platform_binary_exe(name)),
            AcquiredKind::Github => base.join(name.trim_start_matches("./")),
        }
    }

    /// Path of a `script` declared on installation/hook.
    pub fn script_named(&self, name: &str) -> PathBuf {
        let base = self
            .base
            .as_ref()
            .expect("resolve_executable called on unmanaged source");

        match self.kind {
            AcquiredKind::Cargo => base.join("bin").join(name.trim_start_matches("./")),
            AcquiredKind::Github => base.join(name.trim_start_matches("./")),
        }
    }
}

/// Acquire a source, downloading / installing as needed.
///
/// `executable_hint` is only used for cargo (to pick which binary to install
/// for multi-binary crates, or as the binary name when using a git source).
///
/// `update` controls freshness: `None` serves the cache (git checks debounced),
/// while `Check`/`Fetch` force a re-pull. It's the lever that lets `SessionStart`
/// refresh a `cargo + git` binary whose branch moved (the version-keyed cache
/// otherwise never re-installs on its own).
pub async fn acquire_source(
    ctx: &InstallContext,
    source: &Source,
    executable_hint: Option<&str>,
    update: UpdateLevel,
) -> Result<AcquiredSource> {
    match source {
        Source::Cargo(c) => {
            let acquired = acquire_cargo(ctx, c, executable_hint, update).await?;
            Ok(AcquiredSource {
                base: acquired.cache_dir,
                resolved_executable: acquired.resolved_executable,
                kind: AcquiredKind::Cargo,
                built_from_source: acquired.built_from_source,
            })
        }
        Source::Github(g) => Ok(AcquiredSource {
            base: Some(acquire_github(ctx, g, update).await?),
            resolved_executable: None,
            kind: AcquiredKind::Github,
            built_from_source: None,
        }),
    }
}

/// Refresh an already-acquired source in place, leaving an un-acquired source
/// untouched. Unlike [`acquire_source`], this never installs a missing source:
/// it only *updates* what is already cached (with `UpdateLevel::Check`).
/// Returns `true` when a refresh ran.
///
/// This is for the once-per-session `SessionStart` warm-up, which should keep
/// already-installed tools current but must not eagerly install a tool a hook
/// may never use.
pub async fn refresh_source_if_present(
    ctx: &InstallContext,
    source: &Source,
    executable_hint: Option<&str>,
) -> Result<bool> {
    if !source_is_cached(ctx, source, executable_hint) {
        return Ok(false);
    }
    acquire_source(ctx, source, executable_hint, UpdateLevel::Check).await?;
    Ok(true)
}

/// Whether a source's bits are already on disk, computed from cache paths
/// without acquiring anything. Drives [`refresh_source_if_present`].
fn source_is_cached(ctx: &InstallContext, source: &Source, executable_hint: Option<&str>) -> bool {
    match source {
        // Global cargo lives in the user's `~/.cargo/bin`, outside our cache;
        // we don't manage it, so the prewarm leaves it alone.
        Source::Cargo(c) if c.global => false,
        Source::Cargo(c) => match c.git.as_deref() {
            Some(git_url) => {
                let Some(exe) = executable_hint else {
                    return false;
                };
                let cache_version = git_cache_version(git_url, c.version.as_deref());
                let Ok(cache_dir) = get_binary_cache_dir(ctx, &c.crate_name, &cache_version) else {
                    return false;
                };
                cache_dir
                    .join("bin")
                    .join(platform_binary_exe(exe))
                    .exists()
            }
            None => {
                let Ok(registry_dir) = crate_cache_dir(ctx, &c.crate_name) else {
                    return false;
                };
                cached_crates_io_release(&registry_dir, c.version.as_deref(), executable_hint)
                    .is_some()
            }
        },
        Source::Github(g) => crate::git::GitCacheManager::new(ctx, "plugins")
            .cache_path_for_url(&g.url)
            .is_some_and(|p| p.exists()),
    }
}

/// Whether `source` is not installed yet: not in this cache, or for a
/// `global` cargo source, whose binary lands outside it, not on `$PATH`.
pub fn source_is_missing(
    ctx: &InstallContext,
    source: &Source,
    executable_hint: Option<&str>,
) -> bool {
    match source {
        Source::Cargo(cargo) if cargo.global => !executable_hint.is_some_and(on_path),
        _ => !source_is_cached(ctx, source, executable_hint),
    }
}

/// A `global` cargo source whose executable is already on `$PATH`, as the
/// source it would acquire, without running cargo. `None` for any other source.
pub fn global_on_path(source: &Source, executable_hint: Option<&str>) -> Option<AcquiredSource> {
    let Source::Cargo(cargo) = source else {
        return None;
    };
    let executable = executable_hint.filter(|name| cargo.global && on_path(name))?;
    Some(AcquiredSource {
        base: None,
        resolved_executable: Some(executable.to_string()),
        kind: AcquiredKind::Cargo,
        built_from_source: None,
    })
}

/// What acquiring `source` would serve from disk, without running anything or
/// touching the network: the cached copy, or for a `global` cargo source the
/// executable on `$PATH`. `None` when it is not there.
pub fn cached_source(
    ctx: &InstallContext,
    source: &Source,
    executable_hint: Option<&str>,
) -> Option<AcquiredSource> {
    match source {
        Source::Cargo(cargo) if cargo.global => global_on_path(source, executable_hint),
        Source::Cargo(cargo) => {
            let (cache_dir, resolved_executable) = match cargo.git.as_deref() {
                Some(git_url) => {
                    let executable = executable_hint?;
                    let cache_version = git_cache_version(git_url, cargo.version.as_deref());
                    let cache_dir =
                        get_binary_cache_dir(ctx, &cargo.crate_name, &cache_version).ok()?;
                    if !cache_dir
                        .join("bin")
                        .join(platform_binary_exe(executable))
                        .exists()
                    {
                        return None;
                    }
                    (cache_dir, Some(executable.to_string()))
                }
                None => {
                    let registry_dir = crate_cache_dir(ctx, &cargo.crate_name).ok()?;
                    cached_crates_io_release(
                        &registry_dir,
                        cargo.version.as_deref(),
                        executable_hint,
                    )?
                }
            };
            Some(AcquiredSource {
                base: Some(cache_dir),
                resolved_executable,
                kind: AcquiredKind::Cargo,
                built_from_source: None,
            })
        }
        Source::Github(github) => {
            let dir = crate::git::GitCacheManager::new(ctx, "plugins")
                .cache_path_for_url(&github.url)
                .filter(|dir| dir.exists())?;
            Some(AcquiredSource {
                base: Some(dir),
                resolved_executable: None,
                kind: AcquiredKind::Github,
                built_from_source: None,
            })
        }
    }
}

fn on_path(executable: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|paths| on_path_in(&paths, executable))
}

fn on_path_in(paths: &std::ffi::OsStr, executable: &str) -> bool {
    let name = path_binary_name(executable);
    std::env::split_paths(paths).any(|dir| is_executable_file(&dir.join(&name)))
}

fn path_binary_name(executable: &str) -> String {
    if cfg!(windows) && !executable.to_ascii_lowercase().ends_with(".exe") {
        format!("{executable}.exe")
    } else {
        executable.to_string()
    }
}

#[cfg(unix)]
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable_file(path: &Path) -> bool {
    path.is_file()
}

/// What the cached copy of `source` currently is, for telling a later
/// replacement of it apart: the installed binary and its modification time for
/// cargo, the cached commit for GitHub. `None` when the source is not cached or
/// lives outside the cache (`global` cargo). Reads the disk only.
pub fn installed_identity(
    ctx: &InstallContext,
    source: &Source,
    executable_hint: Option<&str>,
) -> Option<String> {
    match source {
        Source::Cargo(cargo) if cargo.global => None,
        Source::Cargo(cargo) => {
            let binary = match cargo.git.as_deref() {
                Some(git_url) => {
                    let cache_version = git_cache_version(git_url, cargo.version.as_deref());
                    get_binary_cache_dir(ctx, &cargo.crate_name, &cache_version)
                        .ok()?
                        .join("bin")
                        .join(platform_binary_exe(executable_hint?))
                }
                None => {
                    let registry_dir = crate_cache_dir(ctx, &cargo.crate_name).ok()?;
                    let (cache_dir, resolved) = cached_crates_io_release(
                        &registry_dir,
                        cargo.version.as_deref(),
                        executable_hint,
                    )?;
                    cache_dir.join("bin").join(platform_binary_exe(&resolved?))
                }
            };
            let modified = std::fs::metadata(&binary).ok()?.modified().ok()?;
            let since = modified.duration_since(std::time::UNIX_EPOCH).ok()?;
            Some(format!("{}\n{}", binary.display(), since.as_nanos()))
        }
        Source::Github(github) => {
            let manager = crate::git::GitCacheManager::new(ctx, "plugins");
            let dir = manager.cache_path_for_url(&github.url)?;
            let meta = manager.read_meta_for(&dir)?;
            Some(format!("{}\n{}", dir.display(), meta.commit_sha))
        }
    }
}

/// Whether acquiring `source` failed within the last day and it is still not
/// in the cache. Reads the disk only.
pub fn failure_recorded(
    ctx: &InstallContext,
    source: &Source,
    executable_hint: Option<&str>,
) -> bool {
    let Some(record) = failure_record(ctx, source, executable_hint) else {
        return false;
    };
    let recent = std::fs::metadata(&record)
        .and_then(|metadata| metadata.modified())
        .is_ok_and(|written| written.elapsed().is_ok_and(|age| age < FAILURE_LIFETIME));
    recent
        && std::fs::read_to_string(record)
            .is_ok_and(|recorded| recorded == failure_key(source, executable_hint))
        && !source_is_cached(ctx, source, executable_hint)
}

/// Records that acquiring `source` for `executable_hint` failed, beside the
/// source's cache directory. Each source and executable keeps its own record.
pub fn record_failure(ctx: &InstallContext, source: &Source, executable_hint: Option<&str>) {
    let Some(record) = failure_record(ctx, source, executable_hint) else {
        return;
    };
    let written = record
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&record, failure_key(source, executable_hint)));
    if let Err(e) = written {
        tracing::debug!(error = %e, "failed to record a failed acquisition");
    }
}

/// Drops the record [`record_failure`] left for `source` and `executable_hint`.
pub fn clear_failure(ctx: &InstallContext, source: &Source, executable_hint: Option<&str>) {
    if let Some(record) = failure_record(ctx, source, executable_hint) {
        let _ = std::fs::remove_file(record);
    }
}

fn failure_record(
    ctx: &InstallContext,
    source: &Source,
    executable_hint: Option<&str>,
) -> Option<PathBuf> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let cache_dir = match source {
        Source::Cargo(cargo) if cargo.global => return None,
        Source::Cargo(cargo) => crate_cache_dir(ctx, &cargo.crate_name).ok()?,
        Source::Github(github) => {
            crate::git::GitCacheManager::new(ctx, "plugins").cache_path_for_url(&github.url)?
        }
    };
    let mut hasher = DefaultHasher::new();
    failure_key(source, executable_hint).hash(&mut hasher);
    let mut name = cache_dir.file_name()?.to_os_string();
    name.push(format!(".{:016x}{FAILURE_SUFFIX}", hasher.finish()));
    Some(cache_dir.with_file_name(name))
}

fn failure_key(source: &Source, executable_hint: Option<&str>) -> String {
    let source = serde_json::to_string(source).unwrap_or_default();
    format!("{source}\n{}", executable_hint.unwrap_or_default())
}

/// What an installation resolves to once acquired.
#[derive(Debug)]
pub enum Runnable {
    /// Run as a binary: `path args...`.
    Exec(PathBuf),
    /// Run as a shell script: `sh path args...`.
    Script(PathBuf),
}

impl Runnable {
    /// Spawn this runnable with the given arguments, wait for it to finish,
    /// and return the captured output.
    pub fn spawn(
        &self,
        args: &[impl AsRef<std::ffi::OsStr>],
    ) -> std::io::Result<std::process::Output> {
        use std::process::Command;
        match self {
            Runnable::Exec(path) => Command::new(path).args(args).output(),
            Runnable::Script(path) => Command::new("sh").arg(path).args(args).output(),
        }
    }
}

/// Ensure a path is executable on Unix. No-op on other platforms.
pub fn make_executable(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;
        if path.exists() {
            let mut perms = fs::metadata(path)?.permissions();
            perms.set_mode(0o755);
            fs::set_permissions(path, perms)?;
        }
    }
    let _ = path;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    mod cache_replacement;

    #[test]
    fn parse_ls_remote_typical() {
        let out = "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678\tHEAD\n";
        assert_eq!(
            parse_ls_remote_sha(out).as_deref(),
            Some("a1b2c3d4e5f60718293a4b5c6d7e8f9012345678")
        );
    }

    #[test]
    fn parse_ls_remote_takes_first_field() {
        // ls-remote separates the sha from the ref with a tab.
        let out = "deadbeefcafe1234\trefs/heads/main\n";
        assert_eq!(
            parse_ls_remote_sha(out).as_deref(),
            Some("deadbeefcafe1234")
        );
    }

    #[test]
    fn parse_ls_remote_rejects_empty_and_nonhex() {
        assert_eq!(parse_ls_remote_sha(""), None);
        assert_eq!(parse_ls_remote_sha("not-a-sha\tHEAD"), None);
        // Too short to be a real object id.
        assert_eq!(parse_ls_remote_sha("abc\tHEAD"), None);
    }

    fn write_cached_binary(registry_dir: &Path, version: &str, bin: &str) {
        let bin_dir = registry_dir.join(version).join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        std::fs::write(bin_dir.join(platform_binary_exe(bin)), b"").unwrap();
    }

    #[test]
    fn cached_cargo_version_serves_pointer_with_hint() {
        let tmp = tempfile::tempdir().unwrap();
        let registry_dir = tmp.path().join("ripgrep");
        write_cached_binary(&registry_dir, "14.1.0", "rg");
        let pointer = registry_dir.join(CURRENT_VERSION_FILENAME);
        std::fs::write(&pointer, "14.1.0").unwrap();

        let (cache_dir, resolved) =
            cached_cargo_version(&registry_dir, &pointer, Some("rg")).unwrap();
        assert_eq!(cache_dir, registry_dir.join("14.1.0"));
        assert_eq!(resolved.as_deref(), Some("rg"));
    }

    #[test]
    fn cached_cargo_version_infers_single_binary_without_hint() {
        let tmp = tempfile::tempdir().unwrap();
        let registry_dir = tmp.path().join("ripgrep");
        write_cached_binary(&registry_dir, "14.1.0", "rg");
        let pointer = registry_dir.join(CURRENT_VERSION_FILENAME);
        std::fs::write(&pointer, "14.1.0\n").unwrap();

        let (_, resolved) = cached_cargo_version(&registry_dir, &pointer, None).unwrap();
        assert_eq!(resolved.as_deref(), Some("rg"));
    }

    #[test]
    fn cached_cargo_version_none_without_pointer() {
        let tmp = tempfile::tempdir().unwrap();
        let registry_dir = tmp.path().join("ripgrep");
        write_cached_binary(&registry_dir, "14.1.0", "rg");
        let pointer = registry_dir.join(CURRENT_VERSION_FILENAME);
        // No pointer written → must fall back to a query.
        assert!(cached_cargo_version(&registry_dir, &pointer, Some("rg")).is_none());
    }

    #[test]
    fn cached_cargo_version_none_when_binary_missing() {
        let tmp = tempfile::tempdir().unwrap();
        let registry_dir = tmp.path().join("ripgrep");
        write_cached_binary(&registry_dir, "14.1.0", "rg");
        let pointer = registry_dir.join(CURRENT_VERSION_FILENAME);
        std::fs::write(&pointer, "14.1.0").unwrap();

        // Pointer is valid but the requested binary isn't there.
        assert!(cached_cargo_version(&registry_dir, &pointer, Some("other")).is_none());
    }

    #[test]
    fn cached_cargo_version_ambiguous_without_hint_is_none() {
        let tmp = tempfile::tempdir().unwrap();
        let registry_dir = tmp.path().join("multi");
        write_cached_binary(&registry_dir, "1.0.0", "a");
        write_cached_binary(&registry_dir, "1.0.0", "b");
        let pointer = registry_dir.join(CURRENT_VERSION_FILENAME);
        std::fs::write(&pointer, "1.0.0").unwrap();

        // Two binaries and no hint → can't disambiguate from cache.
        assert!(cached_cargo_version(&registry_dir, &pointer, None).is_none());
    }

    #[test]
    fn source_is_cached_crates_io_present_and_absent() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = InstallContext::new(tmp.path().to_path_buf());
        let src = Source::Cargo(CargoSource::new("ripgrep"));

        // Absent → false: the prewarm must not eagerly install.
        assert!(!source_is_cached(&ctx, &src, Some("rg")));

        let registry_dir = ctx.cache_dir().join("binaries").join("ripgrep");
        write_cached_binary(&registry_dir, "14.1.0", "rg");
        std::fs::write(registry_dir.join(CURRENT_VERSION_FILENAME), "14.1.0").unwrap();
        assert!(source_is_cached(&ctx, &src, Some("rg")));
    }

    #[test]
    fn source_is_cached_ignores_a_pointer_that_is_not_an_exact_version() {
        let root = tempfile::tempdir().unwrap();
        let ctx = InstallContext::new(root.path().join("cache"));
        let registry_dir = ctx.cache_dir().join("binaries").join("tool");
        std::fs::create_dir_all(&registry_dir).unwrap();
        write_cached_binary(root.path(), "outside", "tool");
        std::fs::write(
            registry_dir.join(CURRENT_VERSION_FILENAME),
            "../../../outside",
        )
        .unwrap();

        let source = Source::Cargo(CargoSource::new("tool"));
        assert!(!source_is_cached(&ctx, &source, Some("tool")));
        assert!(!source_is_cached(&ctx, &source, None));
    }

    #[test]
    fn cargo_source_pinned_to_a_release_that_is_not_cached_is_missing_whatever_is_current() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = InstallContext::new(tmp.path().to_path_buf());
        let registry_dir = ctx.cache_dir().join("binaries").join("ripgrep");
        write_cached_binary(&registry_dir, "1.0.0", "rg");
        std::fs::write(registry_dir.join(CURRENT_VERSION_FILENAME), "1.0.0").unwrap();
        let pinned = Source::Cargo(CargoSource::new("ripgrep").with_version("2.0.0"));

        for executable in [Some("rg"), None] {
            assert!(!source_is_cached(&ctx, &pinned, executable));
            assert!(source_is_missing(&ctx, &pinned, executable));
            assert!(cached_source(&ctx, &pinned, executable).is_none());
            assert!(installed_identity(&ctx, &pinned, executable).is_none());
        }
    }

    #[tokio::test]
    async fn cargo_source_is_served_from_its_pinned_release_or_else_the_current_one() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = InstallContext::new(tmp.path().to_path_buf());
        let registry_dir = ctx.cache_dir().join("binaries").join("ripgrep");
        write_cached_binary(&registry_dir, "1.0.0", "rg");
        write_cached_binary(&registry_dir, "2.0.0", "rg");
        std::fs::write(registry_dir.join(CURRENT_VERSION_FILENAME), "1.0.0").unwrap();
        let pinned = Source::Cargo(CargoSource::new("ripgrep").with_version("2.0.0"));
        let unpinned = Source::Cargo(CargoSource::new("ripgrep"));
        let pinned_release = registry_dir.join("2.0.0");
        let pinned_binary = pinned_release.join("bin").join(platform_binary_exe("rg"));

        assert!(source_is_cached(&ctx, &pinned, Some("rg")));
        let cached = cached_source(&ctx, &pinned, Some("rg")).unwrap();
        assert_eq!(cached.base.as_ref(), Some(&pinned_release));
        let acquired = acquire_source(&ctx, &pinned, Some("rg"), UpdateLevel::None)
            .await
            .unwrap();
        assert_eq!(acquired.executable().as_ref(), Some(&pinned_binary));
        let identity = installed_identity(&ctx, &pinned, Some("rg")).unwrap();
        assert!(
            identity.starts_with(&pinned_binary.display().to_string()),
            "{identity}"
        );

        let current_release = registry_dir.join("1.0.0");
        let cached = cached_source(&ctx, &unpinned, Some("rg")).unwrap();
        assert_eq!(cached.base.as_ref(), Some(&current_release));
        let acquired = acquire_source(&ctx, &unpinned, Some("rg"), UpdateLevel::None)
            .await
            .unwrap();
        assert_eq!(acquired.base.as_ref(), Some(&current_release));
    }

    #[test]
    fn pinned_cargo_source_is_served_without_a_current_pointer() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = InstallContext::new(tmp.path().to_path_buf());
        let registry_dir = ctx.cache_dir().join("binaries").join("ripgrep");
        write_cached_binary(&registry_dir, "2.0.0", "rg");
        let pinned = Source::Cargo(CargoSource::new("ripgrep").with_version("2.0.0"));

        for executable in [Some("rg"), None] {
            assert!(source_is_cached(&ctx, &pinned, executable));
            let cached = cached_source(&ctx, &pinned, executable).unwrap();
            assert_eq!(cached.base, Some(registry_dir.join("2.0.0")));
            assert_eq!(cached.resolved_executable.as_deref(), Some("rg"));
        }
        assert!(!source_is_cached(
            &ctx,
            &Source::Cargo(CargoSource::new("ripgrep")),
            Some("rg")
        ));
    }

    #[tokio::test]
    async fn checking_a_pinned_cargo_source_leaves_the_current_pointer_as_it_was() {
        for current in [Some("1.0.0"), None] {
            let tmp = tempfile::tempdir().unwrap();
            let ctx = InstallContext::new(tmp.path().to_path_buf());
            let registry_dir = ctx.cache_dir().join("binaries").join("ripgrep");
            write_cached_binary(&registry_dir, "2.0.0", "rg");
            let pointer = registry_dir.join(CURRENT_VERSION_FILENAME);
            if let Some(version) = current {
                std::fs::write(&pointer, version).unwrap();
            }
            let pinned = Source::Cargo(CargoSource::new("ripgrep").with_version("2.0.0"));

            let acquired = acquire_source(&ctx, &pinned, Some("rg"), UpdateLevel::Check)
                .await
                .unwrap();

            assert_eq!(acquired.base, Some(registry_dir.join("2.0.0")));
            assert_eq!(std::fs::read_to_string(&pointer).ok().as_deref(), current);
        }
    }

    #[test]
    fn on_path_finds_only_executable_files() {
        let tmp = tempfile::tempdir().unwrap();
        let tool = tmp.path().join(path_binary_name("tool"));
        std::fs::write(&tool, "").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert!(!on_path_in(tmp.path().as_os_str(), "tool"));
            std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert!(on_path_in(tmp.path().as_os_str(), "tool"));
        assert!(!on_path_in(tmp.path().as_os_str(), "other"));
        std::fs::create_dir(tmp.path().join(path_binary_name("dir"))).unwrap();
        assert!(!on_path_in(tmp.path().as_os_str(), "dir"));
    }

    #[test]
    fn on_path_takes_an_executable_named_with_its_extension() {
        let tmp = tempfile::tempdir().unwrap();
        let tool = tmp.path().join(path_binary_name("tool"));
        std::fs::write(&tool, "").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let named = tool.file_name().unwrap().to_str().unwrap();
        assert!(on_path_in(tmp.path().as_os_str(), named));
        assert_eq!(path_binary_name(named), named);
    }

    #[test]
    fn source_is_cached_global_is_never_managed() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = InstallContext::new(tmp.path().to_path_buf());
        let mut cargo = CargoSource::new("ripgrep");
        cargo.global = true;
        assert!(!source_is_cached(&ctx, &Source::Cargo(cargo), Some("rg")));
    }

    #[test]
    fn source_is_cached_cargo_git_probes_commit_keyed_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = InstallContext::new(tmp.path().to_path_buf());
        let cargo = CargoSource::new("tool").with_git("https://example.com/o/r");
        let src = Source::Cargo(cargo.clone());

        assert!(!source_is_cached(&ctx, &src, Some("tool")));

        let cache_version =
            git_cache_version(cargo.git.as_deref().unwrap(), cargo.version.as_deref());
        let bin_dir = get_binary_cache_dir(&ctx, &cargo.crate_name, &cache_version)
            .unwrap()
            .join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        std::fs::write(bin_dir.join(platform_binary_exe("tool")), b"").unwrap();
        assert!(source_is_cached(&ctx, &src, Some("tool")));

        // A git source can't be probed without knowing the binary name.
        assert!(!source_is_cached(&ctx, &src, None));
    }

    #[test]
    fn failure_record_names_one_source_and_stops_counting_once_it_is_cached() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = InstallContext::new(tmp.path().to_path_buf());
        let pinned = Source::Cargo(CargoSource::new("ripgrep").with_version("14.1.0"));
        let repinned = Source::Cargo(CargoSource::new("ripgrep").with_version("14.1.1"));

        assert!(!failure_recorded(&ctx, &pinned, Some("rg")));
        record_failure(&ctx, &pinned, Some("rg"));
        assert!(failure_recorded(&ctx, &pinned, Some("rg")));
        assert!(!failure_recorded(&ctx, &repinned, Some("rg")));
        assert!(!failure_recorded(&ctx, &pinned, Some("ripgrep")));

        let registry_dir = ctx.cache_dir().join("binaries").join("ripgrep");
        write_cached_binary(&registry_dir, "14.1.0", "rg");
        std::fs::write(registry_dir.join(CURRENT_VERSION_FILENAME), "14.1.0").unwrap();
        assert!(!failure_recorded(&ctx, &pinned, Some("rg")));

        std::fs::remove_dir_all(&registry_dir).unwrap();
        assert!(failure_recorded(&ctx, &pinned, Some("rg")));
        clear_failure(&ctx, &pinned, Some("rg"));
        assert!(!failure_recorded(&ctx, &pinned, Some("rg")));
    }

    #[test]
    fn failure_record_of_a_pinned_cargo_source_keeps_counting_while_another_release_is_cached() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = InstallContext::new(tmp.path().to_path_buf());
        let registry_dir = ctx.cache_dir().join("binaries").join("ripgrep");
        write_cached_binary(&registry_dir, "1.0.0", "rg");
        std::fs::write(registry_dir.join(CURRENT_VERSION_FILENAME), "1.0.0").unwrap();
        let pinned = Source::Cargo(CargoSource::new("ripgrep").with_version("2.0.0"));

        record_failure(&ctx, &pinned, Some("rg"));
        assert!(failure_recorded(&ctx, &pinned, Some("rg")));

        write_cached_binary(&registry_dir, "2.0.0", "rg");
        assert!(!failure_recorded(&ctx, &pinned, Some("rg")));
    }

    #[test]
    fn failure_record_of_a_cargo_git_source_follows_its_url_and_version() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = InstallContext::new(tmp.path().to_path_buf());
        let cargo = CargoSource::new("tool").with_git("https://example.com/o/r");
        let source = Source::Cargo(cargo.clone());
        let moved = Source::Cargo(CargoSource::new("tool").with_git("https://example.com/o/fork"));
        let pinned = Source::Cargo(cargo.clone().with_version("1.2.0"));

        record_failure(&ctx, &source, Some("tool"));
        let record = failure_record(&ctx, &source, Some("tool")).unwrap();
        assert_eq!(
            record.parent(),
            Some(ctx.cache_dir().join("binaries").as_path())
        );
        assert!(record.is_file());
        assert!(failure_recorded(&ctx, &source, Some("tool")));
        assert!(!failure_recorded(&ctx, &moved, Some("tool")));
        assert!(!failure_recorded(&ctx, &pinned, Some("tool")));

        let cache_version =
            git_cache_version(cargo.git.as_deref().unwrap(), cargo.version.as_deref());
        let bin_dir = get_binary_cache_dir(&ctx, &cargo.crate_name, &cache_version)
            .unwrap()
            .join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        std::fs::write(bin_dir.join(platform_binary_exe("tool")), b"").unwrap();
        assert!(!failure_recorded(&ctx, &source, Some("tool")));

        clear_failure(&ctx, &source, Some("tool"));
        assert!(!record.exists());
    }

    #[test]
    fn failure_records_of_two_sources_of_one_crate_stand_apart() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = InstallContext::new(tmp.path().to_path_buf());
        let from_git = Source::Cargo(CargoSource::new("tool").with_git("https://example.com/o/r"));
        let pinned = Source::Cargo(CargoSource::new("tool").with_version("1.2.0"));

        record_failure(&ctx, &from_git, Some("tool"));
        record_failure(&ctx, &pinned, Some("tool"));
        assert!(failure_recorded(&ctx, &from_git, Some("tool")));
        assert!(failure_recorded(&ctx, &pinned, Some("tool")));

        clear_failure(&ctx, &pinned, Some("tool"));
        assert!(failure_recorded(&ctx, &from_git, Some("tool")));
        assert!(!failure_recorded(&ctx, &pinned, Some("tool")));
    }

    #[test]
    fn failure_record_of_a_github_source_sits_beside_its_cache_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = InstallContext::new(tmp.path().to_path_buf());
        let source = Source::Github(GithubSource::new("https://github.com/example/tool"));

        record_failure(&ctx, &source, None);
        assert!(failure_recorded(&ctx, &source, None));
        let record = failure_record(&ctx, &source, None).unwrap();
        assert_eq!(
            record.parent(),
            Some(ctx.cache_dir().join("plugins").as_path())
        );
        assert!(record.is_file());
    }

    #[test]
    fn global_cargo_source_keeps_no_failure_record() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = InstallContext::new(tmp.path().to_path_buf());
        let mut cargo = CargoSource::new("ripgrep");
        cargo.global = true;
        let source = Source::Cargo(cargo);

        record_failure(&ctx, &source, Some("rg"));
        assert!(!failure_recorded(&ctx, &source, Some("rg")));
    }

    #[test]
    fn cargo_source_that_is_not_a_crate_name_keeps_no_failure_record() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let ctx = InstallContext::new(root.join("cache"));
        let outside = root.join("outside");

        for crate_name in [outside.to_str().unwrap(), "../../outside"] {
            let source =
                Source::Cargo(CargoSource::new(crate_name).with_git("file:///never-cloned"));
            record_failure(&ctx, &source, Some("tool"));
            assert!(!failure_recorded(&ctx, &source, Some("tool")));
        }
        assert_eq!(std::fs::read_dir(root).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn refresh_source_if_present_skips_absent_source() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = InstallContext::new(tmp.path().to_path_buf());
        let src = Source::Cargo(CargoSource::new("ripgrep"));

        // Nothing cached → no refresh runs and nothing is installed (no network).
        let refreshed = refresh_source_if_present(&ctx, &src, Some("rg"))
            .await
            .unwrap();
        assert!(!refreshed);
        assert!(!ctx.cache_dir().join("binaries").join("ripgrep").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cargo_source_that_is_not_a_crate_name_is_refused_before_touching_the_disk() {
        let entries = |dir: &Path| {
            let mut names: Vec<String> = std::fs::read_dir(dir)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        };
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let outside = root.join("outside");
        std::fs::create_dir_all(outside.join("kept")).unwrap();
        let cargo = root.join("cargo");
        std::fs::write(
            &cargo,
            format!("#!/bin/sh\ntouch '{}/cargo-ran'\nexit 1\n", root.display()),
        )
        .unwrap();
        make_executable(&cargo).unwrap();
        let ctx = InstallContext::new(root.join("cache")).with_cargo_bin(cargo);

        let mut errors = Vec::new();
        for crate_name in [outside.to_str().unwrap(), "../../outside"] {
            let from_git = CargoSource::new(crate_name).with_git("file:///never-cloned");
            let mut global = CargoSource::new(crate_name);
            global.global = true;
            for cargo in [from_git, global] {
                let source = Source::Cargo(cargo);
                let acquired = acquire_source(&ctx, &source, Some("tool"), UpdateLevel::None).await;
                errors.push(acquired.err().map(|e| e.to_string()));
            }
        }

        assert_eq!(entries(&outside), ["kept"]);
        assert_eq!(entries(root), ["cargo", "outside"]);
        for error in errors {
            assert!(error.is_some_and(|e| e.contains("is not a crate name")));
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cargo_source_pinned_to_a_path_is_refused_before_touching_the_disk() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let outside = root.join("outside");
        std::fs::create_dir_all(outside.join("build")).unwrap();
        let cargo = root.join("cargo");
        std::fs::write(
            &cargo,
            format!("#!/bin/sh\ntouch '{}/cargo-ran'\nexit 1\n", root.display()),
        )
        .unwrap();
        make_executable(&cargo).unwrap();
        let ctx = InstallContext::new(root.join("cache")).with_cargo_bin(cargo);

        for update in [UpdateLevel::None, UpdateLevel::Check] {
            let source =
                Source::Cargo(CargoSource::new("tool").with_version("1.0.0#/../../../../outside"));
            let acquired = acquire_source(&ctx, &source, Some("tool"), update).await;
            let error = acquired.err().map(|e| e.to_string());
            assert!(
                error
                    .as_deref()
                    .is_some_and(|e| e.contains("is not an exact version")),
                "{error:?}"
            );
        }

        assert!(outside.join("build").is_dir());
        let mut entries: Vec<_> = std::fs::read_dir(root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        entries.sort();
        assert_eq!(entries, ["cargo", "outside"]);
    }

    #[tokio::test]
    async fn github_source_whose_url_is_not_plain_names_is_refused_before_touching_the_disk() {
        let root = tempfile::tempdir().unwrap();
        let ctx = InstallContext::new(root.path().join("cache"));

        for url in [
            "https://github.com/o/r/tree/main/../../x",
            "https://github.com/C:/r",
            "https://github.com/o/r/tree/main/a\\..\\..\\x",
        ] {
            let source = Source::Github(GithubSource::new(url));
            let acquired = acquire_source(&ctx, &source, None, UpdateLevel::None).await;
            let error = acquired.err().map(|e| e.to_string());
            assert!(
                error
                    .as_deref()
                    .is_some_and(|e| e.contains("not a plain name")),
                "{url}: {error:?}"
            );
            assert!(!source_is_cached(&ctx, &source, None));
        }

        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cargo_install_replaces_older_releases_and_keeps_other_sources() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let cargo = root.join("cargo");
        std::fs::write(
            &cargo,
            "#!/bin/sh\n\
             [ \"$1\" = install ] || exit 1\n\
             while [ \"$#\" -gt 0 ]; do\n\
               if [ \"$1\" = --root ]; then shift; mkdir -p \"$1/bin\" && : > \"$1/bin/tool\"; fi\n\
               shift\n\
             done\n",
        )
        .unwrap();
        make_executable(&cargo).unwrap();
        let ctx = InstallContext::new(root.join("cache")).with_cargo_bin(cargo);
        let crate_dir = ctx.cache_dir().join("binaries").join("tool");
        let from_git = crate_dir.join(git_cache_version("https://example.com/o/r", None));
        let older = crate_dir.join("1.0.0");
        for dir in [&from_git, &older] {
            std::fs::create_dir_all(dir.join("bin")).unwrap();
        }
        let install = |version: &'static str, git: Option<&'static str>| {
            let cache_dir = match git {
                Some(url) => crate_dir.join(git_cache_version(url, None)),
                None => crate_dir.join(version),
            };
            install_cargo_crate(
                &ctx,
                "tool",
                version,
                Some("tool".to_string()),
                Some(cache_dir),
                git.map(str::to_string),
                false,
                OtherReleases::Remove,
            )
        };

        install("1.1.0", None).await.unwrap();
        assert!(crate_dir.join("1.1.0/bin/tool").is_file());
        assert!(!older.exists());
        assert!(from_git.exists());

        install("", Some("https://example.com/o/fork"))
            .await
            .unwrap();
        assert!(crate_dir.join("1.1.0/bin/tool").is_file());
        assert!(from_git.exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_install_that_pins_no_version_keeps_the_release_another_source_pins() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let cargo = root.join("cargo");
        std::fs::write(
            &cargo,
            "#!/bin/sh\n\
             [ \"$1\" = install ] || exit 1\n\
             while [ \"$#\" -gt 0 ]; do\n\
               if [ \"$1\" = --root ]; then shift; mkdir -p \"$1/bin\" && : > \"$1/bin/tool\"; fi\n\
               shift\n\
             done\n",
        )
        .unwrap();
        make_executable(&cargo).unwrap();
        let ctx = InstallContext::new(root.join("cache")).with_cargo_bin(cargo);
        let crate_dir = ctx.cache_dir().join("binaries").join("tool");
        let pinned_release = crate_dir.join("1.0.0");
        let older = crate_dir.join("0.9.0");
        for dir in [&pinned_release, &older] {
            std::fs::create_dir_all(dir.join("bin")).unwrap();
            std::fs::write(dir.join("bin/tool"), "").unwrap();
        }
        let pinned = Source::Cargo(CargoSource::new("tool").with_version("1.0.0"));
        acquire_source(&ctx, &pinned, Some("tool"), UpdateLevel::Check)
            .await
            .unwrap();

        install_cargo_crate(
            &ctx,
            "tool",
            "1.1.0",
            Some("tool".to_string()),
            Some(crate_dir.join("1.1.0")),
            None,
            false,
            OtherReleases::Remove,
        )
        .await
        .unwrap();

        assert!(!older.exists());
        assert!(pinned_release.join("bin/tool").is_file());
    }

    #[test]
    fn github_source_whose_url_is_not_plain_names_keeps_no_failure_record() {
        let root = tempfile::tempdir().unwrap();
        let ctx = InstallContext::new(root.path().join("cache"));

        for url in [
            "https://github.com/o/r/tree/main/../../x",
            "https://github.com/C:/r",
        ] {
            let source = Source::Github(GithubSource::new(url));
            record_failure(&ctx, &source, None);
            assert!(!failure_recorded(&ctx, &source, None));
        }

        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
    }
}
