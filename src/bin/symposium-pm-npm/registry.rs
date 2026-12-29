//! npm registry metadata and integrity-checked tarballs.

use crate::{Requested, package_archive as archive, package_plugin::Root};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use semver::Version;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha512};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
};
use symposium_sdk::pm::{PackageId, UpdateLevel};
use url::Url;

#[derive(Deserialize, Serialize)]
pub struct Tarball {
    tarball: Url,
    integrity: String,
}

impl Tarball {
    pub fn parse(url: &Value, integrity: &Value) -> Option<Self> {
        Some(Self {
            tarball: url.as_str()?.parse().ok()?,
            integrity: integrity.as_str()?.strip_prefix("sha512-")?.to_owned(),
        })
    }

    fn directory(&self, cache: &Path) -> PathBuf {
        let key = format!("{}\n{}", self.tarball, self.integrity);
        cache.join("tarballs").join(archive::digest(key.as_bytes()))
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Index {
    latest: Option<String>,
    // A listed release without usable metadata is a failed lookup,
    // not a withdrawal. Select the version before validating its tarball.
    versions: BTreeMap<String, Option<Tarball>>,
}

impl Index {
    fn select(&self, name: &str, request: &Requested) -> Result<Option<(PackageId, &Tarball)>> {
        let selected = self
            .versions
            .iter()
            .filter_map(|(raw, file)| {
                let version = raw.parse::<Version>().ok()?;
                let latest = matches!(request, Requested::Any) && Some(raw) == self.latest.as_ref();
                let matches = match request {
                    Requested::Any => latest || version.pre.is_empty(),
                    _ => request.matches(&version),
                };
                matches.then_some((latest, version, file))
            })
            .max_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
        let Some((_, version, file)) = selected else {
            return Ok(None);
        };
        let id = PackageId::new("npm", name, version.to_string());
        let file = file
            .as_ref()
            .with_context(|| format!("missing tarball or SHA-512 integrity for {id}"))?;
        Ok(Some((id, file)))
    }
}

pub struct Registry {
    base: Url,
    cache: PathBuf,
    _temporary: Option<tempfile::TempDir>,
}

impl Registry {
    pub fn new(base: Url, cache: Option<PathBuf>) -> Result<Self> {
        ensure!(
            base.scheme() == "https"
                || (base.scheme() == "http" && base.host_str() == Some("127.0.0.1")),
            "npm registry requires HTTPS or a loopback test server"
        );
        ensure!(
            base.username().is_empty()
                && base.password().is_none()
                && base.query().is_none()
                && base.fragment().is_none(),
            "invalid npm registry"
        );
        let (cache, temporary) = match cache {
            Some(path) => (path, None),
            None => {
                let temp = tempfile::tempdir()?;
                (temp.path().to_owned(), Some(temp))
            }
        };
        Ok(Self {
            base,
            cache,
            _temporary: temporary,
        })
    }

    async fn download(&self, url: &Url) -> Result<Vec<u8>> {
        ensure!(
            url.origin() == self.base.origin()
                && url.username().is_empty()
                && url.password().is_none(),
            "tarball outside npm registry"
        );
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("symposium-pm-npm")
            .build()?;
        archive::download(client.get(url.clone())).await
    }

    fn endpoint(&self, name: &str) -> Url {
        let mut url = self.base.clone();
        url.path_segments_mut()
            .expect("HTTP registry")
            .pop_if_empty()
            .push(name);
        url
    }

    async fn index(&self, url: &Url, name: &str) -> Result<Index> {
        let response: Value = serde_json::from_slice(&self.download(url).await?)?;
        ensure!(response["name"] == name, "unexpected npm registry package");
        let versions = response["versions"]
            .as_object()
            .context("missing npm versions")?;
        let mut index = Index {
            latest: response["dist-tags"]["latest"].as_str().map(str::to_owned),
            ..Default::default()
        };
        for (version, entry) in versions {
            let dist = &entry["dist"];
            let file = Tarball::parse(&dist["tarball"], &dist["integrity"])
                .filter(|f| f.tarball.origin() == self.base.origin());
            index.versions.insert(version.clone(), file);
        }
        Ok(index)
    }

    pub async fn search(&self, name: &str) -> Result<Option<PackageId>> {
        let index = self.index(&self.endpoint(name), name).await?;
        Ok(index.select(name, &Requested::Any)?.map(|(id, _)| id))
    }

    pub async fn package(
        &self,
        name: &str,
        request: &Requested,
        update: UpdateLevel,
    ) -> Result<Option<(PackageId, Root)>> {
        let url = self.endpoint(name);
        let dir = self.cache.join("index");
        let path = dir.join(archive::digest(url.as_str().as_bytes()));
        let mut index = if update == UpdateLevel::None {
            if !path.try_exists()? {
                return Ok(None);
            }
            serde_json::from_slice(&fs::read(&path)?)?
        } else {
            self.index(&url, name).await?
        };
        let package = if let Some((id, file)) = index.select(name, request)? {
            self.open(file, &id, update).await?.map(|root| (id, root))
        } else {
            None
        };
        // A failed refresh leaves the last good selection usable offline.
        // A successful one also retires releases removed by the publisher.
        if update != UpdateLevel::None {
            index.versions.retain(|_, file| {
                file.as_ref()
                    .is_some_and(|file| file.directory(&self.cache).is_dir())
            });
            fs::create_dir_all(&dir)?;
            let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
            tmp.write_all(&serde_json::to_vec(&index)?)?;
            tmp.persist(path)?;
        }
        Ok(package)
    }

    pub async fn open(
        &self,
        file: &Tarball,
        id: &PackageId,
        update: UpdateLevel,
    ) -> Result<Option<Root>> {
        if file.tarball.origin() != self.base.origin() {
            return Ok(None);
        }
        let target = file.directory(&self.cache);
        if update == UpdateLevel::Fetch || !target.is_dir() {
            if update == UpdateLevel::None {
                return Ok(None);
            }
            let bytes = self.download(&file.tarball).await?;
            ensure!(
                STANDARD.encode(Sha512::digest(&bytes)) == file.integrity,
                "npm SHA-512 mismatch"
            );
            let parent = target.parent().unwrap();
            fs::create_dir_all(parent)?;
            let stage = tempfile::tempdir_in(parent)?;
            archive::extract_tar_gz(&bytes, stage.path())?;
            root(stage.path(), id)?.load(id)?;
            archive::publish(stage, &target, update)?;
        }
        Ok(Some(root(&target, id)?))
    }
}

fn root(dir: &Path, id: &PackageId) -> Result<Root> {
    // npm strips the leading directory. DefinitelyTyped archives, for
    // example, can use the module name instead of "package".
    let mut entries = fs::read_dir(dir)?;
    let path = entries.next().context("empty npm archive")??.path();
    ensure!(
        entries.next().is_none() && path.is_dir(),
        "ambiguous npm archive root"
    );
    let metadata: Value = serde_json::from_slice(&fs::read(path.join("package.json"))?)?;
    ensure!(
        metadata["name"] == id.name && metadata["version"] == id.version,
        "unexpected package in npm tarball for {id}"
    );
    Ok(Root::new(path, None, &mut vec![]))
}
