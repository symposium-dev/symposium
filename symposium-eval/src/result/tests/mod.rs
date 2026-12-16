//! Each shape a result can take, pinned as a snapshot of its whole JSON. Hashes change
//! with `evals/` and the crate, so they are redacted.

mod refused;
mod written;

use std::io;
use std::num::NonZeroUsize;
use std::path::Path;
use std::time::Duration;

use insta::assert_json_snapshot;

use super::*;
use crate::client::{
    CappedText, ClientError, Ended, Execution, FileMutation, HookEvent, HookEvidence, HookRuns,
    ObservedPath, ShellCommand, Summary, Tokens, ToolActivity, ToolResult, Usage,
};
use crate::expect::config::{Change as ConfigChangeKind, ConfigChange, Root as ConfigRoot};
use crate::expect::crosscheck::{Concern, Extent, Protected, ProtectedRoot, Reason};
use crate::expect::decide::{Checked, Expectations, HookExpectation};
use crate::expect::installed::{InstallAssertion, InstallEvidence, SkillInstall};
use crate::expect::log::CallEvidence;
use crate::expect::sync::{self, SyncAssessment, SyncEvidence, SyncFinding, SyncRecorded};
use crate::expect::{Verdict, skill_use};
use crate::grade::{Grading, Outcome as Check, Report, Step, StepKind};
use crate::observe::skill::{
    AttemptResult, Completeness, EvidenceGap, LoadMethod, SkillLoadAttempt, SkillLoads,
};
use crate::observe::sync::{
    Completeness as SyncCompleteness, EvidenceGap as SyncEvidenceGap, GapReason, SyncObservation,
    SyncRecords, SyncSource,
};
use crate::run::test_support::{self, Host};
use crate::task::{CheckName, ExpectedHook, HookName, SkillExpectations, SkillName};

pub(super) fn provenance() -> Provenance {
    Provenance {
        client_version: Some("2.1.316".to_owned()),
        os: "linux x86_64".to_owned(),
        toolchain: Some("rustc 1.99.1".to_owned()),
        isolation: IsolationMode::Enforced,
        srt_version: Some("0.0.81".to_owned()),
        deadlines: Deadlines {
            setup: Duration::from_secs(120),
            agent: Duration::from_secs(600),
            grading: Duration::from_secs(300),
        },
    }
}

pub(super) fn execution(ended: Ended, usage: Usage) -> Execution {
    let skill = SkillName::new("rust-formatting").unwrap();
    Execution {
        transcript: "transcript.jsonl".into(),
        stderr: "stderr.log".into(),
        ended,
        elapsed: Duration::from_millis(1500),
        skill_loads: SkillLoads::new(
            vec![SkillLoadAttempt {
                skill,
                method: LoadMethod::SkillTool,
                call_line: NonZeroUsize::new(4).unwrap(),
                result: AttemptResult::Succeeded {
                    result_line: NonZeroUsize::new(5).unwrap(),
                },
            }],
            Completeness::Complete {
                ending_line: NonZeroUsize::new(8).unwrap(),
            },
        ),
        hooks: HookEvidence::Unsupported,
        activity: ToolActivity::unread(),
        summary: Summary {
            model: Some("claude-haiku-5-5".to_owned()),
            usage,
            response: Some("done".to_owned()),
        },
    }
}

pub(super) fn passing() -> Grading {
    let step = |kind| Step {
        kind,
        outcome: Check::Passed,
    };
    Grading::Graded(Report {
        outside_editable: Vec::new(),
        steps: vec![
            step(StepKind::Build),
            step(StepKind::TestLib),
            step(StepKind::Hidden(CheckName::new("double").unwrap())),
            step(StepKind::Fmt),
        ],
    })
}

fn unconcerned<T>(decided: T) -> Checked<T> {
    Checked {
        decided,
        concerns: Vec::new(),
    }
}

fn recorded_sync() -> SyncRecorded {
    let record = SyncSource::named("sync-records/project-a/state.json");
    let scan = SyncSource::named("sync-records");
    sync::decide(
        SyncAssessment::from_parts(
            SyncFinding::Recorded,
            vec![SyncEvidence::Record(record.clone())],
            SyncRecords::new(
                vec![SyncObservation::Successful {
                    source: record,
                    root: "/trial/project".into(),
                }],
                SyncCompleteness::Complete { source: scan },
            ),
        ),
        Vec::new(),
    )
}

