//! Extract a verified archive into a fresh, private staging directory.
//! Never invoke a package's build backend or unpack links from the archive.

use anyhow::{Context, Result, ensure};
use std::{
    fs,
    io::Cursor,
    path::{Path, PathBuf},
};
use symposium_sdk::pm::PackageId;
use uv_normalize::PackageName;
use uv_pep508::uv_pep440::Version;

use crate::package_archive::{MAX_BYTES, MAX_FILES, extract_tar_gz, validate_path, write_file};

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub enum Format {
    Wheel,
    TarGz,
    Zip,
}

impl Format {
    pub fn from_path(path: &str) -> Option<Self> {
        if path.ends_with("-none-any.whl") {
            Some(Self::Wheel)
        } else if path.ends_with(".tar.gz") {
            Some(Self::TarGz)
        } else if path.ends_with(".zip") {
            Some(Self::Zip)
        } else {
            None
        }
    }

    pub fn extract(self, bytes: &[u8], target: &Path) -> Result<()> {
        if self == Self::TarGz {
            return extract_tar_gz(bytes, target);
        }
        let mut remaining = MAX_BYTES;
        let mut zip = zip::ZipArchive::new(Cursor::new(bytes))?;
        ensure!(zip.len() <= MAX_FILES, "too many archive entries");
        ensure!(!zip.has_overlapping_files()?, "overlapping zip entries");
        for i in 0..zip.len() {
            let mut entry = zip.by_index(i)?;
            let path = PathBuf::from(entry.name());
            validate_path(&path)?;
            if let Some(mode) = entry.unix_mode() {
                ensure!(
                    matches!(mode & 0o170000, 0 | 0o100000 | 0o040000),
                    "unsupported zip entry type"
                );
            }
            if entry.is_dir() {
                continue;
            }
            // Importable code elsewhere in the wheel is not plugin content.
            if self == Self::Wheel && !wheel_resource(&path) {
                continue;
            }
            write_file(target, &path, entry.size(), &mut remaining, &mut entry)?;
        }
        Ok(())
    }

    /// Both a wheel's .dist-info and an sdist's top-level directory hold
    /// distribution metadata. The latter is itself the plugin root.
    pub fn payload(self, target: &Path, id: &PackageId) -> Result<PathBuf> {
        let mut dirs = fs::read_dir(target)?;
        let root = dirs.next().context("missing package metadata")??.path();
        ensure!(
            dirs.next().is_none() && root.is_dir(),
            "ambiguous archive root"
        );
        let wheel = self == Self::Wheel;
        let metadata = fs::read_to_string(root.join(if wheel { "METADATA" } else { "PKG-INFO" }))?;
        let field = |key: &str| -> Result<&str> {
            let mut values = metadata
                .lines()
                .take_while(|line| !line.is_empty())
                .filter_map(|line| line.split_once(':'))
                .filter(|(k, _)| k.eq_ignore_ascii_case(key))
                .map(|(_, v)| v.trim());
            let value = values
                .next()
                .with_context(|| format!("missing {key} in package metadata"))?;
            ensure!(
                values.next().is_none(),
                "duplicate {key} in package metadata"
            );
            Ok(value)
        };
        ensure!(
            field("Name")?.parse::<PackageName>()?.as_ref() == id.name,
            "artifact name mismatch for {id}"
        );
        ensure!(
            field("Version")?.parse::<Version>()? == id.version.parse::<Version>()?,
            "artifact version mismatch for {id}"
        );
        Ok(if wheel { root.join("symposium") } else { root })
    }
}

fn wheel_resource(path: &Path) -> bool {
    let mut parts = path.iter();
    parts
        .next()
        .is_some_and(|p| Path::new(p).extension().is_some_and(|e| e == "dist-info"))
        && parts
            .next()
            .is_some_and(|p| p == "METADATA" || p == "symposium")
}
