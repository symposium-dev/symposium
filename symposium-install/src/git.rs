//! Git-sourced plugin artifacts: URL parsing, API client, and cache management.

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};

use crate::{InstallContext, UpdateLevel};

/// Minimum interval between freshness checks for cached sources.
pub const DEBOUNCE_DURATION: std::time::Duration = std::time::Duration::from_secs(60);

const PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);
const CLONE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(6);
const UNATTENDED_FETCH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);
const READER_WAIT_CHECK: std::time::Duration = std::time::Duration::from_secs(2);
const READER_WAIT_FETCH: std::time::Duration = std::time::Duration::from_secs(30);
const ABANDONED_AFTER: std::time::Duration = std::time::Duration::from_secs(60);
const STAGING_LOCK: &str = ".lock";

/// The shared lock this process holds on each cache entry it reads (see
/// [`hold`]), kept until it exits: an entry is replaced only under the
/// exclusive lock, so no process sees a refresh land in the middle of what it
/// reads.
static READING: std::sync::Mutex<std::collections::BTreeMap<PathBuf, std::fs::File>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

const REPOSITORY_ENV: [&str; 12] = [
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_OBJECT_DIRECTORY",
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_GRAFT_FILE",
    "GIT_INDEX_FILE",
    "GIT_NO_REPLACE_OBJECTS",
    "GIT_REPLACE_REF_BASE",
    "GIT_PREFIX",
    "GIT_SHALLOW_FILE",
    "GIT_COMMON_DIR",
];

// ── Public parsed-URL type ──────────────────────────────────────────────

/// A parsed git source URL.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize)]
pub enum GitSource {
    /// A GitHub-hosted repository.
    GitHub {
        /// Repository owner (e.g. `"symposium-dev"`).
        owner: String,
        /// Repository name (e.g. `"symposium"`).
        repo: String,
        /// Branch, tag, or commit ref. Empty string means default branch.
        git_ref: String,
        /// Path within the repo. Empty string means repo root.
        subpath: String,
    },
    /// A repository on another host, read with the user's own `git`.
    Remote {
        /// The URL as configured, which is also its identity.
        url: String,
    },
}

impl GitSource {
    /// A normalized identity string suitable for use in `SkillOrigin`.
    pub fn repo_id(&self) -> String {
        match self {
            GitSource::GitHub { owner, repo, .. } => format!("{owner}/{repo}"),
            GitSource::Remote { url } => url.clone(),
        }
    }

    /// The intra-repo subpath (the portion after `tree/<ref>/` in a GitHub URL).
    /// Empty string if the URL points at the repo root.
    pub fn subpath(&self) -> &str {
        match self {
            GitSource::GitHub { subpath, .. } => subpath,
            GitSource::Remote { .. } => "",
        }
    }

    /// Stable, bounded filename derived from the complete parsed source identity.
    fn cache_key(&self) -> String {
        match self {
            GitSource::GitHub {
                owner,
                repo,
                git_ref,
                subpath,
            } => {
                let mut digest = Sha256::new();
                for component in [owner, repo, git_ref, subpath] {
                    // Decimal byte lengths make field boundaries unambiguous,
                    // even when a component contains our former separators.
                    digest.update(component.len().to_string().as_bytes());
                    digest.update(b":");
                    digest.update(component.as_bytes());
                }
                // Lowercase hex is safe on case-insensitive Windows filesystems.
                // Do not reuse ambiguous legacy cache entries under this scheme.
                format!("github-v1-{:x}", digest.finalize())
            }
            GitSource::Remote { url } => format!("git-v1-{:x}", Sha256::digest(url.as_bytes())),
        }
    }
}

/// Parse a git URL into a structured [`GitSource`].
///
/// Currently recognizes GitHub URLs:
/// - `https://github.com/owner/repo`
/// - `https://github.com/owner/repo/tree/branch/path/to/dir`
pub fn parse_git_url(url: &str) -> Result<GitSource> {
    // Normalize: case-insensitive host matching
    let lower = url.to_lowercase();
    if lower.starts_with("https://github.com/") {
        return parse_github_https(url);
    }
    bail!("unrecognized git URL: {url}")
}

/// Parse an `https://github.com/...` URL.
fn parse_github_https(url: &str) -> Result<GitSource> {
    // Strip the prefix case-insensitively
    let stripped = &url["https://github.com/".len()..];

    // Remove trailing slash
    let stripped = stripped.trim_end_matches('/');

    let parts: Vec<&str> = stripped.splitn(4, '/').collect();

    match parts.len() {
        // owner/repo
        2 => Ok(GitSource::GitHub {
            owner: parts[0].to_string(),
            repo: parts[1].to_string(),
            git_ref: String::new(),
            subpath: String::new(),
        }),
        // owner/repo/tree/ref[/path...]
        n if n >= 4 && parts[2] == "tree" => {
            // rest is "branch/path/to/dir" — first segment is the ref, rest is path
            // But branches can contain slashes... we take the first segment as the ref.
            let rest = parts[3];
            let (git_ref, subpath) = match rest.split_once('/') {
                Some((r, p)) => (r.to_string(), p.to_string()),
                None => (rest.to_string(), String::new()),
            };
            Ok(GitSource::GitHub {
                owner: parts[0].to_string(),
                repo: parts[1].to_string(),
                git_ref,
                subpath,
            })
        }
        _ => bail!("cannot parse GitHub URL: {url}"),
    }
}