/// Every expectation passing but the hook's, which a concern makes inconclusive.
pub(super) fn expectations() -> Expectations {
    let skill = SkillName::new("rust-formatting").unwrap();
    let hook = HookExpectation {
        hook: ExpectedHook {
            name: HookName::new("format-on-stop").unwrap(),
            event: HookEvent::Stop,
        },
        evidence: CallEvidence::Succeeded,
        records: 2,
    };
    let install = SkillInstall {
        skill: skill.clone(),
        assertion: InstallAssertion::Installed,
        evidence: InstallEvidence::Matching,
        verdict: Verdict::Pass,
        matching_copy: None,
    };
    Expectations {
        session_start: unconcerned(CallEvidence::Succeeded),
        sync: recorded_sync(),
        hooks: vec![Checked {
            decided: hook,
            concerns: vec![Concern::Contradiction(Reason::ExtraHookRecords {
                event: HookEvent::Stop,
                records: 2,
                runs: 1,
            })],
        }],
        installs: vec![unconcerned(install)],
        uses: skill_use(
            &SkillExpectations::using(vec![skill], Vec::new()),
            &SkillLoads::new(
                vec![SkillLoadAttempt {
                    skill: SkillName::new("rust-formatting").unwrap(),
                    method: LoadMethod::SkillTool,
                    call_line: NonZeroUsize::new(4).unwrap(),
                    result: AttemptResult::Succeeded {
                        result_line: NonZeroUsize::new(5).unwrap(),
                    },
                }],
                Completeness::Complete {
                    ending_line: NonZeroUsize::new(8).unwrap(),
                },
            ),
        ),
    }
}

fn arm(configuration: Configuration) -> Arm {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    match configuration {
        Configuration::Baseline => Arm::Baseline,
        Configuration::Symposium => Arm::Symposium(SymposiumBuild {
            version: "symposium 1.0.0".to_owned(),
            sha256: crate::digest::file(&manifest).unwrap(),
            revision: None,
        }),
    }
}

/// The result, or why there is none, of a `formatting` trial in `configuration` that
/// got as far as `reached`.
pub(super) fn try_result_of(
    configuration: Configuration,
    reached: Reached<'_>,
) -> Result<TrialResult, ResultError> {
    let host = Host::new();
    let batch = host.batch();
    let inputs = test_support::inputs(&batch, "formatting");
    let planned = Planned {
        task: inputs.task(),
        content_hash: inputs.digest(),
        client: Client::ClaudeCode,
        model: "haiku",
        arm: arm(configuration),
        trial: 3,
    };
    TrialResult::new(planned, provenance(), reached)
}

pub(super) fn result_of(configuration: Configuration, reached: Reached<'_>) -> TrialResult {
    try_result_of(configuration, reached).unwrap()
}

pub(super) fn graded<'a>(
    execution: &'a Execution,
    grading: &'a Grading,
    expectations: Option<&'a Expectations>,
) -> Reached<'a> {
    Reached::Graded {
        execution,
        grading,
        changes: &[],
        expectations,
    }
}

macro_rules! assert_result_snapshot {
    ($result:expr) => {
        assert_json_snapshot!($result, {
            ".task.content_hash" => "[hash]",
            ".symposium.sha256" => "[hash]",
        })
    };
}

#[test]
fn a_graded_symposium_trial() {
    let tokens = Tokens {
        input: 1,
        output: 2,
        cache_read: 3,
        cache_write: 4,
    };
    let execution = execution(Ended::Completed, Usage::Reported(tokens));
    let (grading, expectations) = (passing(), expectations());

    let result = result_of(
        Configuration::Symposium,
        graded(&execution, &grading, Some(&expectations)),
    );

    assert_result_snapshot!(result);
}

