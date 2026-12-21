//! The `sync_recorded` finding derived from retained cache observations.

use crate::observe::path::PathIdentity;
use crate::observe::sync::{Completeness, EvidenceGap, SyncRecords, SyncSource as CacheSource};

use super::crosscheck::{Check, Concern, Reason, Source as CrosscheckSource};
use super::{Finding, FindingStatus, Premise, Proof, RulesetVersion};

// Bump this when the cache-to-finding or cross-check-to-claim rules change meaning.
const RULESET_VERSION: RulesetVersion = RulesetVersion::new(1);

/// What the retained cache establishes about a successful sync of this project.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SyncFinding {
    Recorded,
    NotRecorded,
    Unknown,
}

/// The rule that turns the cache finding and its cross-checks into the claim status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SyncRule {
    MatchingRecordSatisfiesSync,
    CompleteScanContradictsSync,
    CacheEvidenceIncomplete,
    EvidenceContested,
}

/// One derivation step in the proof of the `sync_recorded` claim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SyncStep {
    Rule(SyncRule),
    CacheFinding(SyncFinding),
    /// Why an observation outside the cache weakens that cache's evidence.
    EvidenceIntegrity(Reason),
}

/// One retained fact supporting the cache finding or an integrity cross-check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SyncEvidence {
    /// A readable record named the project.
    Record(CacheSource),
    /// The cache was fully enumerable and contained no matching record.
    CompleteScan(CacheSource),
    /// A gap could have hidden a matching record.
    EvidenceGap(EvidenceGap),
    /// The observation outside the cache from which an integrity step was derived.
    Crosscheck(CrosscheckSource),
}

/// The observation record and the finding purely derived from it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SyncAssessment {
    finding: SyncFinding,
    sources: Vec<SyncEvidence>,
    records: SyncRecords,
}

impl SyncAssessment {
    pub(crate) fn finding(&self) -> SyncFinding {
        self.finding
    }

    #[cfg(test)]
    pub(crate) fn from_parts(
        finding: SyncFinding,
        sources: Vec<SyncEvidence>,
        records: SyncRecords,
    ) -> Self {
        Self {
            finding,
            sources,
            records,
        }
    }
}

/// The claim that Symposium recorded a successful sync, with its complete derivation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SyncRecorded {
    finding: Finding<SyncRecordedClaim, SyncStep, SyncEvidence>,
    records: SyncRecords,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SyncRecordedClaim;

impl SyncRecorded {
    pub(crate) fn status(&self) -> FindingStatus {
        self.finding.status()
    }

    pub(crate) fn ruleset_version(&self) -> u32 {
        self.finding.ruleset().get()
    }

    pub(crate) fn proof(&self) -> &Proof<SyncStep, SyncEvidence> {
        self.finding.proof()
    }

    pub(crate) fn records(&self) -> &SyncRecords {
        &self.records
    }
}

