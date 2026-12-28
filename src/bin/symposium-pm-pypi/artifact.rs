//! Artifact selection and the PM's immutable, verified package cache.

use crate::{
    archive::{Format, MAX_BYTES},
    plugin::Root,
};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::Duration,
};
use symposium_sdk::pm::{PackageId, UpdateLevel};
use url::Url;

/// Both uv's pylock export and the PyPI JSON API describe individual files.
#[derive(Deserialize)]
pub struct File {
    url: Option<String>,
    path: Option<PathBuf>,
    #[serde(default, alias = "digests")]
    hashes: Hashes,
    #[serde(default)]
    yanked: bool,
}

#[derive(Default, Deserialize)]
struct Hashes {
    sha256: Option<String>,
}

#[derive(serde::Serialize, Deserialize)]
pub struct Artifact {
    location: Url,
    format: Format,
    sha256: Option<String>,
}

impl Artifact {
    /// Only a local lock can refer to local files. Prefer a portable wheel,
    /// falling back to a source distribution for packages with native wheels.
    pub fn select(files: impl IntoIterator<Item = File>, project: Option<&Path>) -> Option<Self> {
        files
            .into_iter()
            .filter_map(|file| {
                if file.yanked {
                    return None;
                }
                let location = match file.path {
                    Some(path) => Url::from_file_path(project?.join(path)).ok()?,
                    None => Url::parse(&file.url?).ok()?,
                };
                let format = Format::from_path(location.path())?;
                if location.scheme() == "file" {
                    project?;
                } else if !matches!(location.scheme(), "https" | "http") {
                    return None;
                }
                Some(Self {
                    location,
                    format,
                    sha256: file.hashes.sha256,
                })
            })
            .min_by_key(|a| a.format)
    }

    pub fn local_path(&self) -> Option<PathBuf> {
        if self.location.scheme() != "file" {
            return None;
        }
        self.location.to_file_path().ok()
    }

    fn directory(&self, cache: &Path, id: &PackageId, sha: &str) -> PathBuf {
        let key = serde_json::to_vec(&(id, self.location.as_str(), sha)).unwrap();
        cache.join("artifacts").join(digest(&key))
    }

    pub fn cached(&self, cache: &Path, id: &PackageId) -> bool {
        self.sha256
            .as_ref()
            .is_some_and(|sha| self.directory(cache, id, sha).is_dir())
    }

    pub async fn open(
        &self,
        cache: &Path,
        id: &PackageId,
        update: UpdateLevel,
    ) -> Result<Option<Root>> {
        // A local wheelhouse may have no hashes in uv's export. Hash the
        // exact bytes we will extract so replacing the file changes the key.
        let (sha, local) = match &self.sha256 {
            Some(sha) => (sha.clone(), None),
            None => {
                let path = self
                    .local_path()
                    .context("missing SHA-256 for package download")?;
                let bytes = read_local(&path)?;
                (digest(&bytes), Some(bytes))
            }
        };
        ensure!(
            sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid SHA-256 for {id}"
        );
        let target = self.directory(cache, id, &sha);
        if !target.is_dir() || update == UpdateLevel::Fetch {
            let bytes = match local {
                Some(bytes) => bytes,
                None if self.location.scheme() == "file" => {
                    read_local(&self.local_path().context("invalid local artifact URL")?)?
                }
                None if update == UpdateLevel::None => return Ok(None),
                None => download(self.location.clone()).await?,
            };
            ensure!(
                digest(&bytes).eq_ignore_ascii_case(&sha),
                "SHA-256 mismatch for {id}"
            );
            let parent = target.parent().unwrap();
            fs::create_dir_all(parent)?;
            let stage = tempfile::tempdir_in(parent)?;
            self.format.extract(&bytes, stage.path())?;
            let root = self.format.payload(stage.path(), id)?;
            // A wheel without guidance still counts as a completed fetch.
            fs::create_dir_all(&root)?;
            // Check the embedded manifest before publishing the new version.
            Root::archived(root, self.format)?.load(id)?;
            publish(stage, &target, update)?;
        }
        let path = self.format.payload(&target, id)?;
        ensure!(path.is_dir(), "missing cached package root");
        Ok(Some(Root::archived(path, self.format)?))
    }
}

fn read_local(path: &Path) -> Result<Vec<u8>> {
    ensure!(
        path.is_file(),
        "expected a local package file at {}",
        path.display()
    );
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_BYTES,
        "package exceeds size limit"
    );
    Ok(bytes)
}

fn publish(stage: tempfile::TempDir, target: &Path, update: UpdateLevel) -> Result<()> {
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

pub async fn download(url: Url) -> Result<Vec<u8>> {
    let mut response = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .user_agent("symposium-pm-pypi")
        .build()?
        .get(url)
        .send()
        .await?
        .error_for_status()?;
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
