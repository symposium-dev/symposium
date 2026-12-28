//! Plugin content belonging to one resolved Python distribution.

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::{
    fs, io,
    path::{Path, PathBuf},
};
use symposium_sdk::{
    dir_walk::{self, EntryKind},
    manifest::{
        AGENT_PLUGIN_FILE, DEFAULT_SKILLS_PATH, MANIFEST_FILE, RawPluginManifest, RawPluginSource,
    },
    pm::{PackageId, UnvalidatedPlugin},
};
use uv_normalize::PackageName;
use uv_pep508::uv_pep440::Version;

#[derive(Clone)]
pub struct Root {
    pub path: PathBuf,
    metadata: Option<toml::Value>,
    has_skills: Result<bool, String>,
}

impl Root {
    pub fn archived(path: PathBuf, format: crate::archive::Format) -> Result<Self> {
        let pyproject = path.join("pyproject.toml");
        let metadata = if format != crate::archive::Format::Wheel && pyproject.is_file() {
            let table: toml::Table = toml::from_str(&fs::read_to_string(pyproject)?)?;
            table
                .get("tool")
                .and_then(|tool| tool.get("symposium"))
                .cloned()
        } else {
            None
        };
        // Cached artifacts are immutable. Their lock or registry selects a
        // different directory when the package changes.
        Ok(Self::new(path, metadata, &mut vec![]))
    }

    pub fn wheel(path: PathBuf, inputs: &mut Vec<PathBuf>) -> Self {
        Self::new(path, None, inputs)
    }

    fn new(path: PathBuf, metadata: Option<toml::Value>, inputs: &mut Vec<PathBuf>) -> Self {
        inputs.extend([path.join(MANIFEST_FILE), path.join(AGENT_PLUGIN_FILE)]);
        let has_skills = skill_inputs(&path, Path::new(DEFAULT_SKILLS_PATH), inputs);
        let root = Self {
            path,
            metadata,
            has_skills: has_skills.map_err(|e| e.to_string()),
        };
        // Report manifest errors when asked for this plugin, so a broken
        // plugin cannot prevent dependency resolution.
        if let Ok(Some(manifest)) = root.manifest() {
            for group in manifest.skills {
                if let Some(RawPluginSource::Table(source)) = group.source
                    && let Some(dir) = source.path
                    && dir != Path::new(DEFAULT_SKILLS_PATH)
                {
                    let _ = skill_inputs(&root.path, &dir, inputs);
                }
            }
        }
        root
    }

    /// A uv directory entry can omit the version. An installed editable,
    /// on the other hand, can have a dynamically determined version.
    pub fn source(
        path: PathBuf,
        name: &PackageName,
        version: Option<&Version>,
        inputs: &mut Vec<PathBuf>,
    ) -> Result<(Version, Self)> {
        #[derive(Deserialize)]
        struct Source {
            project: Identity,
            #[serde(default)]
            tool: toml::Table,
        }
        #[derive(Deserialize)]
        struct Identity {
            name: PackageName,
            version: Option<Version>,
        }

        let manifest = path.join("pyproject.toml");
        inputs.push(manifest.clone());
        let mut source: Source = toml::from_str(&fs::read_to_string(&manifest)?)
            .with_context(|| format!("reading {}", manifest.display()))?;
        ensure!(
            source.project.name == *name,
            "expected {name} at {}",
            path.display()
        );
        let resolved = source
            .project
            .version
            .or_else(|| version.cloned())
            .with_context(|| format!("{name} needs a static project.version"))?;
        ensure!(
            version.is_none_or(|v| *v == resolved),
            "version mismatch for {name} at {}",
            path.display()
        );
        let root = Self::new(
            dunce::canonicalize(path)?,
            source.tool.remove("symposium"),
            inputs,
        );
        Ok((resolved, root))
    }

    fn manifest(&self) -> Result<Option<RawPluginManifest>> {
        let mut manifest: Option<RawPluginManifest> = self
            .metadata
            .clone()
            .map(toml::Value::try_into)
            .transpose()
            .context("invalid [tool.symposium]")?;
        let file = self.path.join(MANIFEST_FILE);
        if file.try_exists()? {
            let overlay = RawPluginManifest::parse(&fs::read_to_string(&file)?)?;
            manifest = Some(manifest.unwrap_or_default().merge(overlay));
        }
        Ok(manifest)
    }

    pub fn load(&self, id: &PackageId) -> Result<Option<UnvalidatedPlugin>> {
        let manifest = self.manifest()?;
        let agent_plugin = manifest.is_none() && self.path.join(AGENT_PLUGIN_FILE).is_file();
        if manifest.is_none() && !agent_plugin {
            match &self.has_skills {
                Ok(true) => {}
                Ok(false) => return Ok(None),
                Err(e) => anyhow::bail!("{e}"),
            }
        }
        let mut plugin =
            UnvalidatedPlugin::new(id.clone(), &self.path, manifest.unwrap_or_default());
        plugin.agent_plugin = agent_plugin;
        Ok(Some(plugin))
    }
}

/// A parent directory's mtime doesn't change when a nested skill is
/// edited. Track files as well as directories for additions and removals.
fn skill_inputs(root: &Path, dir: &Path, inputs: &mut Vec<PathBuf>) -> io::Result<bool> {
    let path = root.join(dir);
    // Discovery happens before consent. Do not let a manifest send the
    // scanner outside the dependency.
    if !path.starts_with(root)
        || dir
            .components()
            .any(|part| part == std::path::Component::ParentDir)
    {
        return Ok(false);
    }
    inputs.push(path.clone());
    if !path.is_dir() || !dunce::canonicalize(&path)?.starts_with(root) {
        return Ok(false);
    }
    let tree = dir_walk::walk_where(&path, &mut |p| {
        !p.is_symlink() || dunce::canonicalize(p).is_ok_and(|target| target.starts_with(root))
    })?;
    let mut found = false;
    for (relative, kind) in tree.entries {
        found |= kind == EntryKind::File && relative.file_name().is_some_and(|f| f == "SKILL.md");
        inputs.push(path.join(relative));
    }
    Ok(found)
}