fn parse_registry_url(url: &str) -> Result<GitSource> {
    if url.contains(['?', '#']) {
        bail!("a registry git URL must not contain `?` or `#`");
    }
    if url.to_lowercase().starts_with("https://github.com/") {
        return parse_github_https(url).map_err(|_| {
            anyhow::anyhow!("a GitHub registry URL must be https://github.com/<owner>/<repo>")
        });
    }
    check_remote_url(url)?;
    Ok(GitSource::Remote {
        url: url.to_string(),
    })
}

fn check_remote_url(url: &str) -> Result<()> {
    const ACCEPTED: &str =
        "a registry git URL must start with https://, ssh:// or file://, or be user@host:path";
    let (user, host) = match url.split_once("://") {
        Some((scheme @ ("https" | "ssh" | "file"), rest)) => {
            let authority = rest.split('/').next().unwrap_or_default();
            let (user, host) = authority
                .rsplit_once('@')
                .map_or((None, authority), |(user, host)| (Some(user), host));
            (user, (scheme != "file").then_some(host))
        }
        Some(_) => bail!(ACCEPTED),
        None => {
            let Some((user, host)) = url
                .split_once(':')
                .and_then(|(user_host, _)| user_host.split_once('@'))
            else {
                bail!(ACCEPTED);
            };
            if user.is_empty() || user.contains(['/', '\\']) {
                bail!(ACCEPTED);
            }
            (Some(user), Some(host))
        }
    };
    if user.is_some_and(|user| user.contains(':')) {
        bail!("a registry git URL must not contain a password: use SSH or a git credential helper");
    }
    let bad_host =
        |host: &str| host.is_empty() || host.starts_with('-') || host.contains(['/', '\\']);
    if user.is_some_and(|user| user.starts_with('-')) || host.is_some_and(bad_host) {
        bail!(ACCEPTED);
    }
    Ok(())
}

// --- GitHub API client ---

/// Client for GitHub REST API operations.
struct GitHubClient {
    client: reqwest::Client,
}

impl GitHubClient {
    fn new() -> Self {
        let client = reqwest::Client::builder()
            .user_agent("symposium")
            .build()
            .expect("failed to build HTTP client");
        Self { client }
    }

    /// Resolve the commit SHA for a given ref (branch, tag, or "HEAD").
    async fn resolve_commit_sha(&self, source: &GitSource) -> Result<String> {
        let GitSource::GitHub {
            owner,
            repo,
            git_ref,
            ..
        } = source
        else {
            bail!("not a GitHub source: {}", source.repo_id());
        };
        let ref_str = if git_ref.is_empty() { "HEAD" } else { git_ref };
        let url = format!(
            "https://api.github.com/repos/{}/{}/commits/{}",
            owner, repo, ref_str
        );

        let resp = self
            .client
            .get(&url)
            .header("Accept", "application/vnd.github.v3+json")
            .send()
            .await
            .with_context(|| format!("failed to query GitHub API: {url}"))?;

        tracing::trace!(%url, status = %resp.status(), "GitHub API resolve_commit_sha");

        if !resp.status().is_success() {
            bail!("GitHub API error (HTTP {}): {}", resp.status(), url);
        }

        let json: serde_json::Value = resp.json().await?;
        let sha = json["sha"]
            .as_str()
            .context("GitHub API response missing 'sha' field")?;
        Ok(sha.to_string())
    }

    /// Download the repository tarball for a given ref.
    async fn download_tarball(&self, source: &GitSource) -> Result<bytes::Bytes> {
        let GitSource::GitHub {
            owner,
            repo,
            git_ref,
            ..
        } = source
        else {
            bail!("not a GitHub source: {}", source.repo_id());
        };
        let ref_str = if git_ref.is_empty() { "HEAD" } else { git_ref };
        let url = format!(
            "https://api.github.com/repos/{}/{}/tarball/{}",
            owner, repo, ref_str
        );

        let resp = self
            .client
            .get(&url)
            .header("Accept", "application/vnd.github.v3+json")
            .send()
            .await
            .with_context(|| format!("failed to download tarball: {url}"))?;

        if !resp.status().is_success() {
            bail!(
                "GitHub tarball download failed (HTTP {}): {}",
                resp.status(),
                url
            );
        }

        let bytes = resp
            .bytes()
            .await
            .context("failed to read tarball response body")?;
        tracing::trace!(%url, bytes = bytes.len(), "tarball downloaded");
        Ok(bytes)
    }
}

// --- Plugin cache manager ---