#[test]
fn every_skill_load_observation_has_a_stable_record() {
    let loaded = SkillName::new("loaded").unwrap();
    let attempted = SkillName::new("attempted").unwrap();
    let unresolved = SkillName::new("unresolved").unwrap();
    let absent = SkillName::new("absent").unwrap();
    let unexpected = SkillName::new("unexpected").unwrap();
    let mut execution = execution(Ended::Completed, Usage::Unknown);
    execution.skill_loads = SkillLoads::new(
        vec![
            SkillLoadAttempt {
                skill: loaded.clone(),
                method: LoadMethod::SkillTool,
                call_line: NonZeroUsize::new(4).unwrap(),
                result: AttemptResult::Succeeded {
                    result_line: NonZeroUsize::new(5).unwrap(),
                },
            },
            SkillLoadAttempt {
                skill: attempted.clone(),
                method: LoadMethod::FileRead,
                call_line: NonZeroUsize::new(6).unwrap(),
                result: AttemptResult::Failed {
                    result_line: NonZeroUsize::new(7).unwrap(),
                },
            },
            SkillLoadAttempt {
                skill: unresolved.clone(),
                method: LoadMethod::FileRead,
                call_line: NonZeroUsize::new(8).unwrap(),
                result: AttemptResult::Unresolved,
            },
            SkillLoadAttempt {
                skill: unexpected.clone(),
                method: LoadMethod::SkillTool,
                call_line: NonZeroUsize::new(9).unwrap(),
                result: AttemptResult::Succeeded {
                    result_line: NonZeroUsize::new(10).unwrap(),
                },
            },
        ],
        Completeness::Complete {
            ending_line: NonZeroUsize::new(11).unwrap(),
        },
    );
    let expected = SkillExpectations::using(
        vec![loaded, attempted, unresolved],
        vec![absent, unexpected],
    );
    let expectations = Expectations {
        session_start: unconcerned(CallEvidence::Succeeded),
        sync: recorded_sync(),
        hooks: Vec::new(),
        installs: Vec::new(),
        uses: crate::expect::skill_use(&expected, &execution.skill_loads),
    };
    let grading = passing();

    let result = result_of(
        Configuration::Symposium,
        graded(&execution, &grading, Some(&expectations)),
    );

    assert_result_snapshot!(result);
}

#[test]
fn every_skill_load_gap_has_a_stable_record() {
    let uncertain = SkillName::new("uncertain").unwrap();
    let mut execution = execution(Ended::Completed, Usage::Unknown);
    let gaps = vec![
        EvidenceGap::TranscriptDamaged,
        EvidenceGap::SessionEndMissing,
        EvidenceGap::UnattributedAttempt {
            call_line: NonZeroUsize::new(6).unwrap(),
        },
        EvidenceGap::UnreadableAttempt {
            call_line: NonZeroUsize::new(7).unwrap(),
        },
    ];
    execution.skill_loads = SkillLoads::new(Vec::new(), Completeness::from_gaps(gaps));
    let expected = SkillExpectations::using(vec![uncertain], Vec::new());
    let expectations = Expectations {
        session_start: unconcerned(CallEvidence::Succeeded),
        sync: recorded_sync(),
        hooks: Vec::new(),
        installs: Vec::new(),
        uses: crate::expect::skill_use(&expected, &execution.skill_loads),
    };
    let grading = passing();

    let result = result_of(
        Configuration::Symposium,
        graded(&execution, &grading, Some(&expectations)),
    );

    assert_result_snapshot!(result);
}

#[test]
fn every_sync_observation_has_a_stable_record() {
    let empty = SyncSource::named("sync-records/empty/state.json");
    let other = SyncSource::named("sync-records/other/state.json");
    let scan = SyncSource::named("sync-records");
    let sync = sync::decide(
        SyncAssessment::from_parts(
            SyncFinding::NotRecorded,
            vec![SyncEvidence::CompleteScan(scan.clone())],
            SyncRecords::new(
                vec![
                    SyncObservation::NotYet { source: empty },
                    SyncObservation::Successful {
                        source: other,
                        root: "/another/project".into(),
                    },
                ],
                SyncCompleteness::Complete { source: scan },
            ),
        ),
        Vec::new(),
    );
    let mut expectations = expectations();
    expectations.sync = sync;
    let execution = execution(Ended::Completed, Usage::Unknown);
    let grading = passing();

    let result = result_of(
        Configuration::Symposium,
        graded(&execution, &grading, Some(&expectations)),
    );

    assert_result_snapshot!(result);
}

