//! Read a package's plugin and track the files that can change it.

use anyhow::{Context, Result};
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

#[derive(Clone)]
pub struct Root {
    pub path: PathBuf,
    metadata: Option<toml::Value>,
    has_skills: Result<bool, String>,
}

impl Root {
    pub fn new(path: PathBuf, metadata: Option<toml::Value>, inputs: &mut Vec<PathBuf>) -> Self {
        inputs.extend([
            path.join(MANIFEST_FILE),
            path.join(AGENT_PLUGIN_FILE),
            path.join("mcp.json"),
        ]);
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