/// Metadata stored alongside cached plugin artifacts.
#[non_exhaustive]
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct PluginCacheMeta {
    /// The resolved commit SHA that was fetched.
    pub commit_sha: String,
    /// RFC 3339 timestamp of when this cache entry was last fetched.
    pub fetched_at: String,
    /// The original URL that produced this cache entry.
    pub source_url: String,
}

/// The file a cache entry's [`PluginCacheMeta`] is kept in, inside the cached directory.
pub const CACHE_META_FILENAME: &str = ".symposium-cache-meta.json";

/// Manages downloading and caching of git-sourced plugin artifacts.
pub struct GitCacheManager {
    cache_dir: PathBuf,
    client: GitHubClient,
}

impl GitCacheManager {
    /// Create a cache manager for the given subdirectory under the cache root.
    ///
    /// Use `"plugins"` for individual skill git sources,
    /// `"plugin-sources"` for plugin source repositories.
    pub fn new(ctx: &InstallContext, subdir: &str) -> Self {
        Self::from_cache_dir(&ctx.cache_dir().join(subdir))
    }

    /// Create a cache manager rooted at an already-resolved directory.
    pub fn from_cache_dir(cache_dir: &Path) -> Self {
        Self {
            cache_dir: cache_dir.to_path_buf(),
            client: GitHubClient::new(),
        }
    }

    /// The cache directory for a URL, without fetching. Like every path this
    /// cache hands out, it is read only after [`hold`].
    ///
    /// Returns `None` if the URL cannot be parsed.
    pub fn cache_path_for_url(&self, url: &str) -> Option<PathBuf> {
        let source = parse_git_url(url).ok()?;
        Some(self.cache_dir.join(source.cache_key()))
    }

    /// Parse a git URL and fetch/cache the repository.
    ///
    /// This is the primary entry point — it parses the URL into a
    /// [`GitSource`] internally and delegates to the cache logic.
    pub async fn fetch_url(&self, url: &str, update: UpdateLevel) -> Result<PathBuf> {
        let source = parse_git_url(url)?;
        keep_in_use(self.fetch(&source, url, update).await)
    }

    /// Like [`fetch_url`](Self::fetch_url), but also returns the parsed
    /// [`GitSource`] for callers that need the structured representation
    /// (e.g. to build a `SkillOrigin`).
    pub async fn fetch_url_parsed(
        &self,
        url: &str,
        update: UpdateLevel,
    ) -> Result<(PathBuf, GitSource)> {
        let source = parse_git_url(url)?;
        let path = keep_in_use(self.fetch(&source, url, update).await)?;
        Ok((path, source))
    }

    /// Like [`cache_path_for_url`](Self::cache_path_for_url), for a registry,
    /// whose URL may name any git host.
    pub fn cache_path_for_registry_url(&self, url: &str) -> Result<PathBuf> {
        Ok(self.cache_dir.join(parse_registry_url(url)?.cache_key()))
    }

    /// Like [`fetch_url`](Self::fetch_url), for a registry. A repository
    /// outside GitHub is read with the user's own `git`: never under
    /// [`UpdateLevel::None`], without prompting and within a few seconds under
    /// [`UpdateLevel::Check`], and like a `git clone` the user runs under
    /// [`UpdateLevel::Fetch`].
    /// A registry refreshed with [`UpdateLevel::Fetch`] fails when other
    /// Symposium processes kept reading it, since `plugin sync` was asked to
    /// update it; any other source keeps its cached copy.
    pub async fn fetch_registry_url(&self, url: &str, update: UpdateLevel) -> Result<PathBuf> {
        let fetched = match parse_registry_url(url)? {
            GitSource::Remote { url } => self.fetch_remote(&url, update).await,
            source => self.fetch(&source, url, update).await,
        };
        match update {
            UpdateLevel::Fetch => fetched,
            _ => keep_in_use(fetched),
        }
    }

