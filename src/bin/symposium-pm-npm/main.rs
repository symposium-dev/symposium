//! The npm package manager, served over the SDK's stdio protocol.
#[path = "../common/archive.rs"]
mod package_archive;
#[path = "../common/plugin.rs"]
mod package_plugin;
mod project;
mod registry;

use anyhow::{Context, Result};
use clap::Parser;
use package_plugin::Root;
use project::Project;
use registry::Registry;
use semver::{Version, VersionReq};
use symposium_sdk::pm::{
    FetchedPackage, PackageId, PackageManager, PluginInfo, PluginListing, ProjectInfo,
    UnvalidatedPlugin, UpdateLevel,
};

#[derive(Parser)]
struct Options {
    /// Registry for companion packages and allowed origin for locked tarballs.
    #[arg(long, default_value = "https://registry.npmjs.org/")]
    registry: url::Url,
}

struct Npm {
    project: Project,
    registry: Registry,
}

enum Requested {
    Any,
    Exact(Version),
    Range(VersionReq),
}

impl Requested {
    fn parse(value: &str) -> Result<Self> {
        if value == "*" {
            return Ok(Self::Any);
        }
        if let Ok(version) = value.parse() {
            return Ok(Self::Exact(version));
        }
        Ok(Self::Range(value.parse()?))
    }

    fn matches(&self, version: &Version) -> bool {
        match self {
            Self::Any => true,
            Self::Exact(v) => v == version,
            Self::Range(range) => range.matches(version),
        }
    }
}

impl Npm {
    async fn package(
        &self,
        id: &PackageId,
        update: UpdateLevel,
    ) -> Result<Option<(PackageId, Root)>> {
        if id.pm != self.name() {
            return Ok(None);
        }
        project::validate_name(&id.name)?;
        let request = Requested::parse(&id.version)?;
        if let Some(dep) = self
            .project
            .dependencies()?
            .iter()
            .find(|d| d.id.name == id.name && request.matches(&d.version))
        {
            let root = if let Some(root) = dep.installed()? {
                Some(root.clone())
            } else if let Some(file) = &dep.tarball {
                self.registry.open(file, &dep.id, update).await?
            } else {
                None
            };
            return Ok(root.map(|root| (dep.id.clone(), root)));
        }
        if self.project.reserved.contains(&id.name) {
            return Ok(None);
        }
        self.registry.package(&id.name, &request, update).await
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
        update: UpdateLevel,
    ) -> Result<Vec<UnvalidatedPlugin>> {
        let package = match self.package(id, update).await {
            Err(e) if update == UpdateLevel::Check => {
                Some(self.package(id, UpdateLevel::None).await?.ok_or(e)?)
            }
            result => result?,
        };
        let Some((id, root)) = package else {
            return Ok(vec![]);
        };
        Ok(root.load(&id)?.into_iter().collect())
    }

    async fn search(&self, query: &str) -> Result<Vec<PluginInfo>> {
        if project::validate_name(query).is_err()
            || self.project.dependencies().is_err()
            || self.project.reserved.contains(query)
        {
            return Ok(vec![]);
        }
        Ok(self
            .registry
            .search(query)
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
        Ok(Npm {
            project: Project::discover(params.workspace.as_deref())?,
            registry: Registry::new(options.registry, params.cache_dir)?,
        })
    })
    .await
}
