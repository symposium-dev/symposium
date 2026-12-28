//! Extract a verified archive into a fresh, private staging directory.
//! Never invoke a package's build backend or unpack links from the archive.

use anyhow::{Context, Result, ensure};
use std::{
    fs,
    io::{self, Cursor, Read},
    path::{Component, Path, PathBuf},
};
use symposium_sdk::pm::PackageId;
use uv_normalize::PackageName;
use uv_pep508::uv_pep440::Version;

pub const MAX_BYTES: u64 = 128 * 1024 * 1024;
const MAX_FILES: usize = 20_000;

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
        let mut remaining = MAX_BYTES;
        if self == Self::TarGz {
            // Bound the decompressor itself too, including tar extension headers.
            let decoder = flate2::read::GzDecoder::new(bytes).take(MAX_BYTES + 1);
            let mut tar = tar::Archive::new(decoder);
            for (i, entry) in tar.entries()?.enumerate() {
                ensure!(i < MAX_FILES, "too many archive entries");
                let mut entry = entry?;
                let kind = entry.header().entry_type();
                ensure!(
                    kind.is_dir() || kind.is_file(),
                    "unsupported tar entry type"
                );
                let path = entry.path()?.into_owned();
                validate_path(&path)?;
                if kind.is_file() {
                    write_file(target, &path, entry.size(), &mut remaining, &mut entry)?;
                }
            }
            let mut decoder = tar.into_inner();
            io::copy(&mut decoder, &mut io::sink())?;
            ensure!(decoder.limit() > 0, "expanded tar exceeds size limit");
        } else {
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

fn validate_path(path: &Path) -> Result<()> {
    ensure!(
        !path.as_os_str().is_empty() && path.components().all(|c| {
            matches!(c, Component::Normal(part) if !part.to_string_lossy().ends_with([' ', '.']))
        }) && !path.to_string_lossy().contains(['\\', ':', '\0']),
        "unsafe archive path: {}",
        path.display()
    );
    Ok(())
}

fn write_file(
    target: &Path,
    path: &Path,
    size: u64,
    remaining: &mut u64,
    reader: &mut impl Read,
) -> Result<()> {
    *remaining = remaining
        .checked_sub(size)
        .context("expanded archive exceeds size limit")?;
    let dest = target.join(path);
    fs::create_dir_all(dest.parent().unwrap())?;
    let mut file = fs::File::create_new(dest)?;
    let copied = io::copy(&mut reader.take(size + 1), &mut file)?;
    ensure!(copied == size, "archive entry size mismatch");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The same package may be unpacked on Unix or Windows. Neither path
    /// syntax can be allowed to escape the staging directory.
    #[test]
    fn reject_nonportable_paths() {
        for path in [
            "../outside",
            ".. /outside",
            "/absolute",
            "a/../b",
            r"a\..\b",
            "C:/absolute",
            "file:stream",
        ] {
            assert!(validate_path(Path::new(path)).is_err(), "{path}");
        }
    }

    /// A size in an archive is a claim. Enforce the aggregate limit and
    /// refuse entries whose actual length differs from their header.
    #[test]
    fn enforce_extraction_budget() -> Result<()> {
        let stage = tempfile::tempdir()?;
        let mut remaining = 4;
        let mut write = |name: &str, size, bytes: &[u8]| {
            write_file(
                stage.path(),
                Path::new(name),
                size,
                &mut remaining,
                &mut Cursor::new(bytes),
            )
        };
        write("one", 2, b"ab")?;
        assert!(write("two", 3, b"abc").is_err());
        assert!(write("long", 1, b"ab").is_err());
        assert!(write("short", 1, b"").is_err());
        Ok(())
    }
}