    async fn fetch_remote(&self, url: &str, update: UpdateLevel) -> Result<PathBuf> {
        let entry = self.cache_dir.join(
            GitSource::Remote {
                url: url.to_string(),
            }
            .cache_key(),
        );
        let cached_commit = self
            .read_meta(&entry.join(CACHE_META_FILENAME))
            .filter(|_| entry.is_dir())
            .map(|meta| meta.commit_sha);
        if matches!(update, UpdateLevel::None) {
            return match cached_commit {
                Some(_) => Ok(entry),
                None => bail!("not fetched yet"),
            };
        }
        std::fs::create_dir_all(&self.cache_dir).with_context(|| {
            format!(
                "failed to create cache directory {}",
                self.cache_dir.display()
            )
        })?;
        let workdir = dunce::canonicalize(&self.cache_dir).with_context(|| {
            format!(
                "failed to resolve cache directory {}",
                self.cache_dir.display()
            )
        })?;
        let git = |interactive| git_command(interactive, &workdir);
        if matches!(update, UpdateLevel::Check) {
            let mut probe = git(false)?;
            probe.args(["ls-remote", "--"]).arg(url).arg("HEAD");
            let output = run_git(probe, "ls-remote", Some(PROBE_TIMEOUT)).await?;
            let head = crate::parse_ls_remote_sha(&String::from_utf8_lossy(&output.stdout))
                .context("git ls-remote reported no HEAD")?;
            if cached_commit.as_deref() == Some(head.as_str()) {
                return Ok(entry);
            }
        }

        let at_terminal = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
        let interactive = matches!(update, UpdateLevel::Fetch) && at_terminal;
        let limit = clone_limit(update, interactive);
        let staging = self.staging()?;
        let checkout = staging.path().join("content");
        let mut clone = git(interactive)?;
        clone
            .args(["clone", "--depth", "1", "--quiet"])
            .args(["-c", "core.autocrlf=false", "-c", "core.eol=lf", "--"])
            .arg(url)
            .arg(&checkout);
        run_git(clone, "clone", limit).await?;

        let git_dir = checkout.join(".git");
        let mut rev_parse = git(interactive)?;
        rev_parse
            .arg("--git-dir")
            .arg(&git_dir)
            .args(["rev-parse", "HEAD"]);
        let output = run_git(rev_parse, "rev-parse", None).await?;
        let commit_sha = String::from_utf8_lossy(&output.stdout).trim().to_string();
        std::fs::remove_dir_all(&git_dir)?;
        let meta = PluginCacheMeta {
            commit_sha,
            fetched_at: chrono::Utc::now().to_rfc3339(),
            source_url: url.to_string(),
        };
        write_meta(&checkout, &meta)?;
        self.replace(&entry, &checkout, &meta.commit_sha, staging, update)
            .await?;
        Ok(entry)
    }

    /// Get the cached plugin directory, downloading or updating as needed.
    ///
    /// `update` controls how aggressively we check for updates:
    /// - `None`: skip API calls if cache was fetched within `DEBOUNCE_DURATION`
    /// - `Check`: always call the API to check freshness, download only if stale
    /// - `Fetch`: always re-download regardless of staleness
    async fn fetch(
        &self,
        source: &GitSource,
        source_url: &str,
        update: UpdateLevel,
    ) -> Result<PathBuf> {
        std::fs::create_dir_all(&self.cache_dir).with_context(|| {
            format!(
                "failed to create cache directory {}",
                self.cache_dir.display()
            )
        })?;

        let cache_key = source.cache_key();
        let plugin_dir = self.cache_dir.join(&cache_key);
        let meta_path = plugin_dir.join(CACHE_META_FILENAME);

        // If cached, check freshness according to update level
        if plugin_dir.exists()
            && let Some(meta) = self.read_meta(&meta_path)
        {
            // Debounce: if fetched recently, skip the API call entirely
            if matches!(update, UpdateLevel::None)
                && let Ok(fetched_at) = chrono::DateTime::parse_from_rfc3339(&meta.fetched_at)
            {
                let age = chrono::Utc::now() - fetched_at.with_timezone(&chrono::Utc);
                if age < chrono::Duration::from_std(DEBOUNCE_DURATION).unwrap() {
                    tracing::debug!(%cache_key, "plugin cache is recent, skipping check");
                    return Ok(plugin_dir);
                }
            }

            // Fetch level: skip freshness check, always re-download
            if matches!(update, UpdateLevel::Fetch) {
                tracing::info!(%cache_key, "force-fetching plugin source");
                let sha = self.client.resolve_commit_sha(source).await?;
                self.fetch_and_cache_with_sha(source, source_url, &plugin_dir, &sha, update)
                    .await?;
                return Ok(plugin_dir);
            }

            // None (past debounce) or Check: check freshness via API
            match self.client.resolve_commit_sha(source).await {
                Ok(remote_sha) => {
                    if meta.commit_sha == remote_sha {
                        tracing::debug!(%cache_key, "plugin cache is fresh");
                        // Update fetched_at so subsequent debounce checks use this time
                        self.touch_meta(&meta_path, &meta);
                        return Ok(plugin_dir);
                    }
                    tracing::info!(%cache_key, "plugin cache is stale, re-fetching");
                    let refreshed = self
                        .fetch_and_cache_with_sha(
                            source,
                            source_url,
                            &plugin_dir,
                            &remote_sha,
                            update,
                        )
                        .await;
                    // Kept because it is being read: try again after the
                    // debounce, not on every call until then.
                    if refreshed.as_ref().is_err_and(|e| e.is::<InUse>()) {
                        self.touch_meta(&meta_path, &meta);
                    }
                    refreshed?;
                    return Ok(plugin_dir);
                }
                Err(e) => {
                    tracing::warn!(
                        %cache_key,
                        error = %e,
                        "failed to check freshness, using cached version"
                    );
                    return Ok(plugin_dir);
                }
            }
        }

        // Download and extract (fresh fetch — need to resolve SHA)
        let sha = self.client.resolve_commit_sha(source).await?;
        self.fetch_and_cache_with_sha(source, source_url, &plugin_dir, &sha, update)
            .await?;
        Ok(plugin_dir)
    }