#[test]
fn every_sync_gap_has_a_stable_record() {
    let gap = |name, reason| SyncEvidenceGap {
        source: SyncSource::named(&format!("sync-records/{name}/state.json")),
        reason,
    };
    let gaps = [
        gap("linked", GapReason::NotDirectory),
        gap("unreadable", GapReason::Unreadable),
        gap("malformed", GapReason::Malformed),
        gap("relative", GapReason::RelativeRoot),
        SyncEvidenceGap {
            source: SyncSource::named("sync-records"),
            reason: GapReason::ScanLimitExceeded,
        },
        SyncEvidenceGap {
            source: SyncSource::named("sync-records"),
            reason: GapReason::UnrepresentableEntry,
        },
    ];
    let sync = sync::decide(
        SyncAssessment::from_parts(
            SyncFinding::Unknown,
            gaps.iter()
                .cloned()
                .map(SyncEvidence::EvidenceGap)
                .collect(),
            SyncRecords::new(
                Vec::new(),
                SyncCompleteness::Incomplete {
                    first: gaps[0].clone(),
                    additional: gaps[1..].to_vec(),
                },
            ),
        ),
        Vec::new(),
    );
    let mut expectations = expectations();
    expectations.sync = sync;
    let execution = execution(Ended::Completed, Usage::Unknown);
    let grading = passing();

    let result = result_of(
        Configuration::Symposium,
        graded(&execution, &grading, Some(&expectations)),
    );

    assert_result_snapshot!(result);
}

#[test]
fn a_sync_crosscheck_has_a_stable_proof_record() {
    let mut expectations = expectations();
    let record = SyncSource::named("sync-records/project-a/state.json");
    let assessment = SyncAssessment::from_parts(
        SyncFinding::Recorded,
        vec![SyncEvidence::Record(record.clone())],
        SyncRecords::new(
            vec![SyncObservation::Successful {
                source: record,
                root: "/trial/project".into(),
            }],
            SyncCompleteness::Complete {
                source: SyncSource::named("sync-records"),
            },
        ),
    );
    let hooks = HookEvidence::Reported(HookRuns {
        runs: Vec::new(),
        observed: &[HookEvent::SessionStart],
        complete: true,
    });
    expectations.sync = sync::decide(
        assessment,
        crate::expect::crosscheck::sync_record(SyncFinding::Recorded, &hooks),
    );
    let execution = execution(Ended::Completed, Usage::Unknown);
    let grading = passing();

    let result = result_of(
        Configuration::Symposium,
        graded(&execution, &grading, Some(&expectations)),
    );

    assert_result_snapshot!(result);
}

#[test]
fn every_sync_crosscheck_source_has_a_stable_record() {
    let mut expectations = expectations();
    let record = SyncSource::named("sync-records/project-a/state.json");
    let assessment = SyncAssessment::from_parts(
        SyncFinding::Recorded,
        vec![SyncEvidence::Record(record.clone())],
        SyncRecords::new(
            vec![SyncObservation::Successful {
                source: record,
                root: "/trial/project".into(),
            }],
            SyncCompleteness::Complete {
                source: SyncSource::named("sync-records"),
            },
        ),
    );
    let hooks = HookEvidence::Reported(HookRuns {
        runs: Vec::new(),
        observed: &[HookEvent::SessionStart],
        complete: false,
    });
    let mutation = FileMutation {
        path: ObservedPath::Readable {
            reported: "state.json".to_owned(),
            resolved: None,
        },
        result: ToolResult::Missing,
    };
    let command = ShellCommand {
        text: CappedText::new("touch $SYNC_RECORD then-more", 18),
        result: ToolResult::Failed,
    };
    let config = ConfigChange {
        root: ConfigRoot::Project,
        file: ".claude/settings.local.json",
        change: ConfigChangeKind::Modified,
    };
    let activity = ToolActivity {
        mutations: vec![mutation],
        commands: vec![command],
        complete: false,
    };
    let host = Host::new();
    let batch = host.batch();
    let sync_records = batch
        .root()
        .join("trial-schema/home/.symposium/cache/workspaces");
    let protected = ProtectedRoot::new(&batch, Protected::SyncRecords, Extent::Tree, &sync_records);
    let mut checks = crate::expect::crosscheck::sync_record(SyncFinding::Recorded, &hooks);
    checks.extend(crate::expect::crosscheck::activity_checks(
        &protected, &activity,
    ));
    checks.extend(crate::expect::crosscheck::config_checks(&[config]));
    expectations.sync = sync::decide(assessment, checks);
    let execution = execution(Ended::Completed, Usage::Unknown);
    let grading = passing();

    let result = result_of(
        Configuration::Symposium,
        graded(&execution, &grading, Some(&expectations)),
    );

    assert_result_snapshot!(result);
}

