//! The `sync_recorded` finding derived from retained cache observations.

use crate::observe::path::PathIdentity;
use crate::observe::sync::{Completeness, EvidenceGap, SyncRecords, SyncSource};

use super::Verdict;

/// What the retained cache establishes about a successful sync of this project.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SyncFinding {
    Recorded,
    NotRecorded,
    Unknown,
}

impl SyncFinding {
    pub(crate) fn verdict(self) -> Verdict {
        match self {
            Self::Recorded => Verdict::Pass,
            Self::NotRecorded => Verdict::Fail,
            Self::Unknown => Verdict::Inconclusive,
        }
    }
}

/// One source that directly supports the finding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FindingSource {
    /// A readable record named the project.
    Record(SyncSource),
    /// The cache was fully enumerable and contained no matching record.
    CompleteScan(SyncSource),
    /// A gap could have hidden a matching record.
    EvidenceGap(EvidenceGap),
}

/// The observation record and the finding purely derived from it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SyncAssessment {
    pub(crate) finding: SyncFinding,
    pub(crate) sources: Vec<FindingSource>,
    pub(crate) records: SyncRecords,
}

impl SyncAssessment {
    pub(crate) fn verdict(&self) -> Verdict {
        self.finding.verdict()
    }
}

/// Decides whether the observed cache records a successful sync of `project`.
///
/// A matching record settles the positive claim even when another record is damaged.
/// Absence is conclusive only after a complete scan.
pub(crate) fn sync_record(records: SyncRecords, project: &PathIdentity) -> SyncAssessment {
    let matching = records
        .observations()
        .iter()
        .filter_map(|observation| match observation {
            crate::observe::sync::SyncObservation::Successful { source, root }
                if project.matches(root) =>
            {
                Some(FindingSource::Record(source.clone()))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    let (finding, sources) = if matching.is_empty() {
        match records.completeness() {
            Completeness::Complete { source } => (
                SyncFinding::NotRecorded,
                vec![FindingSource::CompleteScan(source.clone())],
            ),
            Completeness::Incomplete { .. } => (
                SyncFinding::Unknown,
                records
                    .completeness()
                    .gaps()
                    .cloned()
                    .map(FindingSource::EvidenceGap)
                    .collect(),
            ),
        }
    } else {
        (SyncFinding::Recorded, matching)
    };
    SyncAssessment {
        finding,
        sources,
        records,
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    use tempfile::TempDir;

    use super::*;
    use crate::observe::sync;

    struct Trial {
        _root: TempDir,
        home: PathBuf,
        project: PathBuf,
        project_identity: PathIdentity,
    }

    impl Trial {
        fn new() -> Self {
            let root = TempDir::new().unwrap();
            let home = root.path().join("home");
            let project = root.path().join("project");
            fs::create_dir_all(&home).unwrap();
            fs::create_dir_all(&project).unwrap();
            let project_identity = PathIdentity::before_launch(&project);
            Self {
                _root: root,
                home,
                project,
                project_identity,
            }
        }

        fn records(&self) -> PathBuf {
            self.home.join(".symposium/cache/workspaces")
        }

        fn record(&self, name: &str, contents: &str) {
            let path = self.records().join(name).join("state.json");
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, contents).unwrap();
        }

        fn synced(&self, name: &str, root: &Path) {
            self.record(
                name,
                &serde_json::json!({ "last-sync": { "root": root } }).to_string(),
            );
        }

        fn assess(&self) -> SyncAssessment {
            sync_record(
                sync::read(&self.home, &self.records()),
                &self.project_identity,
            )
        }
    }

    #[test]
    fn a_matching_observation_establishes_a_successful_sync() {
        let trial = Trial::new();
        let record = SyncSource::named("sync-records/project-a/state.json");
        let records = SyncRecords::new(
            vec![crate::observe::sync::SyncObservation::Successful {
                source: record,
                root: trial.project.clone(),
            }],
            Completeness::Complete {
                source: SyncSource::named("sync-records"),
            },
        );

        let assessment = sync_record(records, &trial.project_identity);

        assert_eq!(assessment.finding, SyncFinding::Recorded);
        assert!(matches!(assessment.sources[..], [FindingSource::Record(_)]));
        assert_eq!(assessment.verdict(), Verdict::Pass);
    }

    #[test]
    fn a_complete_observation_without_a_match_establishes_absence() {
        let trial = Trial::new();
        let elsewhere = trial.home.join("elsewhere");
        let scan = SyncSource::named("sync-records");
        let records = SyncRecords::new(
            vec![crate::observe::sync::SyncObservation::Successful {
                source: SyncSource::named("sync-records/elsewhere-a/state.json"),
                root: elsewhere,
            }],
            Completeness::Complete {
                source: scan.clone(),
            },
        );

        let assessment = sync_record(records, &trial.project_identity);

        assert_eq!(assessment.finding, SyncFinding::NotRecorded);
        assert!(matches!(
            assessment.sources[..],
            [FindingSource::CompleteScan(_)]
        ));
        assert_eq!(assessment.verdict(), Verdict::Fail);
    }

    #[test]
    fn an_incomplete_observation_without_a_match_leaves_the_claim_unknown() {
        let trial = Trial::new();
        let gap = EvidenceGap {
            source: SyncSource::named("sync-records/broken-a/state.json"),
            reason: crate::observe::sync::GapReason::Malformed,
        };
        let records = SyncRecords::new(
            Vec::new(),
            Completeness::Incomplete {
                first: gap,
                additional: Vec::new(),
            },
        );

        let assessment = sync_record(records, &trial.project_identity);

        assert_eq!(assessment.finding, SyncFinding::Unknown);
        assert!(matches!(
            assessment.sources[..],
            [FindingSource::EvidenceGap(_)]
        ));
        assert_eq!(assessment.verdict(), Verdict::Inconclusive);
    }

    #[test]
    fn a_matching_observation_settles_the_claim_despite_an_unrelated_gap() {
        let trial = Trial::new();
        let records = SyncRecords::new(
            vec![crate::observe::sync::SyncObservation::Successful {
                source: SyncSource::named("sync-records/project-b/state.json"),
                root: trial.project.clone(),
            }],
            Completeness::Incomplete {
                first: EvidenceGap {
                    source: SyncSource::named("sync-records/broken-a/state.json"),
                    reason: crate::observe::sync::GapReason::Malformed,
                },
                additional: Vec::new(),
            },
        );

        let assessment = sync_record(records, &trial.project_identity);

        assert_eq!(assessment.finding, SyncFinding::Recorded);
        assert!(matches!(assessment.sources[..], [FindingSource::Record(_)]));
        assert_eq!(assessment.records.completeness().gaps().count(), 1);
    }

    #[test]
    fn a_historical_path_is_compared_by_its_pre_launch_identity() {
        let trial = Trial::new();
        let absent = trial.home.join("absent");
        trial.synced("absent-a", &absent);

        let assessment = trial.assess();

        assert_eq!(assessment.finding, SyncFinding::NotRecorded);
    }

    #[cfg(unix)]
    #[test]
    fn an_alias_captured_before_launch_matches_without_being_resolved_afterward() {
        use std::os::unix::fs::symlink;

        let root = TempDir::new().unwrap();
        let real = root.path().join("real-project");
        fs::create_dir(&real).unwrap();
        let linked = root.path().join("linked-project");
        symlink(&real, &linked).unwrap();
        let identity = PathIdentity::before_launch(&linked);
        let home = root.path().join("home");
        let records = home.join(".symposium/cache/workspaces");
        let state = records.join("project-a/state.json");
        fs::create_dir_all(state.parent().unwrap()).unwrap();
        fs::write(
            &state,
            serde_json::json!({ "last-sync": { "root": real } }).to_string(),
        )
        .unwrap();

        let assessment = sync_record(sync::read(&home, &records), &identity);

        assert_eq!(assessment.finding, SyncFinding::Recorded);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_added_after_launch_cannot_relabel_a_historical_root() {
        use std::os::unix::fs::symlink;

        let trial = Trial::new();
        let decoy = trial.home.join("decoy-project");
        symlink(&trial.project, &decoy).unwrap();
        trial.synced("decoy-a", &decoy);

        let assessment = trial.assess();

        assert_eq!(assessment.finding, SyncFinding::NotRecorded);
    }

    /// The real hook's record, read by this reader and interpreted by this rule: the
    /// contract between the producer, observation layer, and expectation layer.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "needs node, srt, and bubblewrap installed, and builds symposium"]
    fn the_session_start_hook_records_a_sync_this_rule_recognizes() {
        use crate::run::Configuration;
        use crate::run::client::Client;
        use crate::run::stage::{Audience, Tool};
        use crate::run::test_support::{RealSrt, api_key, built_symposium};

        let mut real = RealSrt::new(api_key());
        let tool = Tool::Executable(built_symposium());
        real.stage("symposium", &tool, Audience::Symposium);
        let trial = real.trial(1, Configuration::Symposium);
        real.set_up_symposium(&trial, Client::ClaudeCode);
        let records = trial.sync_records();
        let project = PathIdentity::before_launch(&trial.project());
        assert!(!records.exists(), "a record before the hook ran");
        let finished = real.run_session_start(&trial);

        assert!(finished.succeeded(), "{}", finished.stderr.tail());
        assert_eq!(
            sync_record(sync::read(&trial.home(), &records), &project).finding,
            SyncFinding::Recorded
        );
    }
}
