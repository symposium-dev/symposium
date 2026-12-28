//! Python dependencies and their local Symposium plugins.
//! Both backends report the same PyPI identities over the SDK's stdio protocol.

mod environment;
mod options;
mod plugin;
mod project;
mod requirements;
mod resolve;

use anyhow::Result;
use clap::Parser;
use options::Options;
use resolve::Dependency;
use std::path::PathBuf;
use symposium_sdk::pm::{
    PackageId, PackageManager, PluginListing, ProjectInfo, UnvalidatedPlugin, UpdateLevel,
};
use tokio::sync::OnceCell;
use uv_normalize::PackageName;

struct PypiPm {
    options: Options,
    workspace: Option<PathBuf>,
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
            if let Some(root) = &dep.root
                && deps.contains(&id)
            {
                match root.load(&id) {
                    Ok(Some(plugin)) => listing.plugins.push(plugin),
                    Ok(None) => {}
                    Err(e) => listing.errors.push(format!("{id}: {e:#}")),
                }
            }
        }
        Ok(listing)
    }

    async fn load_plugin(
        &self,
        id: &PackageId,
        _update: UpdateLevel,
    ) -> Result<Vec<UnvalidatedPlugin>> {
        if id.pm != self.name() {
            return Ok(vec![]);
        }
        let name = self.canonical_name(&id.name);
        for dep in self.dependencies().await? {
            if dep.name.as_ref() == name
                && let Some(root) = &dep.root
                && dep.matches_version(&id.version)?
            {
                return Ok(root.load(&dep.id())?.into_iter().collect());
            }
        }
        Ok(vec![])
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let options = Options::parse();
    symposium_sdk::pm::server::run(|params| async move {
        Ok(PypiPm {
            options,
            workspace: params.workspace,
            snapshot: OnceCell::new(),
        })
    })
    .await
}
