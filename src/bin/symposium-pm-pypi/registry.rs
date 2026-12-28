//! Exact-name lookup for companion packages outside the project's dependencies.

use crate::{
    artifact::{self, Artifact, File},
    plugin::Root,
    resolve::Requested,
};
use anyhow::{Context, Result};
use serde::Deserialize;
use std::{collections::BTreeMap, fs, io::Write, path::Path};
use symposium_sdk::pm::{PackageId, UpdateLevel};
use url::Url;
use uv_normalize::PackageName;
use uv_pep508::uv_pep440::Version;

#[derive(Deserialize)]
struct Index {
    releases: BTreeMap<String, Vec<File>>,
}

fn endpoint(base: &Url, name: &PackageName) -> Result<Url> {
    let mut url = base.clone();
    url.path_segments_mut()
        .map_err(|_| anyhow::anyhow!("invalid PyPI registry URL"))?
        .pop_if_empty()
        .extend(["pypi", name.as_ref(), "json"]);
    Ok(url)
}

type Releases = BTreeMap<Version, Artifact>;

async fn releases(url: Url) -> Result<Releases> {
    let bytes = artifact::download(url).await?;
    let index: Index = serde_json::from_slice(&bytes).context("invalid PyPI JSON response")?;
    Ok(index
        .releases
        .into_iter()
        .filter_map(|(version, files)| {
            Some((version.parse().ok()?, Artifact::select(files, None)?))
        })
        .collect())
}

fn select<'a>(
    releases: &'a Releases,
    name: &PackageName,
    request: &Requested,
) -> Option<(PackageId, &'a Artifact)> {
    let prerelease = request.allows_prerelease();
    let (version, file) = releases.iter().rev().find(|(version, _)| {
        request.matches(version) && (prerelease || !version.any_prerelease())
    })?;
    Some((
        PackageId::new("pypi", name.to_string(), version.to_string()),
        file,
    ))
}

pub async fn search(base: &Url, name: &PackageName) -> Result<Option<PackageId>> {
    let available = releases(endpoint(base, name)?).await?;
    let any = Requested::parse(symposium_sdk::pm::ANY_VERSION)?;
    Ok(select(&available, name, &any).map(|(id, _)| id))
}

pub async fn package(
    base: &Url,
    name: &PackageName,
    request: &Requested,
    cache: &Path,
    update: UpdateLevel,
) -> Result<Option<(PackageId, Root)>> {
    let url = endpoint(base, name)?;
    let dir = cache.join("index");
    let path = dir.join(artifact::digest(url.as_str().as_bytes()));
    let mut available: Releases = if update == UpdateLevel::None {
        if !path.try_exists()? {
            return Ok(None);
        }
        serde_json::from_slice(&fs::read(&path)?)?
    } else {
        releases(url).await?
    };
    let package = if let Some((id, file)) = select(&available, name, request) {
        file.open(cache, &id, update).await?.map(|root| (id, root))
    } else {
        None
    };
    // Keep only verified, still published releases. A successful refresh
    // can withdraw a yanked file. A failed fetch leaves the old index intact.
    if update != UpdateLevel::None {
        available.retain(|version, file| {
            let id = PackageId::new("pypi", name.to_string(), version.to_string());
            file.cached(cache, &id)
        });
        fs::create_dir_all(&dir)?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        tmp.write_all(&serde_json::to_vec(&available)?)?;
        tmp.persist(path)?;
    }
    Ok(package)
}
