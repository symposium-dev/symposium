//! The npm package manager, served over the SDK's stdio protocol.
mod project;

use anyhow::Result;
use project::Project;
use symposium_sdk::pm::{PackageId, PackageManager, ProjectInfo, UnvalidatedPlugin, UpdateLevel};

struct Npm {
    project: Project,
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
        Ok(self.project.dependencies()?.to_vec())
    }

    async fn load_plugin(
        &self,
        _id: &PackageId,
        _update: UpdateLevel,
    ) -> Result<Vec<UnvalidatedPlugin>> {
        Ok(vec![])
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
