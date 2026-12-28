use crate::{
    artifact::{Artifact, File},
    environment::{self, Distribution, Environment},
    options::{Backend, Options},
    plugin::Root,
    project::Project,
    requirements::Requirements,
};
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use std::path::PathBuf;
use symposium_sdk::pm::PackageId;
use uv_normalize::PackageName;
use uv_pep508::{
    MarkerTree, Requirement, VersionOrUrl,
    uv_pep440::{Version, VersionSpecifiers},
};

pub struct Dependency {
    pub name: PackageName,
    pub version: Version,
    pub content: Option<Content>,
}

pub enum Content {
    Local(Root),
    Archive(Artifact),
}

impl Dependency {
    pub fn id(&self) -> PackageId {
        PackageId::new("pypi", self.name.to_string(), self.version.to_string())
    }

    fn installed(dist: Distribution, inputs: &mut Vec<PathBuf>) -> Result<Self> {
        let version = dist.version.parse()?;
        let root = if let Some(url) = dist.editable {
            // Editable origins can outlive the checkout, or refer to a legacy
            // project with no [project] table. Its installed version still
            // counts even when we cannot verify a source tree for plugins.
            url::Url::parse(&url)
                .ok()
                .and_then(|url| url.to_file_path().ok())
                .and_then(|path| Root::source(path, &dist.name, Some(&version), inputs).ok())
                .map(|(_, root)| root)
        } else {
            dist.payload.map(|path| Root::wheel(path, inputs))
        };
        Ok(Self {
            name: dist.name,
            version,
            content: root.map(Content::Local),
        })
    }
}

/// A PM request can carry either a resolved version or a Python requirement.
pub enum Requested {
    Exact(Version),
    Range(VersionSpecifiers),
}

impl Requested {
    pub fn parse(value: &str) -> Result<Self> {
        if value == symposium_sdk::pm::ANY_VERSION {
            return Ok(Self::Range(VersionSpecifiers::default()));
        }
        // Core pins audit lookups with a single "=".
        if let Ok(version) = value.strip_prefix('=').unwrap_or(value).parse() {
            return Ok(Self::Exact(version));
        }
        Ok(Self::Range(value.parse()?))
    }

    pub fn matches(&self, version: &Version) -> bool {
        match self {
            Self::Exact(v) => v == version,
            Self::Range(spec) => spec.contains(version),
        }
    }

    pub fn allows_prerelease(&self) -> bool {
        match self {
            Self::Exact(v) => v.any_prerelease(),
            Self::Range(spec) => spec
                .iter()
                .any(|s| s.has_lower_bound() && s.any_prerelease()),
        }
    }
}

pub async fn resolve(
    project: &Project,
    options: &Options,
    inputs: &mut Vec<PathBuf>,
    reserved: &mut Vec<PackageName>,
) -> Result<Vec<Dependency>> {
    let Requirements {
        direct: mut deps,
        constraints,
    } = project.declarations(options, inputs)?;
    // Never send a workspace member or an inactive direct requirement
    // to the public registry just because it isn't in the resolved set.
    reserved.extend(project.packages().filter_map(|p| p.name.clone()));
    reserved.extend(deps.iter().map(|r| r.name.clone()));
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
    let mut available = match project.backend {
        Backend::Uv => locked(project, options, &env, &deps, inputs).await?,
        Backend::Environment => env
            .distributions
            .into_iter()
            .filter(|dist| deps.iter().any(|req| req.name == dist.name))
            .map(|dist| Dependency::installed(dist, inputs))
            .collect::<Result<_>>()?,
        Backend::Auto => unreachable!("backend selected at discovery"),
    };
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
        let version = &candidate.version;
        for requirement in
            std::iter::once(req).chain(constraints.iter().filter(|r| {
                r.name == req.name && r.evaluate_markers(&env.markers, &options.extras)
            }))
        {
            match &requirement.version_or_url {
                Some(VersionOrUrl::VersionSpecifier(spec)) => ensure!(
                    spec.contains(version),
                    "{} resolved to {version}, which does not satisfy {spec}",
                    req.name
                ),
                Some(VersionOrUrl::Url(_)) if project.backend == Backend::Environment => {
                    bail!("direct URL requirements are unsupported for installed distributions")
                }
                _ => {}
            }
        }
    }
    available.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(available)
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
    version: Option<Version>,
    directory: Option<Directory>,
    index: Option<String>,
    #[serde(default)]
    wheels: Vec<File>,
    sdist: Option<File>,
    archive: Option<File>,
    marker: Option<MarkerTree>,
    requires_python: Option<VersionSpecifiers>,
}

#[derive(Deserialize)]
struct Directory {
    path: PathBuf,
}

async fn locked(
    project: &Project,
    options: &Options,
    env: &Environment,
    deps: &[Requirement],
    inputs: &mut Vec<PathBuf>,
) -> Result<Vec<Dependency>> {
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
        let (version, content) = if let Some(directory) = package.directory {
            let (version, root) = Root::source(
                project.root().join(directory.path),
                &package.name,
                package.version.as_ref(),
                inputs,
            )?;
            (version, Some(Content::Local(root)))
        } else {
            let version = package
                .version
                .with_context(|| format!("{} has no exact locked version", package.name))?;
            let content = if package.index.is_some()
                && let Some(dist) = env.installed_index(&package.name, &version)
            {
                // An installed distribution without a plugin is authoritative too.
                dist.payload
                    .clone()
                    .map(|path| Content::Local(Root::wheel(path, inputs)))
            } else {
                let files = package
                    .wheels
                    .into_iter()
                    .chain(package.sdist)
                    .chain(package.archive);
                let artifact = Artifact::select(files, Some(project.root()));
                inputs.extend(artifact.as_ref().and_then(Artifact::local_path));
                artifact.map(Content::Archive)
            };
            (version, content)
        };
        available.push(Dependency {
            name: package.name,
            version,
            content,
        });
    }
    Ok(available)
}