    async fn fetch_and_cache_with_sha(
        &self,
        source: &GitSource,
        source_url: &str,
        plugin_dir: &Path,
        sha: &str,
        update: UpdateLevel,
    ) -> Result<()> {
        let tarball = self.client.download_tarball(source).await?;
        let staging = self.staging()?;
        let content = stage_tarball(&tarball, staging.path(), source)?;

        write_meta(
            &content,
            &PluginCacheMeta {
                commit_sha: sha.to_string(),
                fetched_at: chrono::Utc::now().to_rfc3339(),
                source_url: source_url.to_string(),
            },
        )?;
        self.replace(plugin_dir, &content, sha, staging, update)
            .await
    }

    /// A directory to fetch into, beside the entries so that it can be renamed
    /// into place, after removing what interrupted refreshes left: their lock
    /// was released when they died.
    fn staging(&self) -> Result<Staging> {
        std::fs::create_dir_all(&self.cache_dir).with_context(|| {
            format!(
                "failed to create cache directory `{}`",
                self.cache_dir.display()
            )
        })?;
        self.remove_abandoned_staging();
        let dir = tempfile::tempdir_in(&self.cache_dir).with_context(|| {
            format!(
                "failed to create a staging directory in {}",
                self.cache_dir.display()
            )
        })?;
        // Locked before it takes its name, so a staging directory whose lock
        // file is free is one whose refresh died.
        let starting = dir.path().join("starting");
        let alive = std::fs::File::create(&starting)?;
        if let Err(e) = alive.lock() {
            tracing::debug!(error = %e, "cannot lock the staging directory");
        }
        std::fs::rename(&starting, dir.path().join(STAGING_LOCK))?;
        Ok(Staging { _alive: alive, dir })
    }

    fn remove_abandoned_staging(&self) {
        let Ok(entries) = std::fs::read_dir(&self.cache_dir) else {
            return;
        };
        for entry in entries.flatten() {
            if !entry.file_name().to_string_lossy().starts_with(".tmp") {
                continue;
            }
            let path = entry.path();
            let old = || {
                entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|at| at.elapsed().ok())
                    .is_some_and(|age| age > ABANDONED_AFTER)
            };
            if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                if old() {
                    let _ = std::fs::remove_file(&path);
                }
                continue;
            }
            let abandoned = match std::fs::File::open(path.join(STAGING_LOCK)) {
                Ok(lock) => lock.try_lock().is_ok(),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => old(),
                Err(_) => false,
            };
            if abandoned {
                tracing::debug!(path = %path.display(), "removing an interrupted refresh");
                let _ = std::fs::remove_dir_all(&path);
            }
        }
    }

    /// Put `content`, a copy of `commit`, in place of `entry` with two
    /// renames, once no other process holds the entry for reading. Readers
    /// come and go with each command, so a refresh waits for a moment without
    /// any, longer the more it was asked for; when none comes, the cached copy
    /// is kept and the next refresh tries again. A copy of the commit already
    /// cached is dropped instead.
    async fn replace(
        &self,
        entry: &Path,
        content: &Path,
        commit: &str,
        staging: Staging,
        update: UpdateLevel,
    ) -> Result<()> {
        if self
            .read_meta(&entry.join(CACHE_META_FILENAME))
            .is_some_and(|cached| cached.commit_sha == commit)
        {
            return Ok(());
        }
        let lock_path = entry_lock(entry);
        let lock = open_lock(&lock_path)?;
        let held = stop_reading(&lock_path);
        let deadline = std::time::Instant::now()
            + match update {
                UpdateLevel::None => std::time::Duration::ZERO,
                UpdateLevel::Check => READER_WAIT_CHECK,
                UpdateLevel::Fetch => READER_WAIT_FETCH,
            };
        loop {
            match lock.try_lock() {
                Ok(()) => break,
                Err(std::fs::TryLockError::WouldBlock) if std::time::Instant::now() < deadline => {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
                Err(std::fs::TryLockError::WouldBlock) => {
                    if held {
                        keep_reading(lock_path, lock);
                    }
                    return Err(InUse(entry.to_path_buf()).into());
                }
                Err(std::fs::TryLockError::Error(e)) => {
                    tracing::debug!(entry = %entry.display(), error = %e, "cannot lock the cache entry, replacing it anyway");
                    break;
                }
            }
        }

        let previous = staging.path().join("previous");
        let swapped = {
            let _critical = crate::interrupt::Critical::start();
            swap_in(entry, content, &previous)
        };
        let _ = lock.unlock();
        if held {
            keep_reading(lock_path, lock);
        }
        if swapped.is_err() && previous.exists() {
            let kept = staging.dir.keep().join("previous");
            return swapped.with_context(|| format!("the previous copy is in {}", kept.display()));
        }
        swapped
    }

    fn read_meta(&self, path: &std::path::Path) -> Option<PluginCacheMeta> {
        let content = std::fs::read_to_string(path).ok()?;
        serde_json::from_str(&content).ok()
    }

    /// Read the cache meta for a plugin directory previously returned by
    /// [`get_or_fetch`]. Returns `None` if the meta is missing or malformed.
    pub fn read_meta_for(&self, plugin_dir: &std::path::Path) -> Option<PluginCacheMeta> {
        self.read_meta(&plugin_dir.join(CACHE_META_FILENAME))
    }

    /// Update `fetched_at` to now so the debounce window resets.
    fn touch_meta(&self, path: &std::path::Path, meta: &PluginCacheMeta) {
        let updated = PluginCacheMeta {
            commit_sha: meta.commit_sha.clone(),
            fetched_at: chrono::Utc::now().to_rfc3339(),
            source_url: meta.source_url.clone(),
        };
        let Ok(json) = serde_json::to_string_pretty(&updated) else {
            return;
        };
        if let Ok(mut file) = tempfile::NamedTempFile::new_in(&self.cache_dir)
            && file.write_all(json.as_bytes()).is_ok()
        {
            let _ = file.persist(path);
        }
    }
}

