//! Project discovery and the selection of direct dependencies.
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use symposium_sdk::pm::{DependencyFormat, ProjectInfo};
use uv_normalize::{DEV_DEPENDENCIES, DefaultGroups, ExtraName, GroupName, PackageName};
use uv_pep508::{Requirement, uv_pep440::VersionSpecifiers};

use crate::{
    options::{Backend, Options},
    requirements::Requirements,
};

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
struct Manifest {
    project: Option<Metadata>,
    dependency_groups: BTreeMap<GroupName, Vec<GroupEntry>>,
    tool: Tool,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct Metadata {
    pub name: Option<PackageName>,
    pub requires_python: Option<VersionSpecifiers>,
    dependencies: Vec<Requirement>,
    optional_dependencies: BTreeMap<ExtraName, Vec<Requirement>>,
    dynamic: Vec<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum GroupEntry {
    Requirement(Requirement),
    Include {
        #[serde(rename = "include-group")]
        group: GroupName,
    },
}

#[derive(Default, Deserialize)]
struct Tool {
    uv: Option<Uv>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
struct Uv {
    managed: Option<bool>,
    default_groups: Option<DefaultGroups>,
    dev_dependencies: Vec<Requirement>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Workspace {
    members: Vec<String>,
    exclude: Vec<String>,
}

impl Manifest {
    fn read(path: &Path) -> Result<Self> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }

    fn add_group(
        &self,
        group: &GroupName,
        visiting: &mut HashSet<GroupName>,
        deps: &mut Vec<Requirement>,
    ) -> Result<()> {
        ensure!(
            visiting.insert(group.clone()),
            "dependency-group include cycle at {group}"
        );
        let entries = self
            .dependency_groups
            .get(group)
            .with_context(|| format!("unknown dependency group {group}"))?;
        for entry in entries {
            match entry {
                GroupEntry::Requirement(req) => deps.push(req.clone()),
                GroupEntry::Include { group } => self.add_group(group, visiting, deps)?,
            }
        }
        visiting.remove(group);
        Ok(())
    }
}

pub struct Project {
    root: PathBuf,
    pub backend: Backend,
    manifest: Manifest,
    members: Vec<Metadata>,
}

/// Also track absent candidates so hooks can notice a Python project
/// appearing alongside a project discovered by another PM.
pub fn discover(start: Option<&Path>, options: &Options) -> Result<(ProjectInfo, Option<Project>)> {
    let Some(start) = start else {
        return Ok((ProjectInfo::default(), None));
    };
    ensure!(
        options.requirements.iter().all(|file| file.is_relative()),
        "--requirements paths must be relative to the project root"
    );
    let start = dunce::canonicalize(start)?;
    let mut inputs = Vec::new();
    let mut chosen: Option<(PathBuf, toml::Table)> = None;
    let mut member_paths = BTreeSet::new();
    for dir in start.ancestors() {
        let path = dir.join("pyproject.toml");
        let requirements = dir.join("requirements.txt");
        inputs.extend([path.clone(), requirements.clone()]);
        let explicit: Vec<_> = options
            .requirements
            .iter()
            .map(|file| dir.join(file))
            .collect();
        let has_requirements = requirements.is_file() || explicit.iter().any(|p| p.is_file());
        inputs.extend(explicit);
        let table = if path.is_file() {
            let text = std::fs::read_to_string(&path)
                .with_context(|| format!("reading {}", path.display()))?;
            match toml::from_str::<toml::Table>(&text) {
                Ok(table) => table,
                Err(_) if chosen.is_some() => continue,
                Err(e) => return Err(e).with_context(|| format!("parsing {}", path.display())),
            }
        } else if chosen.is_none() && has_requirements {
            toml::Table::new()
        } else {
            continue;
        };

        // Once a project is found, only a workspace that includes it can
        // change the root. Use the same member paths for both decisions.
        if let Some(workspace) = table
            .get("tool")
            .and_then(|tool| tool.get("uv"))
            .and_then(|uv| uv.get("workspace"))
        {
            let workspace: Workspace = workspace.clone().try_into()?;
            let paths = workspace.paths(dir, &mut inputs)?;
            if let Some((child, _)) = &chosen
                && !paths.contains(child)
            {
                continue;
            }
            member_paths = paths;
        } else if chosen.is_some()
            || !(has_requirements
                || table.contains_key("project")
                || table.contains_key("dependency-groups"))
        {
            continue;
        }
        chosen = Some((dir.to_owned(), table));
    }
    let Some((root, table)) = chosen else {
        return Ok((
            ProjectInfo {
                inputs,
                ..Default::default()
            },
            None,
        ));
    };
    let manifest: Manifest = table
        .try_into()
        .with_context(|| format!("parsing {}", root.join("pyproject.toml").display()))?;
    let mut local_packages = vec![root.clone()];
    let mut members = Vec::new();
    for path in member_paths {
        let member = Manifest::read(&path.join("pyproject.toml"))?;
        members.push(
            member
                .project
                .with_context(|| format!("workspace member {} has no project", path.display()))?,
        );
        local_packages.push(path);
    }
    let uv = manifest.tool.uv.as_ref();
    let backend = match options.backend {
        Backend::Auto
            if uv.and_then(|u| u.managed) != Some(false)
                && (root.join("uv.lock").exists()
                    || uv.is_some()
                    || root.join("uv.toml").exists()) =>
        {
            Backend::Uv
        }
        Backend::Auto => Backend::Environment,
        backend => backend,
    };
    inputs.extend(["uv.lock", "uv.toml", ".python-version"].map(|p| root.join(p)));
    let info = ProjectInfo {
        root: Some(root.clone()),
        local_packages,
        inputs,
        env: [
            "VIRTUAL_ENV",
            "CONDA_PREFIX",
            "PATH",
            "SYMPOSIUM_PYTHON",
            "UV_PROJECT_ENVIRONMENT",
            "UV_PYTHON",
        ]
        .map(str::to_owned)
        .to_vec(),
        dependency_format: DependencyFormat::Python,
    };
    Ok((
        info,
        Some(Project {
            root,
            backend,
            manifest,
            members,
        }),
    ))
}

impl Workspace {
    fn excludes(&self, path: &Path) -> Result<bool> {
        let options = glob::MatchOptions {
            require_literal_separator: true,
            ..Default::default()
        };
        for pattern in &self.exclude {
            let normalized: PathBuf = Path::new(pattern.trim_start_matches("./"))
                .components()
                .collect();
            if glob::Pattern::new(&normalized.to_string_lossy())?.matches_path_with(path, options) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Following each pattern component watches additions without walking
    /// unrelated subtrees, such as every file in a member's virtualenv.
    fn paths(&self, root: &Path, inputs: &mut Vec<PathBuf>) -> Result<BTreeSet<PathBuf>> {
        let mut members = BTreeSet::new();
        for pattern in &self.members {
            let mut dirs = vec![root.to_owned()];
            for component in Path::new(&pattern).components() {
                use std::path::Component;
                if component == Component::CurDir {
                    continue;
                }
                let Component::Normal(part) = component else {
                    bail!("workspace member patterns must stay inside the root");
                };
                let part = part.to_str().context("invalid workspace member pattern")?;
                ensure!(part != "**", "recursive workspace globs are unsupported");
                if !part.contains(['*', '?', '[']) {
                    for dir in &mut dirs {
                        dir.push(part);
                    }
                    continue;
                }
                let pattern = glob::Pattern::new(part)?;
                let mut next = Vec::new();
                for dir in dirs {
                    inputs.push(dir.clone());
                    if !dir.is_dir() {
                        continue;
                    }
                    ensure!(
                        dunce::canonicalize(&dir)?.starts_with(root),
                        "workspace member resolves outside the project"
                    );
                    for entry in std::fs::read_dir(dir)? {
                        let entry = entry?;
                        if pattern.matches_path(Path::new(&entry.file_name()))
                            && entry.path().is_dir()
                        {
                            next.push(entry.path());
                        }
                    }
                }
                dirs = next;
            }
            for member in dirs {
                if self.excludes(member.strip_prefix(root)?)? {
                    continue;
                }
                inputs.push(member.join("pyproject.toml"));
                // uv skips hidden non-projects such as .git and .venv
                // even when the pattern is "*".
                if !member.is_dir()
                    || (member
                        .file_name()
                        .is_some_and(|name| name.to_string_lossy().starts_with('.'))
                        && !member.join("pyproject.toml").is_file())
                {
                    continue;
                }
                let member = dunce::canonicalize(member)?;
                ensure!(
                    member.starts_with(root),
                    "workspace member resolves outside the project"
                );
                members.insert(member);
            }
        }
        members.remove(root);
        Ok(members)
    }
}

impl Project {
    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn packages(&self) -> impl Iterator<Item = &Metadata> {
        self.manifest.project.iter().chain(&self.members)
    }

    pub fn selected_groups(&self, options: &Options) -> Vec<GroupName> {
        let mut groups = options.groups.clone();
        if self.backend == Backend::Uv && !options.no_default_groups {
            let uv = self.manifest.tool.uv.as_ref();
            let declared = &self.manifest.dependency_groups;
            let legacy = uv.is_some_and(|u| !u.dev_dependencies.is_empty());
            match uv.and_then(|u| u.default_groups.as_ref()) {
                Some(DefaultGroups::All) => {
                    groups.extend(declared.keys().cloned());
                    if legacy {
                        groups.push(DEV_DEPENDENCIES.clone());
                    }
                }
                Some(DefaultGroups::List(defaults)) => groups.extend(defaults.iter().cloned()),
                None if legacy || declared.contains_key(&*DEV_DEPENDENCIES) => {
                    groups.push(DEV_DEPENDENCIES.clone())
                }
                None => {}
            }
        }
        groups.sort();
        groups.dedup();
        groups
    }

    pub fn declarations(
        &self,
        options: &Options,
        inputs: &mut Vec<PathBuf>,
    ) -> Result<Requirements> {
        let mut deps = Requirements::default();
        for package in self.packages() {
            ensure!(
                !package
                    .dynamic
                    .iter()
                    .any(|v| v == "dependencies" || v == "optional-dependencies"),
                "dynamic dependencies are unsupported. Expose static PEP 621 dependencies"
            );
            deps.direct.extend(package.dependencies.iter().cloned());
        }
        for extra in &options.extras {
            let mut selected = self
                .packages()
                .filter_map(|p| p.optional_dependencies.get(extra))
                .peekable();
            ensure!(selected.peek().is_some(), "unknown extra {extra}");
            deps.direct.extend(selected.flatten().cloned());
        }
        for group in self.selected_groups(options) {
            if group == *DEV_DEPENDENCIES
                && let Some(uv) = &self.manifest.tool.uv
                && !uv.dev_dependencies.is_empty()
            {
                deps.direct.extend(uv.dev_dependencies.iter().cloned());
                if !self.manifest.dependency_groups.contains_key(&group) {
                    continue;
                }
            }
            self.manifest
                .add_group(&group, &mut HashSet::new(), &mut deps.direct)?;
        }
        let default = self.root().join("requirements.txt");
        if options.requirements.is_empty() && self.manifest.project.is_none() && default.is_file() {
            deps.read(&default, inputs)?;
        }
        for file in &options.requirements {
            deps.read(&self.root().join(file), inputs)?;
        }
        self.expand_member_extras(&mut deps.direct);
        Ok(deps)
    }

    // A local package is not an external dependency, but its selected
    // extras contribute direct requirements just like --extra does.
    fn expand_member_extras(&self, direct: &mut Vec<Requirement>) {
        let members: BTreeMap<_, _> = self
            .packages()
            .filter_map(|p| Some((p.name.as_ref()?, p)))
            .collect();
        let mut seen = HashSet::new();
        let mut pending = std::collections::VecDeque::from(std::mem::take(direct));
        while let Some(req) = pending.pop_front() {
            let Some(member) = members.get(&req.name) else {
                direct.push(req);
                continue;
            };
            for extra in &req.extras {
                if let Some(deps) = member.optional_dependencies.get(extra)
                    && seen.insert((req.name.clone(), extra.clone(), req.marker))
                {
                    for mut dep in deps.iter().cloned() {
                        dep.marker.and(req.marker);
                        pending.push_back(dep);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn write(root: &Path, path: &str, text: &str) {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// A change in membership affects both workspace skills and dependency
    /// selection. Even a lookup from an existing member must see that change.
    #[test]
    fn workspace_members_excludes_and_new_members() {
        let tmp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap();
        write(
            &root,
            "pyproject.toml",
            "[tool.uv.workspace]\nmembers=['./packages//*/']\nexclude=['packages/excluded/']\n",
        );
        write(
            &root,
            "packages/a/pyproject.toml",
            "[project]\nname='a'\nversion='1'\n",
        );
        write(
            &root,
            "packages/excluded/pyproject.toml",
            "[project]\nname='excluded'\n",
        );
        std::fs::create_dir_all(root.join("packages/.venv")).unwrap();
        let (info, _) = discover(Some(&root.join("packages/a")), &Options::default()).unwrap();
        assert_eq!(info.root.as_ref(), Some(&root));
        assert_eq!(
            info.local_packages,
            vec![root.clone(), root.join("packages/a")]
        );
        assert!(info.inputs.contains(&root.join("packages")));
        let (_, excluded) =
            discover(Some(&root.join("packages/excluded")), &Options::default()).unwrap();
        assert_eq!(excluded.unwrap().root(), root.join("packages/excluded"));
        write(&root, "packages/b/pyproject.toml", "[project]\nname='b'\n");
        let (info, _) = discover(Some(&root), &Options::default()).unwrap();
        assert!(info.local_packages.contains(&root.join("packages/b")));
        std::fs::remove_dir_all(root.join("packages/a")).unwrap();
        let (info, _) = discover(Some(&root), &Options::default()).unwrap();
        assert!(!info.local_packages.contains(&root.join("packages/a")));
    }

    #[test]
    fn extras_defaults_groups_and_cycles() {
        let tmp = tempfile::tempdir().unwrap();
        write(
            tmp.path(),
            "pyproject.toml",
            r#"
            [project]
            name = "demo"
            dependencies = ["base>=1"]

            [project.optional-dependencies]
            web = ["server"]

            [dependency-groups]
            dev = [{include-group = "test"}]
            test = ["pytest"]
            cycle = [{include-group = "cycle"}]

            [tool.uv]
            default-groups = ["dev"]
            "#,
        );
        let mut options = Options {
            extras: vec!["web".parse().unwrap()],
            ..Default::default()
        };
        let project = discover(Some(tmp.path()), &options).unwrap().1.unwrap();
        let deps = project.declarations(&options, &mut vec![]).unwrap();
        assert_eq!(
            deps.direct
                .iter()
                .map(|r| r.name.as_ref())
                .collect::<Vec<_>>(),
            vec!["base", "server", "pytest"]
        );
        options.groups = vec!["cycle".parse().unwrap()];
        assert!(
            project
                .declarations(&options, &mut vec![])
                .unwrap_err()
                .to_string()
                .contains("cycle")
        );
    }

    #[test]
    fn malformed_or_escaping_workspaces_fail() {
        let tmp = tempfile::tempdir().unwrap();
        write(
            tmp.path(),
            "pyproject.toml",
            "[tool.uv.workspace]\nmembers=['../*']\n",
        );
        assert!(discover(Some(tmp.path()), &Options::default()).is_err());
        write(tmp.path(), "pyproject.toml", "[project\n");
        assert!(discover(Some(tmp.path()), &Options::default()).is_err());
    }

    /// A parent can claim a nested project only through a workspace.
    /// Unrelated parent metadata must not break discovery of the child.
    #[test]
    fn unrelated_ancestor_does_not_hide_a_project() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = dunce::canonicalize(tmp.path())?;
        write(&root, "child/pyproject.toml", "[project]\nname='child'\n");
        let child = root.join("child");
        for parent in ["[project", "[project]\nname=42"] {
            write(&root, "pyproject.toml", parent);
            let (info, _) = discover(Some(&child), &Options::default())?;
            assert_eq!(info.root.as_ref(), Some(&child));
            assert!(info.inputs.contains(&root.join("pyproject.toml")));
        }
        Ok(())
    }

    /// An absolute requirements path exists at every search depth, so it
    /// can't identify a project root.
    #[test]
    fn reject_absolute_requirements() {
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "deps.in", "pytest\n");
        let options = Options {
            requirements: vec![tmp.path().join("deps.in")],
            ..Default::default()
        };
        assert!(discover(Some(tmp.path()), &options).is_err());
    }

    #[test]
    fn explicit_requirements_define_a_project() {
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "deps/dev.in", "pytest>=8\n");
        let options = Options {
            requirements: vec!["deps/dev.in".into()],
            ..Default::default()
        };
        let project = discover(Some(tmp.path()), &options).unwrap().1.unwrap();
        let mut inputs = vec![];
        assert_eq!(
            project.declarations(&options, &mut inputs).unwrap().direct[0]
                .name
                .as_ref(),
            "pytest"
        );
        assert!(inputs.contains(&project.root().join("deps/dev.in")));
    }

    #[test]
    fn legacy_dev_is_selected_by_default() {
        let tmp = tempfile::tempdir().unwrap();
        write(
            tmp.path(),
            "pyproject.toml",
            "[project]\nname='legacy'\n[tool.uv]\ndev-dependencies=['pytest']\n",
        );
        let options = Options::default();
        let project = discover(Some(tmp.path()), &options).unwrap().1.unwrap();
        assert_eq!(
            project.selected_groups(&options),
            vec![DEV_DEPENDENCIES.clone()]
        );
        assert_eq!(
            project
                .declarations(&options, &mut vec![])
                .unwrap()
                .direct
                .len(),
            1
        );
    }
}
