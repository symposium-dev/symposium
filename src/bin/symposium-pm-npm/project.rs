//! Resolve direct dependencies at their locked installation locations.

use crate::{package_plugin::Root, registry::Tarball};
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};
use symposium_sdk::{
    pm::{PackageId, ProjectInfo},
    predicate::{Dependency, Predicate, parse_dep_atom},
};

pub struct Package {
    pub id: PackageId,
    pub version: semver::Version,
    installed: Result<Option<Root>>,
    pub tarball: Option<Tarball>,
}

impl Package {
    pub fn installed(&self) -> Result<Option<&Root>> {
        self.installed
            .as_ref()
            .map(Option::as_ref)
            .map_err(|e| anyhow::anyhow!("{e:#}"))
    }
}

pub struct Project {
    pub info: ProjectInfo,
    pub reserved: BTreeSet<String>,
    // A stale lock must fail list_deps without hiding project(npm).
    deps: Result<Vec<Package>>,
}

impl Project {
    pub fn dependencies(&self) -> Result<&[Package]> {
        self.deps.as_deref().map_err(|e| anyhow::anyhow!("{e:#}"))
    }

    pub fn discover(start: Option<&Path>) -> Result<Self> {
        let mut info = ProjectInfo::default();
        let mut reserved = BTreeSet::new();
        let Some((root, packages)) = find_workspace(start, &mut info.inputs)? else {
            return Ok(Self {
                info,
                reserved,
                deps: Ok(vec![]),
            });
        };
        info.local_packages = packages.keys().cloned().collect();
        info.root = Some(root.clone());
        let deps = resolve(&root, packages, &mut info.inputs, &mut reserved);
        info.inputs.sort();
        info.inputs.dedup();
        Ok(Self {
            info,
            deps,
            reserved,
        })
    }
}

fn read(file: &Path) -> Result<Value> {
    let data = fs::read(file).with_context(|| format!("reading {}", file.display()))?;
    let json: Value =
        serde_json::from_slice(&data).with_context(|| format!("parsing {}", file.display()))?;
    ensure!(json.is_object(), "expected an object in {}", file.display());
    Ok(json)
}

type Packages = BTreeMap<PathBuf, Value>;

fn find_workspace(
    start: Option<&Path>,
    inputs: &mut Vec<PathBuf>,
) -> Result<Option<(PathBuf, Packages)>> {
    let Some(start) = start else { return Ok(None) };
    let mut nearest: Option<(PathBuf, Packages)> = None;
    let start = dunce::canonicalize(start)?;
    for dir in start.ancestors() {
        let file = dir.join("package.json");
        inputs.push(file.clone());
        if !file.try_exists()? {
            continue;
        }
        let manifest = read(&file)?;
        if manifest["workspaces"].is_null() && nearest.is_some() {
            continue;
        }
        // A parent managed by another tool can use a workspace syntax
        // npm does not understand. Only an independent npm lock takes priority.
        if manifest["packageManager"]
            .as_str()
            .is_some_and(|pm| !pm.starts_with("npm@"))
        {
            return Ok(nearest.filter(|(path, _)| {
                path.join("package-lock.json").is_file()
                    || path.join("npm-shrinkwrap.json").is_file()
            }));
        }
        let mut packages = Packages::new();
        if !manifest["workspaces"].is_null() {
            let members = members(dir, &manifest["workspaces"], inputs)?;
            if nearest
                .as_ref()
                .is_some_and(|(path, _)| !members.contains(path))
            {
                continue;
            }
            for member in members {
                packages.insert(member.clone(), read(&member.join("package.json"))?);
            }
        }
        packages.insert(dir.to_owned(), manifest);
        if packages.len() > 1 {
            return Ok(Some((dir.to_owned(), packages)));
        }
        nearest = Some((dir.to_owned(), packages));
    }
    Ok(nearest)
}

// Expand one component at a time. Watch each parent so adding a member
// invalidates the snapshot even before it has a lockfile entry.
fn members(
    root: &Path,
    workspaces: &Value,
    inputs: &mut Vec<PathBuf>,
) -> Result<BTreeSet<PathBuf>> {
    let patterns = workspaces
        .as_array()
        .or_else(|| workspaces["packages"].as_array())
        .context("invalid workspaces")?;
    let mut members = BTreeSet::new();
    for value in patterns {
        let pattern = value.as_str().context("invalid workspace pattern")?;
        let mut dirs = vec![root.to_owned()];
        for part in pattern
            .trim_start_matches("./")
            .trim_end_matches('/')
            .split('/')
        {
            ensure!(
                !matches!(part, "" | "." | ".." | "node_modules")
                    && !part.starts_with('!')
                    && !part.contains("**")
                    && !part.contains(['\\', ':', '{', '}']),
                "unsupported workspace pattern {pattern:?}"
            );
            let component = glob::Pattern::new(part)?;
            let mut children = vec![];
            for dir in dirs {
                inputs.push(dir.clone());
                for child in fs::read_dir(dir)? {
                    let child = child?;
                    let name = child.file_name();
                    if name != "node_modules"
                        && name != ".git"
                        && name.to_str().is_some_and(|s| {
                            component.matches_with(
                                s,
                                glob::MatchOptions {
                                    require_literal_leading_dot: true,
                                    ..glob::MatchOptions::new()
                                },
                            )
                        })
                        && child.file_type()?.is_dir()
                    {
                        children.push(child.path());
                    }
                }
            }
            dirs = children;
        }
        for dir in dirs {
            let file = dir.join("package.json");
            inputs.push(file.clone());
            if file.try_exists()? {
                members.insert(dir);
            }
        }
    }
    Ok(members)
}

