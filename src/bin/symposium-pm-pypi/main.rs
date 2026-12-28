//! Python dependency discovery for registry recommendations.
//! Both backends report the same PyPI identities over the SDK's stdio protocol.

mod environment;
mod options;
mod project;
mod requirements;
mod resolve;

use anyhow::Result;
use clap::Parser;
use options::Options;
use std::path::PathBuf;
use symposium_sdk::pm::{PackageId, PackageManager, ProjectInfo, UnvalidatedPlugin, UpdateLevel};
use tokio::sync::OnceCell;
use uv_normalize::PackageName;

struct PypiPm {
    options: Options,
    workspace: Option<PathBuf>,
    snapshot: OnceCell<Snapshot>,
}

struct Snapshot {
    info: ProjectInfo,
    deps: Result<Vec<PackageId>>,
}

impl PypiPm {
    // Either RPC can come first. Report the project even if a missing lock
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
        self.snapshot()
            .await?
            .deps
            .as_ref()
            .cloned()
            .map_err(|e| anyhow::anyhow!("{e:#}"))
    }

    async fn load_plugin(
        &self,
        _id: &PackageId,
        _update: UpdateLevel,
    ) -> Result<Vec<UnvalidatedPlugin>> {
        Ok(Vec::new())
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
