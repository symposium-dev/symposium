//! Locate plugin content belonging to one resolved Python distribution.

pub use crate::package_plugin::Root;
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::{fs, path::PathBuf};
use uv_normalize::PackageName;
use uv_pep508::uv_pep440::Version;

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
}