/// A refresh that kept the cached copy at this path, because other processes
/// held it for reading the whole time it waited.
#[derive(Debug)]
struct InUse(PathBuf);

impl std::fmt::Display for InUse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "other Symposium processes are reading the cached copy, so it was not replaced; run the command again"
        )
    }
}

impl std::error::Error for InUse {}

fn keep_in_use(fetched: Result<PathBuf>) -> Result<PathBuf> {
    fetched.or_else(|e| match e.downcast::<InUse>() {
        Ok(InUse(entry)) => {
            tracing::warn!(entry = %entry.display(), "kept the cached copy: other Symposium processes are reading it");
            Ok(entry)
        }
        Err(e) => Err(e),
    })
}

/// A directory a refresh fetches into. Its lock is held until it is dropped,
/// or until the process dies, which is how a later refresh tells one in
/// progress from one that was interrupted.
struct Staging {
    _alive: std::fs::File,
    dir: tempfile::TempDir,
}

impl Staging {
    fn path(&self) -> &Path {
        self.dir.path()
    }
}

fn entry_lock(entry: &Path) -> PathBuf {
    let mut name = entry.file_name().unwrap_or_default().to_os_string();
    name.push(".lock");
    entry.with_file_name(name)
}

fn open_lock(path: &Path) -> std::io::Result<std::fs::File> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::File::options()
        .create(true)
        .write(true)
        .truncate(false)
        .open(path)
}

/// Hold the cache entry `entry`, a path [`GitCacheManager`] gave, for reading
/// until the process exits, so that no refresh replaces it while this process
/// reads it. Call it before the first read: a process reads one revision of
/// what it holds for its whole run. An entry that does not exist yet is not
/// held, since a process that found nothing has nothing a refresh could take
/// away, and holding it would stop the first fetch.
pub fn hold(entry: &Path) {
    let path = entry_lock(entry);
    if reading().contains_key(&path) {
        return;
    }
    // The lock comes before the look, so a reader arriving during a swap
    // waits for it to finish.
    match open_lock(&path) {
        Ok(lock) => {
            if let Err(e) = lock.lock_shared() {
                tracing::debug!(entry = %entry.display(), error = %e, "cannot hold the cache entry for reading");
            } else if entry.exists() {
                reading().entry(path).or_insert(lock);
            }
        }
        Err(e) => {
            tracing::debug!(entry = %entry.display(), error = %e, "cannot hold the cache entry for reading");
        }
    }
}

fn keep_reading(path: PathBuf, lock: std::fs::File) {
    match lock.lock_shared() {
        Ok(()) => {
            reading().entry(path).or_insert(lock);
        }
        Err(e) => {
            tracing::debug!(path = %path.display(), error = %e, "cannot hold the cache entry for reading");
        }
    }
}

/// Whether this process held the entry.
fn stop_reading(path: &Path) -> bool {
    reading().remove(path).is_some()
}

fn reading() -> std::sync::MutexGuard<'static, std::collections::BTreeMap<PathBuf, std::fs::File>> {
    READING.lock().unwrap_or_else(|e| e.into_inner())
}

/// Record `meta` in `dir`, replacing whatever the repository has at that name
/// without following it.
fn write_meta(dir: &Path, meta: &PluginCacheMeta) -> Result<()> {
    let path = dir.join(CACHE_META_FILENAME);
    match path.symlink_metadata() {
        Ok(found) if found.is_dir() => std::fs::remove_dir_all(&path)?,
        Ok(_) => std::fs::remove_file(&path)?,
        Err(_) => {}
    }
    std::fs::File::create_new(&path)?.write_all(serde_json::to_string_pretty(meta)?.as_bytes())?;
    Ok(())
}

