//! Successful-sync records observed in a trial's Symposium cache.
//!
//! The cache is agent-writable evidence. This reader follows no links, bounds every
//! file it opens, and retains both the records it understood and every gap that makes
//! absence inconclusive. It does not decide whether any record belongs to the trial's
//! project; that is an expectation-layer question over a pre-launch path identity.
//! The caller must also have established that the trial is quiescent before scanning,
//! so an agent process cannot replace a checked path before it is opened.

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Deserializer};

use super::file;
use crate::tree::EntryKind;

/// Larger than any state record Symposium writes, including workspace members,
/// dependencies, and input files.
pub(crate) const MAX_RECORD_BYTES: u64 = 1024 * 1024;

/// A normal cache has one entry per workspace. This keeps an agent-created cache from
/// turning observation or retention into an unbounded post-session operation.
pub(crate) const MAX_CACHE_ENTRIES: usize = 64;

/// Where raw cache records are kept beside `result.json`.
pub(crate) const RETAINED_ROOT: &str = "sync-records";

/// Every readable sync observation, and whether the cache was completely enumerable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SyncRecords {
    observations: Vec<SyncObservation>,
    completeness: Completeness,
}

impl SyncRecords {
    #[cfg(test)]
    pub(crate) fn new(observations: Vec<SyncObservation>, completeness: Completeness) -> Self {
        Self {
            observations,
            completeness,
        }
    }

    pub(crate) fn observations(&self) -> &[SyncObservation] {
        &self.observations
    }

    pub(crate) fn completeness(&self) -> &Completeness {
        &self.completeness
    }
}

/// One readable `state.json` fact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SyncObservation {
    /// The record says no sync has completed yet.
    NotYet { source: SyncSource },
    /// The record says a sync completed for `root`.
    Successful { source: SyncSource, root: PathBuf },
}

/// Whether an absent matching record is meaningful.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Completeness {
    Complete {
        source: SyncSource,
    },
    Incomplete {
        first: EvidenceGap,
        additional: Vec<EvidenceGap>,
    },
}

impl Completeness {
    fn from_scan(source: SyncSource, gaps: Vec<EvidenceGap>) -> Self {
        let mut gaps = gaps.into_iter();
        match gaps.next() {
            None => Self::Complete { source },
            Some(first) => Self::Incomplete {
                first,
                additional: gaps.collect(),
            },
        }
    }

    pub(crate) fn gaps(&self) -> impl Iterator<Item = &EvidenceGap> {
        let (first, additional) = match self {
            Self::Complete { .. } => (None, &[][..]),
            Self::Incomplete { first, additional } => (Some(first), additional.as_slice()),
        };
        first.into_iter().chain(additional)
    }
}

/// One path in the retained sync-record namespace, with `/` separators.
///
/// A path that names an unreadable gap need not exist. Every readable record used by a
/// finding is retained at this exact path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SyncSource(String);

impl SyncSource {
    fn root() -> Self {
        Self(RETAINED_ROOT.to_owned())
    }

    fn entry(name: &str) -> Self {
        Self(format!("{RETAINED_ROOT}/{name}"))
    }

    fn record(name: &str) -> Self {
        Self(format!("{RETAINED_ROOT}/{name}/state.json"))
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }

    #[cfg(test)]
    pub(crate) fn named(path: &str) -> Self {
        Self(path.to_owned())
    }
}

/// A place where the cache could not be fully observed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EvidenceGap {
    pub(crate) source: SyncSource,
    pub(crate) reason: GapReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GapReason {
    /// A directory on the way to the cache, or one cache entry, was a link or another
    /// kind of entry the reader must not traverse.
    NotDirectory,
    /// A directory entry or record could not be inspected or read safely.
    Unreadable,
    /// `state.json` did not have Symposium's record shape.
    Malformed,
    /// A successful record named a root without an absolute identity.
    RelativeRoot,
    /// More cache entries existed than the evaluator will inspect.
    ScanLimitExceeded,
    /// A cache entry had no stable UTF-8 name for `result.json` and retention.
    UnrepresentableEntry,
}

/// Reads every sync record below `records`, whose path is under `home`.
pub(crate) fn read(home: &Path, records: &Path) -> SyncRecords {
    let directory = SyncSource::root();
    match way_down(home, records) {
        Way::Real => scan(records, directory),
        Way::Missing => SyncRecords {
            observations: Vec::new(),
            completeness: Completeness::Complete { source: directory },
        },
        Way::Gap(gap) => SyncRecords {
            observations: Vec::new(),
            completeness: Completeness::from_scan(directory, vec![gap]),
        },
    }
}

