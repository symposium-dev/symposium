//! Python dependencies and their Symposium plugins.
//! Both backends report the same PyPI identities over the SDK's stdio protocol.

mod archive;
mod artifact;
mod environment;
mod options;
mod plugin;
mod project;
mod requirements;
mod resolve;

use anyhow::{Context, Result};
use clap::Parser;
use options::Options;
use plugin::Root;
use resolve::{Content, Dependency};
use std::path::PathBuf;
use symposium_sdk::pm::{
    FetchedPackage, PackageId, PackageManager, PluginListing, ProjectInfo, UnvalidatedPlugin,
    UpdateLevel,
};
use tokio::sync::OnceCell;
use uv_normalize::PackageName;

struct PypiPm {
    options: Options,
    workspace: Option<PathBuf>,
    cache: PathBuf,
    _temporary: Option<tempfile::TempDir>,
    snapshot: OnceCell<Snapshot>,
}

struct Snapshot {
    info: ProjectInfo,
    deps: Result<Vec<Dependency>>,
}

impl PypiPm {
    // Any RPC can come first. Report the project even if a missing lock
    // or a broken environment prevents listing its dependencies.
    async fn snapshot(&self) -> Result<&Snapshot> {
        self.snapshot
            .get_or_try_init(|| async {
                let (mut info, project) =
                    project::discover(self.workspace.as_deref(), &self.options)?;
                let deps = match project {
                    Some(project) => {
                        resolve::resolve(&project, &self.options, &mut info.inputs).await
                    }
                    None => Ok(vec![]),
                };
                info.inputs.sort();
                info.inputs.dedup();
                Ok(Snapshot { info, deps })
            })
            .await
    }

    async fn package(
        &self,
        id: &PackageId,
        update: UpdateLevel,
    ) -> Result<Option<(PackageId, Root)>> {
        if id.pm != self.name() {
            return Ok(None);
        }
        let name: PackageName = id.name.parse()?;
        if let Some(dep) = self.dependencies().await?.iter().find(|d| d.name == name) {
            if !dep.matches_version(&id.version)? {
                return Ok(None);
            }
            let resolved = dep.id();
            let root = match &dep.content {
                Some(Content::Local(root)) => Some(root.clone()),
                Some(Content::Archive(file)) => file.open(&self.cache, &resolved, update).await?,
                None => None,
            };
            return Ok(root.map(|root| (resolved, root)));
        }
        Ok(None)
    }

    async fn dependencies(&self) -> Result<&[Dependency]> {
        self.snapshot()
            .await?
            .deps
            .as_deref()
            .map_err(|e| anyhow::anyhow!("{e:#}"))
    }
}

#[async_trait::async_trait]
impl PackageManager for PypiPm {
    fn name(&self) -> &str {
        "pypi"
    }

    fn canonical_name(&self, name: &str) -> String {
        name.parse::<PackageName>()
            .map(|n| n.to_string())
            .unwrap_or_else(|_| name.to_owned())
    }

    async fn project_info(&self) -> Result<ProjectInfo> {
        Ok(self.snapshot().await?.info.clone())
    }

    async fn list_deps(&self) -> Result<Vec<PackageId>> {
        Ok(self
            .dependencies()
            .await?
            .iter()
            .map(Dependency::id)
            .collect())
    }

    async fn active_plugins(&self, deps: &[PackageId]) -> Result<PluginListing> {
        let mut listing = PluginListing::complete(vec![]);
        for dep in self.dependencies().await? {
            let id = dep.id();
            if deps.contains(&id) {
                match self.load_plugin(&id, UpdateLevel::None).await {
                    Ok(plugins) => listing.plugins.extend(plugins),
                    Err(e) => listing.errors.push(format!("{id}: {e:#}")),
                }
            }
        }
        Ok(listing)
    }

    async fn load_plugin(
        &self,
        id: &PackageId,
        update: UpdateLevel,
    ) -> Result<Vec<UnvalidatedPlugin>> {
        let Some((id, root)) = self.package(id, update).await? else {
            return Ok(vec![]);
        };
        Ok(root.load(&id)?.into_iter().collect())
    }

    async fn fetch(&self, id: &PackageId, update: UpdateLevel) -> Result<FetchedPackage> {
        let (id, root) = self
            .package(id, update)
            .await?
            .with_context(|| format!("no local content for {id}"))?;
        Ok(FetchedPackage {
            id,
            root: root.path,
        })
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let options = Options::parse();
    symposium_sdk::pm::server::run(|params| async move {
        let (cache, temporary) = match params.cache_dir {
            Some(cache) => (cache, None),
            None => {
                let tmp = tempfile::tempdir()?;
                (tmp.path().to_owned(), Some(tmp))
            }
        };
        Ok(PypiPm {
            options,
            cache,
            _temporary: temporary,
            workspace: params.workspace,
            snapshot: OnceCell::new(),
        })
    })
    .await
}