fn swap_in(entry: &Path, content: &Path, previous: &Path) -> Result<()> {
    let replaced = match std::fs::rename(entry, previous) {
        Ok(()) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => return Err(e).context("failed to move the cached copy aside"),
    };
    if let Err(e) = std::fs::rename(content, entry) {
        let e = anyhow::Error::from(e).context("failed to move the fetched copy into the cache");
        if replaced && let Err(restore) = std::fs::rename(previous, entry) {
            return Err(e.context(format!("and failed to put the cached copy back: {restore}")));
        }
        return Err(e);
    }
    Ok(())
}

fn git_command(interactive: bool, workdir: &Path) -> Result<std::process::Command> {
    let mut command = std::process::Command::new("git");
    command.current_dir(workdir);
    if let Some(parent) = workdir.parent() {
        let separator = if cfg!(windows) { ';' } else { ':' };
        if parent.to_string_lossy().contains(separator) {
            bail!(
                "the cache directory {} contains `{separator}`, which git would split it at",
                workdir.display()
            );
        }
        command.env("GIT_CEILING_DIRECTORIES", parent);
    }
    for name in REPOSITORY_ENV {
        command.env_remove(name);
    }
    command.env("GIT_LFS_SKIP_SMUDGE", "1");
    if !interactive {
        command
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ASKPASS", "")
            .env("SSH_ASKPASS_REQUIRE", "never")
            .env_remove("SSH_ASKPASS")
            .env("GCM_INTERACTIVE", "never");
        detach_from_terminal(&mut command);
    }
    Ok(command)
}

fn clone_limit(update: UpdateLevel, interactive: bool) -> Option<std::time::Duration> {
    match update {
        UpdateLevel::Fetch if interactive => None,
        UpdateLevel::Fetch => Some(UNATTENDED_FETCH_TIMEOUT),
        _ => Some(CLONE_TIMEOUT),
    }
}

// ssh asks for a passphrase or a host key on the terminal or console, whatever
// stdin is: only a process without one fails instead of waiting.
#[cfg(unix)]
fn detach_from_terminal(command: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

#[cfg(windows)]
fn detach_from_terminal(command: &mut std::process::Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(any(unix, windows)))]
fn detach_from_terminal(_command: &mut std::process::Command) {}

