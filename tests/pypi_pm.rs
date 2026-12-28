//! Exercise the Python PM over stdio without requiring a Python installation.
//! tests/pypi/check.py covers uv and pip resolution with real interpreters.

use std::{fs, path::Path};
use symposium::pm::{DependencyFormat, PackageManager, RemotePm, RemotePmCommand};

fn pypi(root: &Path) -> RemotePm {
    RemotePm::new(
        "pypi",
        RemotePmCommand::new(env!("CARGO_BIN_EXE_symposium-pm-pypi"))
            .workspace(Some(root.to_owned()))
            .arg("--python")
            .arg(root.join("missing-python").display().to_string()),
    )
}

/// Configuration names have to compare equal even when the project cannot
/// be read. Otherwise a broken manifest could bypass a disable entry.
#[tokio::test]
async fn normalization_does_not_require_discovery() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    fs::write(tmp.path().join("pyproject.toml"), "[project")?;
    let pm = pypi(tmp.path());
    assert_eq!(
        pm.canonical_names(&["Demo_._Name".into(), "demo-name".into()])
            .await?,
        ["demo-name", "demo-name"]
    );
    assert!(pm.project_info().await.is_err());
    Ok(())
}

/// General Python guidance applies before an environment exists. Even a
/// failed dependency lookup must preserve the root for project(pypi).
#[tokio::test]
async fn project_identity_is_independent_of_resolution() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = dunce::canonicalize(tmp.path())?;
    let nested = root.join("src");
    fs::create_dir(&nested)?;
    let manifest = root.join("pyproject.toml");
    let absent = pypi(&nested).project_info().await?;
    assert!(absent.root.is_none());
    assert!(absent.inputs.contains(&manifest));

    fs::write(&manifest, "[project]\nname='example'\n")?;
    let pm = pypi(&nested);
    assert!(pm.list_deps().await?.is_empty());
    let info = pm.project_info().await?;
    assert_eq!(info.root.as_ref(), Some(&root));
    assert_eq!(info.dependency_format, DependencyFormat::Python);

    fs::write(
        manifest,
        "[project]\nname='example'\ndependencies=['httpx']\n",
    )?;
    let pm = pypi(&nested);
    assert!(pm.list_deps().await.is_err());
    assert_eq!(pm.project_info().await?.root, Some(root));
    Ok(())
}