fn resolve(
    root: &Path,
    packages: Packages,
    inputs: &mut Vec<PathBuf>,
    reserved: &mut BTreeSet<String>,
) -> Result<Vec<Package>> {
    let shrinkwrap = root.join("npm-shrinkwrap.json");
    let lockfile = root.join("package-lock.json");
    inputs.extend([shrinkwrap.clone(), lockfile.clone()]);
    let file = if shrinkwrap.try_exists()? {
        shrinkwrap
    } else {
        lockfile
    };
    let lock = if file.try_exists()? {
        let lock = read(&file)?;
        ensure!(
            matches!(lock["lockfileVersion"].as_u64(), Some(2 | 3)) && lock["packages"].is_object(),
            "expected npm lockfile version 2 or 3 in {}",
            file.display()
        );
        Some(lock)
    } else {
        None
    };
    let mut deps = BTreeMap::new();
    for (dir, manifest) in &packages {
        if let Some(name) = manifest["name"].as_str() {
            reserved.insert(name.to_owned());
        }
        let relative = dir.strip_prefix(root)?;
        let location = relative
            .to_str()
            .context("non-UTF8 npm package path")?
            .replace('\\', "/");
        let entry = lock.as_ref().map(|lock| &lock["packages"][&location]);
        for name in direct_names(manifest, entry)? {
            validate_name(name)?;
            reserved.insert(name.to_owned());
            let locked = &lock
                .as_ref()
                .context("missing npm lockfile, run npm install")?["packages"];
            // npm hoists a package to the nearest compatible ancestor.
            let entry = relative.ancestors().find_map(|parent| {
                let key = parent
                    .join("node_modules")
                    .join(name)
                    .to_str()?
                    .replace('\\', "/");
                locked.get(&key).map(|entry| (key, entry))
            });
            let Some((key, entry)) = entry else {
                if !manifest["optionalDependencies"][name].is_null()
                    || manifest["peerDependenciesMeta"][name]["optional"] == true
                {
                    continue;
                }
                bail!("missing {name} in {}", file.display());
            };
            let linked = entry["link"] == true;
            let entry = if linked {
                let target = entry["resolved"]
                    .as_str()
                    .context("missing npm link target")?;
                if packages.contains_key(&root.join(target)) {
                    continue;
                }
                &locked[target]
            } else {
                entry
            };
            let version = entry["version"]
                .as_str()
                .with_context(|| format!("missing version of {name}"))?;
            let published = entry["name"].as_str().unwrap_or(name);
            validate_name(published)?;
            reserved.insert(published.to_owned());
            let parsed = semver::Version::parse(version)
                .with_context(|| format!("invalid version for {published}"))?;
            // The first offer for a name is the one the user reviews.
            // Resolve an unversioned load to that same release.
            let key_order = (published.to_owned(), Reverse(parsed.clone()));
            let dep = deps.entry(key_order).or_insert_with(|| Package {
                id: PackageId::new("npm", published, version),
                version: parsed,
                installed: Ok(None),
                tarball: if linked {
                    None
                } else {
                    Tarball::parse(&entry["resolved"], &entry["integrity"])
                },
            });
            if !linked && !matches!(dep.installed, Ok(Some(_))) {
                dep.installed = installed(&root.join(key), &dep.id, inputs);
            }
        }
    }
    Ok(deps.into_values().collect())
}

fn installed(path: &Path, id: &PackageId, inputs: &mut Vec<PathBuf>) -> Result<Option<Root>> {
    let manifest = path.join("package.json");
    inputs.push(manifest.clone());
    if !manifest.try_exists()? || dunce::canonicalize(&manifest)? != manifest {
        return Ok(None);
    }
    // A lock can be newer than node_modules. Never attribute an old
    // installation (or the previous target of an alias) to the locked id.
    let package = read(&manifest)?;
    if package["name"] != id.name || package["version"] != id.version {
        return Ok(None);
    }
    Ok(Some(Root::new(path.to_owned(), None, inputs)))
}

// These names become node_modules paths. Require exactly one package name,
// without a PM prefix, wildcard or version requirement.
pub fn validate_name(name: &str) -> Result<()> {
    ensure!(
        parse_dep_atom(name)? == Predicate::DependsOn(Dependency::named(name)),
        "invalid npm package name {name:?}"
    );
    Ok(())
}

fn declarations<'a>(manifest: &'a Value, field: &str) -> Result<BTreeMap<&'a str, &'a str>> {
    let mut deps = BTreeMap::new();
    if let Some(value) = manifest.get(field) {
        for (name, spec) in value
            .as_object()
            .with_context(|| format!("invalid {field}"))?
        {
            // npm drops a production dependency overridden by an optional one.
            if field == "dependencies" && manifest["optionalDependencies"].get(name).is_some() {
                continue;
            }
            deps.insert(
                name.as_str(),
                spec.as_str()
                    .with_context(|| format!("invalid requirement for {name}"))?,
            );
        }
    }
    Ok(deps)
}

fn direct_names<'a>(manifest: &'a Value, entry: Option<&Value>) -> Result<BTreeSet<&'a str>> {
    let mut names = BTreeSet::new();
    for field in [
        "dependencies",
        "devDependencies",
        "optionalDependencies",
        "peerDependencies",
    ] {
        let declared = declarations(manifest, field)?;
        if let Some(entry) = entry {
            ensure!(
                declarations(entry, field)? == declared,
                "stale npm lockfile ({field}), run npm install"
            );
        }
        names.extend(declared.into_keys());
    }
    Ok(names)
}
