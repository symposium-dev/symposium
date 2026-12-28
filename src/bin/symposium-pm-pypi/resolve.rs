use crate::{
    environment::{self, Distribution, Environment},
    options::{Backend, Options},
    project::Project,
    requirements::Requirements,
};
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use std::{collections::BTreeMap, path::PathBuf};
use symposium_sdk::pm::PackageId;
use uv_normalize::PackageName;
use uv_pep508::{
    MarkerTree, Requirement, VersionOrUrl,
    uv_pep440::{Version, VersionSpecifiers},
};

pub async fn resolve(
    project: &Project,
    options: &Options,
    inputs: &mut Vec<PathBuf>,
) -> Result<Vec<PackageId>> {
    let Requirements {
        direct: mut deps,
        constraints,
    } = project.declarations(options, inputs)?;
    if deps.is_empty() {
        return Ok(vec![]);
    }

    let env = environment::inspect(project, options, &deps, inputs).await?;
    for spec in project
        .packages()
        .filter_map(|p| p.requires_python.as_ref())
    {
        check_python(spec, &env)?;
    }
    deps.retain(|r| r.evaluate_markers(&env.markers, &options.extras));
    let available = match project.backend {
        Backend::Uv => locked(project, options, &env, &deps).await?,
        Backend::Environment => env.distributions,
        Backend::Auto => unreachable!("backend selected at discovery"),
    };
    let mut selected = BTreeMap::new();
    for req in &deps {
        let mut candidates = available.iter().filter(|p| p.name == req.name);
        let candidate = candidates.next().with_context(|| {
            format!(
                "no selected version for {}. Check the lock or installed packages",
                req.name
            )
        })?;
        ensure!(
            candidates.next().is_none(),
            "ambiguous resolution for {}",
            req.name
        );
        let version: Version = candidate.version.parse()?;
        for requirement in
            std::iter::once(req).chain(constraints.iter().filter(|r| {
                r.name == req.name && r.evaluate_markers(&env.markers, &options.extras)
            }))
        {
            match &requirement.version_or_url {
                Some(VersionOrUrl::VersionSpecifier(spec)) => ensure!(
                    spec.contains(&version),
                    "{} resolved to {version}, which does not satisfy {spec}",
                    req.name
                ),
                Some(VersionOrUrl::Url(_)) if project.backend == Backend::Environment => {
                    bail!("direct URL requirements are unsupported for installed distributions")
                }
                _ => {}
            }
        }
        selected.insert(
            &req.name,
            PackageId::new("pypi", req.name.to_string(), version.to_string()),
        );
    }
    Ok(selected.into_values().collect())
}

fn check_python(spec: &VersionSpecifiers, env: &Environment) -> Result<()> {
    ensure!(
        spec.contains(&env.markers.python_full_version().version),
        "selected Python does not satisfy {spec}"
    );
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
struct Lock {
    lock_version: String,
    requires_python: Option<VersionSpecifiers>,
    environments: Option<Vec<MarkerTree>>,
    #[serde(default)]
    packages: Vec<LockedPackage>,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
struct LockedPackage {
    name: PackageName,
    version: Option<String>,
    marker: Option<MarkerTree>,
    requires_python: Option<VersionSpecifiers>,
}

async fn locked(
    project: &Project,
    options: &Options,
    env: &Environment,
    deps: &[Requirement],
) -> Result<Vec<Distribution>> {
    ensure!(
        project.root().join("uv.lock").is_file(),
        "uv.lock is missing; run uv lock before syncing Symposium"
    );
    let mut command = environment::uv(project, options);
    command
        .args([
            "export",
            "--locked",
            "--no-build",
            "--format",
            "pylock.toml",
            "--all-packages",
            "--no-default-groups",
            "--python",
        ])
        .arg(&env.executable);
    for group in project.selected_groups(options) {
        command.arg("--group").arg(group.as_ref());
    }
    for extra in &options.extras {
        command.arg("--extra").arg(extra.as_ref());
    }
    let bytes = environment::output(&mut command)
        .await
        .context("cannot read the locked uv project; run uv lock explicitly to refresh it")?;
    let lock: Lock = toml::from_str(std::str::from_utf8(&bytes)?)?;
    ensure!(
        lock.lock_version == "1.0",
        "unsupported pylock format version"
    );
    if let Some(spec) = &lock.requires_python {
        check_python(spec, env)?;
    }
    if let Some(markers) = lock.environments {
        ensure!(
            markers.iter().any(|m| m.evaluate(&env.markers, &[])),
            "selected Python is outside the lock's environments"
        );
    }
    let mut available = vec![];
    for package in lock.packages {
        if !deps.iter().any(|r| r.name == package.name)
            || package
                .marker
                .is_some_and(|m| !m.evaluate(&env.markers, &[]))
        {
            continue;
        }
        if let Some(spec) = &package.requires_python {
            check_python(spec, env)?;
        }
        let version = package
            .version
            .with_context(|| format!("{} has no exact locked version", package.name))?;
        available.push(Distribution {
            name: package.name,
            version,
        });
    }
    Ok(available)
}
