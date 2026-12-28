use crate::{
    options::{Backend, Options},
    project::Project,
};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::process::Command;
use uv_normalize::PackageName;
use uv_pep508::{MarkerEnvironment, Requirement, uv_pep440::Version};

#[derive(Debug, Deserialize)]
pub struct Environment {
    pub executable: PathBuf,
    pub markers: MarkerEnvironment,
    pub distributions: Vec<Distribution>,
    pub inputs: Vec<PathBuf>,
}

#[derive(Debug, Deserialize)]
pub struct Distribution {
    pub name: PackageName,
    pub version: String,
    pub payload: Option<PathBuf>,
    #[serde(default)]
    pub direct: bool,
    pub editable: Option<String>,
}

impl Environment {
    /// A unique matching installation can supply content for a locked index
    /// package. Direct installs (including editables) have a different origin.
    pub fn index_payload(&self, name: &PackageName, version: &Version) -> Option<PathBuf> {
        let mut matches = self.distributions.iter().filter(|d| d.name == *name);
        let dist = matches.next()?;
        if matches.next().is_some()
            || dist.direct
            || dist.version.parse::<Version>().ok()? != *version
        {
            return None;
        }
        dist.payload.clone()
    }
}

pub async fn output(command: &mut Command) -> Result<Vec<u8>> {
    command.kill_on_drop(true);
    let program = command
        .as_std()
        .get_program()
        .to_string_lossy()
        .into_owned();
    let output = tokio::time::timeout(Duration::from_secs(25), command.output())
        .await
        .with_context(|| format!("{program} timed out"))?
        .with_context(|| format!("running {program}"))?;
    ensure!(
        output.status.success(),
        "{program} failed: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(output.stdout)
}

/// An enclosing uv command may have selected another project. Both
/// interpreter discovery and export must use the root we reported.
pub fn uv(project: &Project, options: &Options) -> Command {
    let mut command = Command::new(&options.uv);
    command
        .current_dir(project.root())
        .env_remove("UV_PROJECT")
        .env_remove("UV_WORKING_DIR")
        .args(["--offline", "--no-python-downloads"]);
    command
}

fn venv_python(root: &Path) -> PathBuf {
    root.join(if cfg!(windows) {
        "Scripts/python.exe"
    } else {
        "bin/python"
    })
}

pub async fn inspect(
    project: &Project,
    options: &Options,
    deps: &[Requirement],
    inputs: &mut Vec<PathBuf>,
) -> Result<Environment> {
    let project_env = std::env::var_os("UV_PROJECT_ENVIRONMENT").unwrap_or_else(|| ".venv".into());
    let project_python = venv_python(&project.root().join(project_env));
    inputs.push(project_python.clone());
    // Preserve the path through a venv's symlink. Resolving it would run
    // the base interpreter outside the selected environment.
    let mut inspect_installed = true;
    let python = if let Some(path) = options
        .python
        .clone()
        .or_else(|| std::env::var_os("SYMPOSIUM_PYTHON").map(PathBuf::from))
    {
        path
    } else if project_python.is_file() {
        project_python
    } else if let Some(active) = std::env::var_os("VIRTUAL_ENV") {
        venv_python(Path::new(&active))
    } else if let Some(active) = std::env::var_os("CONDA_PREFIX") {
        PathBuf::from(active).join(if cfg!(windows) {
            "python.exe"
        } else {
            "bin/python"
        })
    } else if project.backend == Backend::Uv {
        // A system interpreter found only to evaluate markers does not
        // supply packages for this project.
        inspect_installed = false;
        let bytes = output(uv(project, options).args(["python", "find"])).await?;
        PathBuf::from(String::from_utf8(bytes)?.trim())
    } else {
        anyhow::bail!(
            "no Python environment found. Create .venv, activate an environment, or pass --python PATH"
        );
    };
    if python.is_absolute() {
        inputs.push(python.clone());
    }
    let mut command = Command::new(python);
    command
        .current_dir(project.root())
        .args(["-I", "-c", include_str!("inspect.py")]);
    if inspect_installed {
        command.args(deps.iter().map(|r| r.name.as_ref()));
    }
    let bytes = output(&mut command).await?;
    let mut env: Environment =
        serde_json::from_slice(&bytes).context("invalid Python metadata response")?;
    inputs.append(&mut env.inputs);
    Ok(env)
}