async fn run_git(
    command: std::process::Command,
    what: &str,
    limit: Option<std::time::Duration>,
) -> Result<std::process::Output> {
    let _interruptible = crate::interrupt::Interruptible::start();
    let running = crate::process_tree::output(command);
    let output = match limit {
        Some(limit) => tokio::time::timeout(limit, running)
            .await
            .map_err(|_| anyhow::anyhow!("git {what} timed out after {}s", limit.as_secs()))?,
        None => running.await,
    };
    let output = match output {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            bail!(
                "git could not be started (is it installed?): registries outside GitHub are fetched with it"
            )
        }
        result => result.with_context(|| format!("failed to run git {what}"))?,
    };
    if !output.status.success() {
        bail!(
            "git {what} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(output)
}

/// Extract `tarball` under `staging` and copy the part of the repository
/// `source` names into a directory of its own there, which is returned. The
/// copy follows links, so a link to elsewhere in the repository still holds
/// its content once that directory is moved into the cache.
fn stage_tarball(tarball: &[u8], staging: &Path, source: &GitSource) -> Result<PathBuf> {
    let extracted = staging.join("extracted");
    extract_tarball(tarball, &extracted)?;
    let subpath = source.subpath();
    let selected = extracted.join(subpath);
    if !subpath.is_empty() && !selected.is_dir() {
        bail!(
            "path '{}' not found in repository {}",
            subpath,
            source.repo_id()
        );
    }
    let content = staging.join("content");
    copy_dir_recursive(&selected, &content)?;
    Ok(content)
}

/// Extract a gzip tarball, flattening the single top-level directory.
fn extract_tarball(tarball_bytes: &[u8], dest: &std::path::Path) -> Result<()> {
    use flate2::read::GzDecoder;
    use tar::Archive;

    std::fs::create_dir_all(dest)?;

    let gz = GzDecoder::new(std::io::Cursor::new(tarball_bytes));
    let mut archive = Archive::new(gz);

    archive.unpack(dest).context("failed to extract tarball")?;

    // GitHub tarballs contain a single top-level directory (org-repo-sha/).
    // Flatten it.
    flatten_single_dir(dest)?;

    Ok(())
}

/// If a directory contains exactly one subdirectory and nothing else,
/// move that subdirectory's contents up one level.
fn flatten_single_dir(dir: &std::path::Path) -> Result<()> {
    let entries: Vec<_> = std::fs::read_dir(dir)?.collect::<std::result::Result<Vec<_>, _>>()?;

    if entries.len() == 1 && entries[0].file_type()?.is_dir() {
        let inner = entries[0].path();
        for entry in std::fs::read_dir(&inner)? {
            let entry = entry?;
            let src = entry.path();
            let file_name = src.file_name().unwrap().to_os_string();
            let dst = dir.join(file_name);
            if dst.exists() {
                if dst.is_dir() {
                    copy_dir_recursive(&src, &dst)?;
                } else {
                    std::fs::remove_file(&dst)?;
                    std::fs::rename(&src, &dst)?;
                }
            } else {
                std::fs::rename(&src, &dst)?;
            }
        }
        std::fs::remove_dir_all(&inner)?;
    }
    Ok(())
}

fn copy_dir_recursive(src: &std::path::Path, dst: &std::path::Path) -> Result<()> {
    std::fs::create_dir_all(dst)
        .with_context(|| format!("failed to create `{}`", dst.display()))?;
    for entry in
        std::fs::read_dir(src).with_context(|| format!("failed to read `{}`", src.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        let dst_path = dst.join(entry.file_name());
        if path.is_dir() {
            copy_dir_recursive(&path, &dst_path)?;
        } else {
            std::fs::copy(&path, &dst_path).with_context(|| {
                format!(
                    "failed to copy `{}` to `{}`",
                    path.display(),
                    dst_path.display()
                )
            })?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_git_cannot_prompt_and_no_git_follows_the_caller_repository() {
        let envs = |interactive: bool| -> std::collections::HashMap<String, Option<String>> {
            git_command(interactive, Path::new("/tmp/registry-cache"))
                .unwrap()
                .get_envs()
                .map(|(name, value)| {
                    (
                        name.to_string_lossy().into_owned(),
                        value.map(|value| value.to_string_lossy().into_owned()),
                    )
                })
                .collect()
        };

        let automatic = envs(false);
        for (name, value) in [
            ("GIT_TERMINAL_PROMPT", Some("0")),
            ("GIT_ASKPASS", Some("")),
            ("SSH_ASKPASS_REQUIRE", Some("never")),
            ("SSH_ASKPASS", None),
            ("GCM_INTERACTIVE", Some("never")),
            ("GIT_DIR", None),
            ("GIT_WORK_TREE", None),
        ] {
            assert_eq!(
                automatic.get(name),
                Some(&value.map(String::from)),
                "{name}"
            );
        }

        let interactive = envs(true);
        assert_eq!(interactive.get("GIT_DIR"), Some(&None));
        assert!(!interactive.contains_key("GIT_TERMINAL_PROMPT"));
        assert!(!interactive.contains_key("SSH_ASKPASS"));
    }

    #[test]
    fn only_a_fetch_someone_can_answer_runs_without_a_time_limit() {
        assert_eq!(clone_limit(UpdateLevel::Fetch, true), None);
        assert_eq!(
            clone_limit(UpdateLevel::Fetch, false),
            Some(UNATTENDED_FETCH_TIMEOUT)
        );
        assert_eq!(clone_limit(UpdateLevel::Check, false), Some(CLONE_TIMEOUT));
    }

    #[test]
    fn a_cache_path_git_would_split_is_refused() {
        let separator = if cfg!(windows) { ';' } else { ':' };
        let workdir = PathBuf::from(format!("/tmp/project{separator}1/cache"));
        assert!(git_command(false, &workdir).is_err());
        assert!(git_command(false, Path::new("/tmp/project/cache")).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn a_staged_subtree_keeps_what_its_links_point_at() {
        let mut archive = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        let mut add = |path: &str, kind: tar::EntryType, link: Option<&str>, data: &[u8]| {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(kind);
            header.set_size(data.len() as u64);
            header.set_mode(0o755);
            if let Some(link) = link {
                header.set_link_name(link).unwrap();
            }
            archive.append_data(&mut header, path, data).unwrap();
        };
        add(
            "repo-sha/shared/notes.md",
            tar::EntryType::Regular,
            None,
            b"shared",
        );
        add(
            "repo-sha/skills/a/SKILL.md",
            tar::EntryType::Regular,
            None,
            b"skill",
        );
        add(
            "repo-sha/skills/a/notes.md",
            tar::EntryType::Symlink,
            Some("../../shared/notes.md"),
            b"",
        );
        let tarball = archive.into_inner().unwrap().finish().unwrap();
        let source = parse_git_url("https://github.com/o/r/tree/main/skills").unwrap();

        let staging = tempfile::tempdir().unwrap();
        let content = stage_tarball(&tarball, staging.path(), &source).unwrap();
        let cache = tempfile::tempdir().unwrap();
        let entry = cache.path().join("entry");
        std::fs::rename(&content, &entry).unwrap();
        drop(staging);

        assert_eq!(
            std::fs::read_to_string(entry.join("a/notes.md")).unwrap(),
            "shared"
        );
    }

    #[test]
    fn copy_dir_recursive_creates_a_missing_destination() {
        let src = tempfile::tempdir().unwrap();
        std::fs::write(src.path().join("SKILL.md"), "skill").unwrap();

        let parent = tempfile::tempdir().unwrap();
        let dst = parent.path().join("owner--repo@main--subpath");
        copy_dir_recursive(src.path(), &dst).unwrap();

        assert_eq!(
            std::fs::read_to_string(dst.join("SKILL.md")).unwrap(),
            "skill"
        );
    }
}