#[test]
fn a_trial_stopped_before_launch() {
    let error = io::Error::other("the policy is missing");
    let reached = Reached::Setup {
        step: SetupStep::Prelaunch,
        error: &error,
    };

    assert_result_snapshot!(result_of(Configuration::Symposium, reached));
}

/// A session whose client could not be started, as `client::execute` leaves it.
pub(super) fn not_launched() -> Execution {
    let error = crate::grade::ProcessError::Spawn {
        program: "claude".into(),
        source: io::Error::from(io::ErrorKind::NotFound),
    };
    let mut execution = execution(Ended::NotLaunched(error.into()), Usage::Unknown);
    execution.elapsed = Duration::ZERO;
    execution.skill_loads = SkillLoads::unread();
    execution.summary = Summary::unread(Usage::Unknown);
    execution
}

#[test]
fn a_trial_whose_client_never_launched() {
    let execution = not_launched();
    let reached = Reached::Session {
        execution: &execution,
        changes: &[],
    };

    assert_result_snapshot!(result_of(Configuration::Symposium, reached));
}

#[test]
fn a_baseline_trial_whose_usage_is_unknown() {
    let execution = execution(Ended::Completed, Usage::Unknown);
    let grading = passing();

    let result = result_of(Configuration::Baseline, graded(&execution, &grading, None));

    assert_result_snapshot!(result);
}

#[test]
fn a_failed_session_on_a_client_without_usage() {
    let reported = ClientError::Reported("API Error: overloaded".to_owned());
    let execution = execution(Ended::Failed(reported), Usage::Unsupported);
    let grading = passing();

    let result = result_of(Configuration::Baseline, graded(&execution, &grading, None));

    assert_result_snapshot!(result);
}

#[cfg(unix)]
#[test]
fn a_grading_error_keeps_explicitly_partial_evidence() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use tempfile::TempDir;

    use crate::grade::process::{Backend, Finished, Invocation, Local};
    use crate::grade::testing::TaskFixture;
    use crate::grade::{
        GradeError, GradeLimits, GradingDirs, ProcessError, Submitted, grade as grade_submission,
    };

    struct BlocksReset<'a> {
        grading_root: &'a Path,
    }

    impl Backend for BlocksReset<'_> {
        fn run(
            &self,
            invocation: &Invocation,
            deadline: Duration,
            logs: &Path,
        ) -> Result<Finished, ProcessError> {
            let finished = Local.run(invocation, deadline, logs)?;
            if invocation
                .args
                .iter()
                .any(|argument| argument.to_string_lossy() == "--lib")
            {
                fs::set_permissions(self.grading_root, fs::Permissions::from_mode(0o000)).unwrap();
            }
            Ok(finished)
        }
    }

    let fixture = TaskFixture::new("");
    let submission = fixture.submission();
    fs::write(submission.path().join("src/lib.rs"), "pub fn works() {}").unwrap();
    fs::write(submission.path().join("notes.txt"), "outside editable").unwrap();
    let grading_dir = TempDir::new().unwrap();
    let grading_root = grading_dir.path().join("grading");
    fs::create_dir(&grading_root).unwrap();
    let grading = grade_submission(
        fixture.evals(),
        fixture.task(),
        Submitted::bare(submission.path()),
        &BlocksReset {
            grading_root: &grading_root,
        },
        &GradeLimits::default(),
        &GradingDirs::under(&grading_root),
    );
    fs::set_permissions(&grading_root, fs::Permissions::from_mode(0o700)).unwrap();

    let Grading::Infrastructure {
        error: GradeError::ResetWork { .. },
        partial: Some(partial),
    } = &grading
    else {
        panic!("expected a real reset failure with partial evidence: {grading:?}");
    };
    assert_eq!(partial.steps.len(), 2);
    let execution = execution(Ended::Completed, Usage::Unknown);
    let result = result_of(Configuration::Baseline, graded(&execution, &grading, None));
    let json = serde_json::to_value(result).unwrap();

    assert_eq!(json["outcome"]["result"], "grading_exclusion");
    assert_eq!(json["code"]["status"], "infrastructure_error");
    assert_eq!(json["code"]["partial"]["build"], "pass");
    assert_eq!(json["code"]["partial"]["cargo_test_lib"], "pass");
    assert_eq!(json["code"]["partial"]["hidden"], serde_json::json!({}));
    assert_eq!(
        json["code"]["partial"]["edits_outside_editable"],
        serde_json::json!(["added `notes.txt`"])
    );
}
