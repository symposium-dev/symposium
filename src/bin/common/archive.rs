//! Bounded downloads, tar extraction and publication of verified package trees.

use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Read},
    path::{Component, Path},
    time::Duration,
};
use symposium_sdk::pm::UpdateLevel;

pub const MAX_BYTES: u64 = 128 * 1024 * 1024;
pub const MAX_FILES: usize = 20_000;

pub fn extract_tar_gz(bytes: &[u8], target: &Path) -> Result<()> {
    let mut remaining = MAX_BYTES;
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
            // Skill helpers can be invoked directly. Preserve only the
            // owner's execute bit from the archive, never privileged bits.
            #[cfg(unix)]
            if entry.header().mode()? & 0o100 != 0 {
                use std::os::unix::fs::PermissionsExt;
                let file = target.join(&path);
                let mut permissions = fs::metadata(&file)?.permissions();
                permissions.set_mode(permissions.mode() | 0o100);
                fs::set_permissions(file, permissions)?;
            }
        }
    }
    let mut decoder = tar.into_inner();
    io::copy(&mut decoder, &mut io::sink())?;
    ensure!(decoder.limit() > 0, "expanded tar exceeds size limit");
    Ok(())
}

pub fn publish(stage: tempfile::TempDir, target: &Path, update: UpdateLevel) -> Result<()> {
    // A forced download repairs a damaged tree. Keep the previous one
    // available for rollback until the complete replacement is in place.
    if update == UpdateLevel::Fetch && target.is_dir() {
        let backup = tempfile::tempdir_in(target.parent().unwrap())?;
        let previous = backup.path().join("old");
        fs::rename(target, &previous)?;
        if let Err(error) = fs::rename(stage.path(), target)
            && !target.is_dir()
        {
            fs::rename(previous, target)?;
            return Err(error.into());
        }
    } else if let Err(error) = fs::rename(stage.path(), target)
        && !target.is_dir()
    {
        // A concurrent PM publishing the same digest also completes the fetch.
        return Err(error.into());
    }
    Ok(())
}

pub fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub async fn download(request: reqwest::RequestBuilder) -> Result<Vec<u8>> {
    let mut response = request
        .timeout(Duration::from_secs(15))
        .send()
        .await?
        .error_for_status()?;
    ensure!(
        response.status().is_success(),
        "unexpected HTTP response: {}",
        response.status()
    );
    ensure!(
        response.content_length().unwrap_or(0) <= MAX_BYTES,
        "download exceeds size limit"
    );
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            (bytes.len() + chunk.len()) as u64 <= MAX_BYTES,
            "download exceeds size limit"
        );
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

pub fn validate_path(path: &Path) -> Result<()> {
    ensure!(
        !path.as_os_str().is_empty() && path.components().all(|c| {
            matches!(c, Component::Normal(part) if !part.to_string_lossy().ends_with([' ', '.']))
        }) && !path.to_string_lossy().contains(['\\', ':', '\0']),
        "unsafe archive path: {}",
        path.display()
    );
    Ok(())
}

pub fn write_file(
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
    use std::io::Cursor;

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
