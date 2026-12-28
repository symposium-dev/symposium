//! Python dependencies and their Symposium plugins.
//! Both backends report the same PyPI identities over the SDK's stdio protocol.

mod archive;
mod artifact;
mod environment;
mod options;
#[path = "../common/archive.rs"]
mod package_archive;
#[path = "../common/plugin.rs"]
mod package_plugin;
mod plugin;
mod project;
mod registry;
mod requirements;
mod resolve;

use anyhow::{Context, Result};
use clap::Parser;
use options::Options;
use plugin::Root;
use resolve::{Content, Dependency, Requested};
use std::path::PathBuf;
use symposium_sdk::pm::{
    FetchedPackage, PackageId, PackageManager, PluginInfo, PluginListing, ProjectInfo,
    UnvalidatedPlugin, UpdateLevel,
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
    reserved: Vec<PackageName>,
}

impl PypiPm {
    // Any RPC can come first. Report the project even if a missing lock
    // or a broken environment prevents listing its dependencies.
    async fn snapshot(&self) -> Result<&Snapshot> {
        self.snapshot
            .get_or_try_init(|| async {
                let (mut info, project) =
                    project::discover(self.workspace.as_deref(), &self.options)?;
                let mut reserved = vec![];
                let deps = match project {
                    Some(project) => {
                        resolve::resolve(&project, &self.options, &mut info.inputs, &mut reserved)
                            .await
                    }
                    None => Ok(vec![]),
                };
                info.inputs.sort();
                info.inputs.dedup();
                Ok(Snapshot {
                    info,
                    deps,
                    reserved,
                })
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
        let request = Requested::parse(&id.version)?;
        if let Some(dep) = self.dependencies().await?.iter().find(|d| d.name == name) {
            if !request.matches(&dep.version) {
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
        if self.snapshot().await?.reserved.contains(&name) {
            return Ok(None);
        }
        registry::package(&self.options.registry, &name, &request, &self.cache, update).await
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
        // A failed refresh must not turn a working plugin into a removal
        // during SessionStart. A successful lookup with no match still does.
        let (id, root) = match self.package(id, update).await {
            Ok(Some(package)) => package,
            Ok(None) => return Ok(vec![]),
            Err(e) if update == UpdateLevel::Check => {
                self.package(id, UpdateLevel::None).await?.ok_or(e)?
            }
            Err(e) => return Err(e),
        };
        Ok(root.load(&id)?.into_iter().collect())
    }

    async fn search(&self, query: &str) -> Result<Vec<PluginInfo>> {
        let Ok(name) = query.parse::<PackageName>() else {
            return Ok(vec![]);
        };
        let snapshot = self.snapshot().await?;
        if snapshot.deps.is_err() || snapshot.reserved.contains(&name) {
            return Ok(vec![]);
        }
        Ok(registry::search(&self.options.registry, &name)
            .await?
            .map(PluginInfo::from_id)
            .into_iter()
            .collect())
    }

    async fn fetch(&self, id: &PackageId, update: UpdateLevel) -> Result<FetchedPackage> {
        let (id, root) = self
            .package(id, update)
            .await?
            .with_context(|| format!("no package content for {id}"))?;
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