fn scan(records: &Path, directory: SyncSource) -> SyncRecords {
    let mut gaps = Vec::new();
    let mut observations = Vec::new();
    let entries = match fs::read_dir(records) {
        Ok(entries) => entries,
        Err(_) => {
            gaps.push(gap(directory.clone(), GapReason::Unreadable));
            return SyncRecords {
                observations,
                completeness: Completeness::from_scan(directory, gaps),
            };
        }
    };

    // Collect no more than the limit before opening any entry. If the limit is
    // exceeded, which entries the OS happened to return first cannot affect the
    // evidence or finding.
    let mut entries_seen = 0;
    let mut paths = Vec::with_capacity(MAX_CACHE_ENTRIES);
    let mut unreadable_entry = false;
    for entry in entries {
        entries_seen += 1;
        if entries_seen > MAX_CACHE_ENTRIES {
            return SyncRecords {
                observations: Vec::new(),
                completeness: Completeness::from_scan(
                    directory.clone(),
                    vec![gap(directory, GapReason::ScanLimitExceeded)],
                ),
            };
        }
        match entry {
            Ok(entry) => paths.push(entry),
            Err(_) => unreadable_entry = true,
        }
    }

    if unreadable_entry {
        gaps.push(gap(directory.clone(), GapReason::Unreadable));
    }
    let mut named = Vec::with_capacity(paths.len());
    let mut unrepresentable_entry = false;
    for entry in paths {
        match entry.file_name().into_string() {
            Ok(name) => named.push((name, entry.path())),
            Err(_) => unrepresentable_entry = true,
        }
    }
    if unrepresentable_entry {
        gaps.push(gap(directory.clone(), GapReason::UnrepresentableEntry));
    }
    named.sort_by(|left, right| left.0.cmp(&right.0));

    for (name, path) in named {
        match fs::symlink_metadata(&path) {
            Ok(metadata) => match EntryKind::of_metadata(&metadata) {
                EntryKind::Dir => read_record(
                    &name,
                    &path.join("state.json"),
                    &mut observations,
                    &mut gaps,
                ),
                EntryKind::Symlink => {
                    gaps.push(gap(SyncSource::entry(&name), GapReason::NotDirectory));
                }
                EntryKind::File | EntryKind::Other => {}
            },
            Err(_) => gaps.push(gap(SyncSource::entry(&name), GapReason::Unreadable)),
        }
    }
    SyncRecords {
        observations,
        completeness: Completeness::from_scan(directory, gaps),
    }
}

fn read_record(
    name: &str,
    path: &Path,
    observations: &mut Vec<SyncObservation>,
    gaps: &mut Vec<EvidenceGap>,
) {
    let source = SyncSource::record(name);
    let bytes = match file::read(path, MAX_RECORD_BYTES) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return,
        Err(_) => {
            gaps.push(gap(source, GapReason::Unreadable));
            return;
        }
    };
    let state = match serde_json::from_slice::<State>(&bytes) {
        Ok(state) => state,
        Err(_) => {
            gaps.push(gap(source, GapReason::Malformed));
            return;
        }
    };
    match state.last_sync {
        None => observations.push(SyncObservation::NotYet { source }),
        Some(last) if last.root.is_absolute() => observations.push(SyncObservation::Successful {
            source,
            root: last.root,
        }),
        Some(_) => gaps.push(EvidenceGap {
            source,
            reason: GapReason::RelativeRoot,
        }),
    }
}

fn gap(source: SyncSource, reason: GapReason) -> EvidenceGap {
    EvidenceGap { source, reason }
}

/// What the directories from the home down to the records are.
enum Way {
    Real,
    Missing,
    Gap(EvidenceGap),
}

