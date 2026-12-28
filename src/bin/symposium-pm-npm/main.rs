//! The npm package manager, served over the SDK's stdio protocol.
#[path = "../common/plugin.rs"]
mod package_plugin;
mod project;

use anyhow::{Context, Result};
use project::{Package, Project};
use semver::{Version, VersionReq};
use symposium_sdk::pm::{
    FetchedPackage, PackageId, PackageManager, PluginListing, ProjectInfo, UnvalidatedPlugin,
    UpdateLevel,
};

struct Npm {
    project: Project,
}

impl Npm {
    fn package(&self, request: &PackageId) -> Result<Option<&Package>> {
        let exact = request.version.parse::<Version>().is_ok();
        let range = request.version.parse::<VersionReq>()?;
        Ok(self.project.dependencies()?.iter().find(|dep| {
            dep.id.pm == request.pm
                && dep.id.name == request.name
                && (request.version == "*"
                    || dep.id.version == request.version
                    || (!exact && range.matches(&dep.version)))
        }))
    }
}

#[async_trait::async_trait]
impl PackageManager for Npm {
    fn name(&self) -> &str {
        "npm"
    }

    async fn project_info(&self) -> Result<ProjectInfo> {
        Ok(self.project.info.clone())
    }

    async fn list_deps(&self) -> Result<Vec<PackageId>> {
        Ok(self
            .project
            .dependencies()?
            .iter()
            .map(|dep| dep.id.clone())
            .collect())
    }

    async fn active_plugins(&self, deps: &[PackageId]) -> Result<PluginListing> {
        let mut listing = PluginListing::complete(vec![]);
        let mut seen = std::collections::HashSet::new();
        for dep in self.project.dependencies()? {
            let id = &dep.id;
            if seen.insert(&id.name) && deps.contains(id) {
                match self.load_plugin(id, UpdateLevel::None).await {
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
        _update: UpdateLevel,
    ) -> Result<Vec<UnvalidatedPlugin>> {
        if let Some(dep) = self.package(id)?
            && let Some(root) = dep.installed()?
        {
            return Ok(root.load(&dep.id)?.into_iter().collect());
        }
        Ok(vec![])
    }

    async fn fetch(&self, id: &PackageId, _update: UpdateLevel) -> Result<FetchedPackage> {
        let dep = self
            .package(id)?
            .with_context(|| format!("no installed package for {id}"))?;
        let root = dep.installed()?.context("package is not installed")?;
        Ok(FetchedPackage {
            id: dep.id.clone(),
            root: root.path.clone(),
        })
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    symposium_sdk::pm::server::run(|params| async move {
        Ok(Npm {
            project: Project::discover(params.workspace.as_deref())?,
        })
    })
    .await
}