/// Infers what the retained cache says about a successful sync of `project`.
///
/// A matching record settles the positive claim even when another record is damaged.
/// Absence is conclusive only after a complete scan.
pub(crate) fn assess(records: SyncRecords, project: &PathIdentity) -> SyncAssessment {
    let matching = records
        .observations()
        .iter()
        .filter_map(|observation| match observation {
            crate::observe::sync::SyncObservation::Successful { source, root }
                if project.matches(root) =>
            {
                Some(SyncEvidence::Record(source.clone()))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    let (finding, sources) = if matching.is_empty() {
        match records.completeness() {
            Completeness::Complete { source } => (
                SyncFinding::NotRecorded,
                vec![SyncEvidence::CompleteScan(source.clone())],
            ),
            Completeness::Incomplete { .. } => (
                SyncFinding::Unknown,
                records
                    .completeness()
                    .gaps()
                    .cloned()
                    .map(SyncEvidence::EvidenceGap)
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

/// Decides the `sync_recorded` claim from the cache assessment and every check made
/// against observations outside that cache.
pub(crate) fn decide(assessment: SyncAssessment, checks: Vec<Check>) -> SyncRecorded {
    let SyncAssessment {
        finding,
        sources,
        records,
    } = assessment;
    let cache_status = match finding {
        SyncFinding::Recorded | SyncFinding::NotRecorded => FindingStatus::Satisfied,
        SyncFinding::Unknown => FindingStatus::Unknown,
    };
    let cache = Proof::derived(
        SyncStep::CacheFinding(finding),
        cache_status,
        sources.into_iter().map(Premise::evidence).collect(),
    );
    let (rule, status) = if checks.is_empty() {
        match finding {
            SyncFinding::Recorded => (
                SyncRule::MatchingRecordSatisfiesSync,
                FindingStatus::Satisfied,
            ),
            SyncFinding::NotRecorded => (
                SyncRule::CompleteScanContradictsSync,
                FindingStatus::Contradicted,
            ),
            SyncFinding::Unknown => (SyncRule::CacheEvidenceIncomplete, FindingStatus::Unknown),
        }
    } else {
        (SyncRule::EvidenceContested, FindingStatus::Unknown)
    };
    let mut premises = Vec::with_capacity(1 + checks.len());
    premises.push(Premise::derived(cache));
    premises.extend(checks.into_iter().map(integrity_proof));
    let proof = Proof::derived(SyncStep::Rule(rule), status, premises);
    SyncRecorded {
        finding: Finding::new(SyncRecordedClaim, RULESET_VERSION, proof),
        records,
    }
}

fn integrity_proof(check: Check) -> Premise<SyncStep, SyncEvidence> {
    let (concern, source) = check.into_parts();
    let (status, reason) = match concern {
        Concern::Contradiction(reason) => (FindingStatus::Contradicted, reason),
        Concern::Uncertainty(reason) => (FindingStatus::Unknown, reason),
    };
    Premise::derived(Proof::derived(
        SyncStep::EvidenceIntegrity(reason),
        status,
        vec![Premise::evidence(SyncEvidence::Crosscheck(source))],
    ))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::num::NonZeroUsize;
    use std::path::{Path, PathBuf};

    use tempfile::TempDir;

    use super::*;
    use crate::expect::crosscheck::Source as CrosscheckSource;
    use crate::observe::client_hook::{
        ClientHooks, Completeness as HookCompleteness, HookEvent, HookRuns,
    };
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
            assess(
                sync::read(&self.home, &self.records()),
                &self.project_identity,
            )
        }
    }

    fn assessment(finding: SyncFinding) -> SyncAssessment {
        let scan = CacheSource::named("sync-records");
        let (sources, completeness) = match finding {
            SyncFinding::Recorded => (
                vec![SyncEvidence::Record(CacheSource::named(
                    "sync-records/project-a/state.json",
                ))],
                Completeness::Complete {
                    source: scan.clone(),
                },
            ),
            SyncFinding::NotRecorded => (
                vec![SyncEvidence::CompleteScan(scan.clone())],
                Completeness::Complete {
                    source: scan.clone(),
                },
            ),
            SyncFinding::Unknown => {
                let gap = EvidenceGap {
                    source: CacheSource::named("sync-records/broken-a/state.json"),
                    reason: crate::observe::sync::GapReason::Malformed,
                };
                (
                    vec![SyncEvidence::EvidenceGap(gap.clone())],
                    Completeness::Incomplete {
                        first: gap,
                        additional: Vec::new(),
                    },
                )
            }
        };
        SyncAssessment::from_parts(finding, sources, SyncRecords::new(Vec::new(), completeness))
    }

    #[test]
    fn a_matching_observation_establishes_a_successful_sync() {
        let trial = Trial::new();
        let record = CacheSource::named("sync-records/project-a/state.json");
        let records = SyncRecords::new(
            vec![crate::observe::sync::SyncObservation::Successful {
                source: record,
                root: trial.project.clone(),
            }],
            Completeness::Complete {
                source: CacheSource::named("sync-records"),
            },
        );

        let assessment = assess(records, &trial.project_identity);

        assert_eq!(assessment.finding, SyncFinding::Recorded);
        assert!(matches!(assessment.sources[..], [SyncEvidence::Record(_)]));
    }

    #[test]
    fn a_complete_observation_without_a_match_establishes_absence() {
        let trial = Trial::new();
        let elsewhere = trial.home.join("elsewhere");
        let scan = CacheSource::named("sync-records");
        let records = SyncRecords::new(
            vec![crate::observe::sync::SyncObservation::Successful {
                source: CacheSource::named("sync-records/elsewhere-a/state.json"),
                root: elsewhere,
            }],
            Completeness::Complete {
                source: scan.clone(),
            },
        );

        let assessment = assess(records, &trial.project_identity);

        assert_eq!(assessment.finding, SyncFinding::NotRecorded);
        assert!(matches!(
            assessment.sources[..],
            [SyncEvidence::CompleteScan(_)]
        ));
    }

    #[test]
    fn an_incomplete_observation_without_a_match_leaves_the_claim_unknown() {
        let trial = Trial::new();
        let gap = EvidenceGap {
            source: CacheSource::named("sync-records/broken-a/state.json"),
            reason: crate::observe::sync::GapReason::Malformed,
        };
        let records = SyncRecords::new(
            Vec::new(),
            Completeness::Incomplete {
                first: gap,
                additional: Vec::new(),
            },
        );

        let assessment = assess(records, &trial.project_identity);

        assert_eq!(assessment.finding, SyncFinding::Unknown);
        assert!(matches!(
            assessment.sources[..],
            [SyncEvidence::EvidenceGap(_)]
        ));
    }

    #[test]
    fn a_matching_observation_settles_the_claim_despite_an_unrelated_gap() {
        let trial = Trial::new();
        let records = SyncRecords::new(
            vec![crate::observe::sync::SyncObservation::Successful {
                source: CacheSource::named("sync-records/project-b/state.json"),
                root: trial.project.clone(),
            }],
            Completeness::Incomplete {
                first: EvidenceGap {
                    source: CacheSource::named("sync-records/broken-a/state.json"),
                    reason: crate::observe::sync::GapReason::Malformed,
                },
                additional: Vec::new(),
            },
        );

        let assessment = assess(records, &trial.project_identity);

        assert_eq!(assessment.finding, SyncFinding::Recorded);
        assert!(matches!(assessment.sources[..], [SyncEvidence::Record(_)]));
        assert_eq!(assessment.records.completeness().gaps().count(), 1);
    }

    #[test]
    fn every_cache_finding_has_an_explicit_rule_and_status() {
        let cases = [
            (
                SyncFinding::Recorded,
                SyncRule::MatchingRecordSatisfiesSync,
                FindingStatus::Satisfied,
                FindingStatus::Satisfied,
            ),
            (
                SyncFinding::NotRecorded,
                SyncRule::CompleteScanContradictsSync,
                FindingStatus::Contradicted,
                FindingStatus::Satisfied,
            ),
            (
                SyncFinding::Unknown,
                SyncRule::CacheEvidenceIncomplete,
                FindingStatus::Unknown,
                FindingStatus::Unknown,
            ),
        ];

        for (cache_finding, rule, status, cache_status) in cases {
            let assessment = assessment(cache_finding);
            let sources = assessment.sources.clone();

            let recorded = decide(assessment, Vec::new());
            let cache = Proof::derived(
                SyncStep::CacheFinding(cache_finding),
                cache_status,
                sources.into_iter().map(Premise::evidence).collect(),
            );
            let expected =
                Proof::derived(SyncStep::Rule(rule), status, vec![Premise::derived(cache)]);

            assert_eq!(recorded.status(), status);
            assert_eq!(recorded.ruleset_version(), 1);
            assert_eq!(recorded.proof(), &expected);
        }
    }

    #[test]
    fn concerns_are_integrity_steps_and_leave_the_claim_unknown() {
        let contradiction = Reason::HookAbsent {
            event: HookEvent::SessionStart,
        };
        let assessment = assessment(SyncFinding::Recorded);
        let cache_sources = assessment.sources.clone();
        let hooks = ClientHooks::Reported(HookRuns::new(
            Vec::new(),
            &[HookEvent::SessionStart],
            HookCompleteness::Complete {
                ending_line: NonZeroUsize::MIN,
            },
        ));

        let recorded = decide(
            assessment,
            crate::expect::crosscheck::sync_record(SyncFinding::Recorded, &hooks),
        );
        let cache = Proof::derived(
            SyncStep::CacheFinding(SyncFinding::Recorded),
            FindingStatus::Satisfied,
            cache_sources.into_iter().map(Premise::evidence).collect(),
        );
        let integrity = Premise::derived(Proof::derived(
            SyncStep::EvidenceIntegrity(contradiction),
            FindingStatus::Contradicted,
            vec![Premise::evidence(SyncEvidence::Crosscheck(
                CrosscheckSource::HookRecord {
                    event: HookEvent::SessionStart,
                    results: Vec::new(),
                    complete: true,
                },
            ))],
        ));
        let expected = Proof::derived(
            SyncStep::Rule(SyncRule::EvidenceContested),
            FindingStatus::Unknown,
            vec![Premise::derived(cache), integrity],
        );

        assert_eq!(recorded.status(), FindingStatus::Unknown);
        assert_eq!(recorded.proof(), &expected);
    }

    #[test]
    fn every_cache_finding_becomes_unknown_when_integrity_is_contested() {
        let cases = [
            (
                Concern::Contradiction(Reason::HookAbsent {
                    event: HookEvent::SessionStart,
                }),
                CrosscheckSource::HookRecord {
                    event: HookEvent::SessionStart,
                    results: Vec::new(),
                    complete: true,
                },
                FindingStatus::Contradicted,
            ),
            (
                Concern::Uncertainty(Reason::HookRecordIncomplete {
                    event: HookEvent::SessionStart,
                }),
                CrosscheckSource::HookRecord {
                    event: HookEvent::SessionStart,
                    results: Vec::new(),
                    complete: false,
                },
                FindingStatus::Unknown,
            ),
        ];

        for cache_finding in [
            SyncFinding::Recorded,
            SyncFinding::NotRecorded,
            SyncFinding::Unknown,
        ] {
            for (concern, source, integrity_status) in &cases {
                let recorded = decide(
                    assessment(cache_finding),
                    vec![Check::from_parts(concern.clone(), source.clone())],
                );
                let proof = recorded.proof();

                assert_eq!(recorded.status(), FindingStatus::Unknown);
                assert_eq!(proof.step(), &SyncStep::Rule(SyncRule::EvidenceContested));
                assert_eq!(proof.premises().len(), 2);
                let Premise::Derived(integrity) = &proof.premises()[1] else {
                    panic!("the outside check must remain a derived integrity step");
                };
                assert_eq!(integrity.status(), *integrity_status);
                assert_eq!(
                    integrity.premises(),
                    [Premise::evidence(SyncEvidence::Crosscheck(source.clone()))]
                );
            }
        }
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

        let assessment = assess(sync::read(&home, &records), &identity);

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
        let assessment = assess(sync::read(&trial.home(), &records), &project);
        let recorded = decide(assessment, Vec::new());
        assert_eq!(recorded.status(), FindingStatus::Satisfied);
    }
}