/// Inspects `home` and every directory below it down to `dir`, following no link.
fn way_down(home: &Path, dir: &Path) -> Way {
    let below = dir
        .strip_prefix(home)
        .expect("the sync-record directory is under the trial home");
    let mut walked = home.to_owned();
    let mut steps = vec![walked.clone()];
    for component in below.components() {
        let Component::Normal(name) = component else {
            return Way::Gap(gap(SyncSource::root(), GapReason::NotDirectory));
        };
        walked.push(name);
        steps.push(walked.clone());
    }
    for step in steps {
        match fs::symlink_metadata(&step) {
            Ok(metadata) if EntryKind::of_metadata(&metadata) == EntryKind::Dir => {}
            Ok(_) => return Way::Gap(gap(SyncSource::root(), GapReason::NotDirectory)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Way::Missing,
            Err(_) => return Way::Gap(gap(SyncSource::root(), GapReason::Unreadable)),
        }
    }
    Way::Real
}

/// The part of a record this reader relies on. `last-sync` must be present, as
/// Symposium always writes it; other fields are left for Symposium to add.
#[derive(Debug, Deserialize)]
struct State {
    #[serde(rename = "last-sync", deserialize_with = "present")]
    last_sync: Option<LastSync>,
}

#[derive(Debug, Deserialize)]
struct LastSync {
    root: PathBuf,
}

/// Reads a field that may be `null` but not missing. A custom reader stops serde from
/// interpreting a missing `Option` field as `None`.
fn present<'de, D: Deserializer<'de>>(fields: D) -> Result<Option<LastSync>, D::Error> {
    Option::deserialize(fields)
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    struct Trial {
        _root: TempDir,
        home: PathBuf,
        project: PathBuf,
    }

    impl Trial {
        fn new() -> Self {
            let root = TempDir::new().unwrap();
            let home = root.path().join("home");
            let project = root.path().join("project");
            fs::create_dir_all(&home).unwrap();
            fs::create_dir_all(&project).unwrap();
            Self {
                _root: root,
                home,
                project,
            }
        }

        fn records(&self) -> PathBuf {
            self.home.join(".symposium/cache/workspaces")
        }

        fn record(&self, name: &str, contents: &str) -> PathBuf {
            let path = self.records().join(name).join("state.json");
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, contents).unwrap();
            path
        }

        fn synced(&self, name: &str, root: &Path) {
            self.record(
                name,
                &serde_json::json!({ "last-sync": { "root": root } }).to_string(),
            );
        }

        fn read(&self) -> SyncRecords {
            super::read(&self.home, &self.records())
        }
    }

    #[test]
    fn reads_successful_and_empty_records_without_interpreting_them() {
        let trial = Trial::new();
        trial.synced("project-a", &trial.project);
        trial.record("project-b", r#"{"last-sync":null}"#);

        let records = trial.read();

        assert_eq!(records.observations().len(), 2);
        assert!(matches!(
            &records.observations()[0],
            SyncObservation::Successful { root, .. } if root == &trial.project
        ));
        assert!(matches!(
            &records.observations()[1],
            SyncObservation::NotYet { .. }
        ));
        assert!(matches!(
            records.completeness(),
            Completeness::Complete { .. }
        ));
    }

    #[test]
    fn a_missing_records_directory_is_a_complete_empty_observation() {
        let trial = Trial::new();

        let records = trial.read();

        assert!(records.observations().is_empty());
        assert!(matches!(
            records.completeness(),
            Completeness::Complete { source } if source.as_str() == RETAINED_ROOT
        ));
    }

    #[test]
    fn a_historical_root_is_kept_even_when_it_no_longer_exists() {
        let trial = Trial::new();
        let absent = trial.home.join("absent");
        trial.synced("absent-a", &absent);

        let records = trial.read();

        assert!(matches!(
            &records.observations()[0],
            SyncObservation::Successful { root, .. } if root == &absent
        ));
        assert!(matches!(
            records.completeness(),
            Completeness::Complete { .. }
        ));
    }

    #[test]
    fn malformed_relative_and_oversized_records_are_explicit_gaps() {
        let cases = [
            ("bad-json", "not json", GapReason::Malformed),
            ("missing", "{}", GapReason::Malformed),
            (
                "relative",
                r#"{"last-sync":{"root":"project"}}"#,
                GapReason::RelativeRoot,
            ),
        ];
        for (name, contents, expected) in cases {
            let trial = Trial::new();
            trial.record(name, contents);
            let records = trial.read();

            let gaps = records.completeness().gaps().collect::<Vec<_>>();
            assert_eq!(gaps.len(), 1, "{name}");
            assert_eq!(gaps[0].reason, expected, "{name}");
        }

        let trial = Trial::new();
        trial.record("large", &" ".repeat(MAX_RECORD_BYTES as usize + 1));
        let gaps = trial
            .read()
            .completeness()
            .gaps()
            .cloned()
            .collect::<Vec<_>>();
        assert_eq!(gaps[0].reason, GapReason::Unreadable);
    }

    #[test]
    fn readable_records_and_gaps_are_both_retained() {
        let trial = Trial::new();
        trial.record("broken-a", "not json");
        trial.synced("project-b", &trial.project);

        let records = trial.read();

        assert_eq!(records.observations().len(), 1);
        assert_eq!(records.completeness().gaps().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn links_are_gaps_and_are_never_followed() {
        use std::os::unix::fs::symlink;

        let trial = Trial::new();
        let elsewhere = trial.home.join("elsewhere");
        fs::create_dir_all(&elsewhere).unwrap();
        let link = trial.home.join(".symposium");
        symlink(&elsewhere, &link).unwrap();

        let records = trial.read();

        let [gap] = records.completeness().gaps().collect::<Vec<_>>()[..] else {
            panic!("expected one gap")
        };
        assert_eq!(gap.source.as_str(), RETAINED_ROOT);
        assert_eq!(gap.reason, GapReason::NotDirectory);
    }

    #[cfg(unix)]
    #[test]
    fn record_links_and_linked_record_directories_are_gaps() {
        use std::os::unix::fs::symlink;

        let trial = Trial::new();
        let target = trial.home.join("forged.json");
        fs::write(&target, r#"{"last-sync":null}"#).unwrap();
        let record = trial.records().join("linked-file/state.json");
        fs::create_dir_all(record.parent().unwrap()).unwrap();
        symlink(&target, &record).unwrap();
        let elsewhere = trial.home.join("elsewhere");
        fs::create_dir_all(&elsewhere).unwrap();
        fs::create_dir_all(trial.records()).unwrap();
        symlink(&elsewhere, trial.records().join("linked-directory")).unwrap();

        let records = trial.read();
        let gaps = records.completeness().gaps().collect::<Vec<_>>();

        assert_eq!(gaps.len(), 2);
        assert!(gaps.iter().any(|gap| {
            gap.source.as_str().ends_with("linked-file/state.json")
                && gap.reason == GapReason::Unreadable
        }));
        assert!(gaps.iter().any(|gap| {
            gap.source.as_str().ends_with("linked-directory")
                && gap.reason == GapReason::NotDirectory
        }));
    }

    #[cfg(windows)]
    #[test]
    fn a_record_directory_junction_is_a_gap() {
        use std::process::Command;

        let trial = Trial::new();
        let elsewhere = trial.home.join("elsewhere");
        fs::create_dir_all(&elsewhere).unwrap();
        fs::create_dir_all(trial.records()).unwrap();
        let junction = trial.records().join("linked-directory");
        let output = Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "New-Item -ItemType Junction -Path $env:SYNC_JUNCTION -Target $env:SYNC_TARGET | Out-Null",
            ])
            .env("SYNC_JUNCTION", &junction)
            .env("SYNC_TARGET", &elsewhere)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "cannot create test junction: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );

        let records = trial.read();
        let [gap] = records.completeness().gaps().collect::<Vec<_>>()[..] else {
            panic!("expected one gap")
        };

        assert!(gap.source.as_str().ends_with("linked-directory"));
        assert_eq!(gap.reason, GapReason::NotDirectory);
    }

    #[test]
    fn too_many_entries_are_one_order_independent_gap() {
        let trial = Trial::new();
        for index in 0..=MAX_CACHE_ENTRIES {
            let root = if index == MAX_CACHE_ENTRIES {
                &trial.project
            } else {
                &trial.home
            };
            trial.synced(&format!("workspace-{index:03}"), root);
        }

        let records = trial.read();
        let gaps = records.completeness().gaps().collect::<Vec<_>>();

        assert!(records.observations().is_empty());
        assert_eq!(gaps.len(), 1);
        assert_eq!(gaps[0].source.as_str(), RETAINED_ROOT);
        assert_eq!(gaps[0].reason, GapReason::ScanLimitExceeded);
    }

    #[cfg(unix)]
    #[test]
    fn a_non_utf8_entry_is_an_explicit_root_gap() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt as _;

        let trial = Trial::new();
        fs::create_dir_all(trial.records()).unwrap();
        fs::create_dir(trial.records().join(OsString::from_vec(vec![0xff]))).unwrap();

        let records = trial.read();
        let gaps = records.completeness().gaps().collect::<Vec<_>>();

        assert!(records.observations().is_empty());
        assert_eq!(gaps.len(), 1);
        assert_eq!(gaps[0].source.as_str(), RETAINED_ROOT);
        assert_eq!(gaps[0].reason, GapReason::UnrepresentableEntry);
    }
}
