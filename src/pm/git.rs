//! The git package manager: a registry instance backed by a git repository.
//!
//! A [`GitPm`] fronts one `[[registry]]` `git` entry. Once its repository is
//! fetched into the plugin-source cache it is just a directory, so the *reads*
//! ([`active_plugins`](PackageManager::active_plugins) / `load_plugin` /
//! `search` / `fetch`) delegate to an inner [`PathPm`] over that cache dir. The
//! git-specific part is [`refresh`](PackageManager::refresh): pulling the latest
//! content — which is exactly the operation a [`PathPm`] has no work to do for.

use anyhow::{Result, anyhow};
use symposium_install::UpdateLevel;
use symposium_install::git::{CACHE_META_FILENAME, GitCacheManager, PluginCacheMeta};

use super::{
    FetchedPackage, PackageId, PackageManager, PathPm, PluginInfo, PluginListing, RegistrySource,
    UnvalidatedPlugin,
};
use crate::config::REGISTRY_CACHE_SUBDIR;

/// A git-backed registry: a repository cached on disk, read as a directory.
pub struct GitPm {
    name: String,
    git_url: String,
    /// Whether this registry participates in unforced auto-refresh.
    /// Install context, used to build a [`GitCacheManager`] for refreshing.
    ctx: symposium_install::InstallContext,
    /// Reads delegate here — the cache directory the repository unpacks into.
    inner: std::result::Result<PathPm, String>,
}

impl GitPm {
    /// A git registry named `name` for `git_url`, cached under
    /// [`REGISTRY_CACHE_SUBDIR`].
    pub fn new(
        name: impl Into<String>,
        git_url: impl Into<String>,
        ctx: symposium_install::InstallContext,
    ) -> Self {
        let name = name.into();
        let git_url = git_url.into();
        let inner = GitCacheManager::new(&ctx, REGISTRY_CACHE_SUBDIR)
            .cache_path_for_registry_url(&git_url)
            .map(|content_dir| PathPm::new(name.clone(), content_dir))
            .map_err(|e| format!("{e:#}"));
        Self {
            name,
            git_url,
            ctx,
            inner,
        }
    }

    fn inner(&self) -> Result<&PathPm> {
        self.inner
            .as_ref()
            .map_err(|e| anyhow!("registry `{}`: {e}", self.name))
    }

    /// Where this registry's content comes from, for `plugin list`.
    pub fn source(&self) -> RegistrySource {
        let url = match &self.inner {
            Ok(_) => self.git_url.clone(),
            Err(_) => "<refused URL>".to_string(),
        };
        RegistrySource::Git { url }
    }
}

#[async_trait::async_trait]
impl PackageManager for GitPm {
    fn name(&self) -> &str {
        &self.name
    }

    /// The registry's entries, once it has been fetched; until then it cannot
    /// say what it offers, which is not the same as offering nothing.
    async fn active_plugins(&self, deps: &[PackageId]) -> Result<PluginListing> {
        let name = &self.name;
        let inner = self.inner()?;
        let fetched_commit = || {
            std::fs::read(inner.dir.join(CACHE_META_FILENAME))
                .ok()
                .and_then(|bytes| serde_json::from_slice::<PluginCacheMeta>(&bytes).ok())
                .map(|meta| meta.commit_sha)
        };
        let before = fetched_commit();
        if before.is_none() {
            anyhow::bail!(
                "registry `{name}` has not been fetched yet; run `symposium plugin sync {name}`"
            );
        }
        let listing = inner.active_plugins(deps).await?;
        if fetched_commit() != before {
            anyhow::bail!("registry `{name}` was updated while it was read; run the command again");
        }
        Ok(listing)
    }

    async fn load_plugin(
        &self,
        id: &PackageId,
        update: UpdateLevel,
    ) -> Result<Vec<UnvalidatedPlugin>> {
        self.inner()?.load_plugin(id, update).await
    }

    async fn search(&self, query: &str) -> Result<Vec<PluginInfo>> {
        self.inner()?.search(query).await
    }

    async fn fetch(&self, id: &PackageId, update: UpdateLevel) -> Result<FetchedPackage> {
        self.inner()?.fetch(id, update).await
    }

    /// Pull the repository at `update`.
    async fn refresh(&self, update: UpdateLevel) -> Result<bool> {
        GitCacheManager::new(&self.ctx, REGISTRY_CACHE_SUBDIR)
            .fetch_registry_url(&self.git_url, update)
            .await?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_resolves_a_cache_dir_and_reports_git_source() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = symposium_install::InstallContext::new(tmp.path().to_path_buf());
        let pm = GitPm::new(
            "symposium-recommendations",
            "https://github.com/symposium-dev/recommendations",
            ctx,
        );
        assert_eq!(pm.name(), "symposium-recommendations");
        match pm.source() {
            RegistrySource::Git { url } => {
                assert_eq!(url, "https://github.com/symposium-dev/recommendations");
            }
            RegistrySource::Path { .. } => panic!("expected a git registry source"),
        }
    }

    #[tokio::test]
    async fn a_cache_without_valid_metadata_reads_as_not_fetched() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = symposium_install::InstallContext::new(tmp.path().to_path_buf());
        let url = "git@gitlab.example.com:team/plugins.git";
        let dir = GitCacheManager::new(&ctx, REGISTRY_CACHE_SUBDIR)
            .cache_path_for_registry_url(url)
            .unwrap();
        let pm = GitPm::new("team", url, ctx);
        std::fs::create_dir_all(dir.join("plugin")).unwrap();
        std::fs::write(dir.join("plugin/SKILL.md"), "---\nname: plugin\n---\n").unwrap();

        assert!(pm.active_plugins(&[]).await.is_err());
        for meta in ["", "{}"] {
            std::fs::write(dir.join(CACHE_META_FILENAME), meta).unwrap();
            assert!(pm.active_plugins(&[]).await.is_err(), "{meta:?}");
        }
        std::fs::write(
            dir.join(CACHE_META_FILENAME),
            r#"{"commit_sha":"0","fetched_at":"2000-01-01T00:00:00Z","source_url":""}"#,
        )
        .unwrap();
        assert!(pm.active_plugins(&[]).await.is_ok());
    }
}
