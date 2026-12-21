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
use crate::client::{ClientError, Ended, Execution, Summary, Tokens, Usage};
use crate::expect::config::{Change as ConfigChangeKind, ConfigChange, Root as ConfigRoot};
use crate::expect::crosscheck::{Extent, Protected, ProtectedRoot};
use crate::expect::decide::{Expectations, HookExpectation};
use crate::expect::hooks::{
    self, HookAssessment, HookEvidence as HookProofEvidence, HookFinding, HookSucceeded,
};
use crate::expect::installed::{
    self, InstallAssertion, InstallAssessment, InstallEvidence as InstallProofEvidence,
    InstallFinding,
};
use crate::expect::skill_use;
use crate::expect::sync::{self, SyncAssessment, SyncEvidence, SyncFinding, SyncRecorded};
use crate::grade::{Grading, Outcome as Check, Report, Step, StepKind};
use crate::observe::activity::{
    CappedText, Completeness as ActivityCompleteness, EvidenceGap as ActivityGap, FileMutation,
    ObservedPath, ShellCommand, ToolActivity, ToolObservation, ToolResult,
};
use crate::observe::client_hook::{
    ClientHooks, Completeness as ClientHookCompleteness, EvidenceGap as ClientHookGap, HookEvent,
    HookResult as ClientHookResult, HookRun as ClientHookRun, HookRuns as ClientHookRuns,
    TranscriptSpan as ClientHookSource,
};
use crate::observe::hook::{
    Completeness as HookCompleteness, EvidenceGap as HookEvidenceGap, GapReason as HookGapReason,
    HookLog, HookObservation, HookSource, PluginCall, TraceCall,
};
use crate::observe::install::{
    ComparisonBasis, Completeness as InstallCompleteness, CopyComparison, CopyObservation,
    EvidenceGap as InstallEvidenceGap, GapReason as InstallGapReason, InstallSource,
    InstalledCopies, SourceGapReason,
};
use crate::observe::skill::{
    AttemptResult, Completeness, EvidenceGap, LoadMethod, SkillLoadAttempt, SkillLoads,
};
use crate::observe::sync::{
    Completeness as SyncCompleteness, EvidenceGap as SyncEvidenceGap, GapReason, SyncObservation,
    SyncRecords, SyncSource,
};
use crate::observe::transcript::CallSpan;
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
        hooks: ClientHooks::Unsupported,
        activity: ToolActivity::new(
            Vec::new(),
            ActivityCompleteness::Complete {
                ending_line: NonZeroUsize::new(8).unwrap(),
            },
        ),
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

fn hook_trace() -> HookLog<TraceCall> {
    HookLog::new(
        vec![HookObservation {
            value: TraceCall {
                event: "SessionStart".to_owned(),
                agent: "claude".to_owned(),
                exit_code: 0,
            },
            source: HookSource::trace(1),
        }],
        HookCompleteness::Complete {
            source: HookSource::trace_root(),
        },
    )
}

fn hook_records() -> HookLog<PluginCall> {
    HookLog::new(
        vec![
            HookObservation {
                value: PluginCall {
                    hook: "format-on-stop".to_owned(),
                    exit_code: 0,
                },
                source: HookSource::records(1),
            },
            HookObservation {
                value: PluginCall {
                    hook: "format-on-stop".to_owned(),
                    exit_code: 0,
                },
                source: HookSource::records(2),
            },
        ],
        HookCompleteness::Complete {
            source: HookSource::records_root(),
        },
    )
}

fn expected_hook(name: &str, event: HookEvent) -> ExpectedHook {
    ExpectedHook {
        name: HookName::new(name).unwrap(),
        event,
    }
}

fn client_hook_run(event: HookEvent, result: ClientHookResult, line: usize) -> ClientHookRun {
    ClientHookRun {
        event,
        result,
        source: ClientHookSource::responded(None, NonZeroUsize::new(line).unwrap()),
    }
}

fn client_hooks(
    runs: Vec<ClientHookRun>,
    observed: &'static [HookEvent],
    complete: bool,
) -> ClientHooks {
    let completeness = if complete {
        ClientHookCompleteness::Complete {
            ending_line: NonZeroUsize::new(runs.len() + 1).unwrap(),
        }
    } else {
        ClientHookCompleteness::incomplete(ClientHookGap::TranscriptDamaged { line: None })
    };
    ClientHooks::Reported(ClientHookRuns::new(runs, observed, completeness))
}

fn hook_finding<C>(
    claim: C,
    finding: HookFinding,
    sources: Vec<HookProofEvidence>,
) -> HookSucceeded<C> {
    hooks::decide(
        HookAssessment::from_parts(claim, finding, sources),
        Vec::new(),
    )
}

fn successful_hook<C>(claim: C, source: HookSource) -> HookSucceeded<C> {
    hook_finding(
        claim,
        HookFinding::Succeeded,
        vec![HookProofEvidence::Observation(source)],
    )
}

/// Every expectation passing but the hook's, which a concern makes inconclusive.
pub(super) fn expectations() -> Expectations {
    let skill = SkillName::new("rust-formatting").unwrap();
    let expected_hook = ExpectedHook {
        name: HookName::new("format-on-stop").unwrap(),
        event: HookEvent::Stop,
    };
    let hook = HookExpectation {
        finding: hooks::decide(
            HookAssessment::from_parts(
                expected_hook,
                HookFinding::Succeeded,
                vec![HookProofEvidence::Observation(HookSource::records(1))],
            ),
            crate::expect::crosscheck::plugin_hook_record(
                HookFinding::Succeeded,
                2,
                &HookEvent::Stop,
                &client_hooks(
                    vec![client_hook_run(
                        HookEvent::Stop,
                        ClientHookResult::Succeeded { exit_code: Some(0) },
                        1,
                    )],
                    &[HookEvent::Stop],
                    true,
                ),
            ),
        ),
        records: 2,
    };
    let install_source = InstallSource::named("submission/.claude/skills/rust-formatting");
    let install = installed::decide(
        InstallAssessment::from_parts(
            skill.clone(),
            InstallAssertion::Installed,
            InstallFinding::Matching,
            vec![InstallProofEvidence::Observation(install_source.clone())],
            InstalledCopies::new(
                vec![CopyObservation {
                    source: install_source,
                    comparison: CopyComparison::Matching,
                }],
                InstallCompleteness::Complete {
                    source: InstallSource::named("submission/.claude/skills"),
                },
                ComparisonBasis::Available,
            ),
        ),
        Vec::new(),
    );
    Expectations {
        hook_trace: hook_trace(),
        session_start: successful_hook(Client::ClaudeCode, HookSource::trace(1)),
        sync: recorded_sync(),
        hook_records: hook_records(),
        hooks: vec![hook],
        installs: vec![install],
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
fn every_transcript_hook_fact_has_a_stable_record() {
    const OBSERVED: &[HookEvent] = &[HookEvent::SessionStart, HookEvent::Stop];

    let mut execution = execution(Ended::Completed, Usage::Unknown);
    execution.hooks = client_hooks(
        vec![
            client_hook_run(
                HookEvent::SessionStart,
                ClientHookResult::Succeeded { exit_code: Some(0) },
                1,
            ),
            client_hook_run(
                HookEvent::Stop,
                ClientHookResult::Failed { exit_code: Some(2) },
                2,
            ),
            client_hook_run(
                HookEvent::Stop,
                ClientHookResult::Cancelled { exit_code: None },
                3,
            ),
            client_hook_run(HookEvent::Stop, ClientHookResult::NoResponse, 4),
            client_hook_run(
                HookEvent::Other("Notification".to_owned()),
                ClientHookResult::Other {
                    outcome: "deferred".to_owned(),
                    exit_code: Some(7),
                },
                5,
            ),
        ],
        OBSERVED,
        false,
    );
    let grading = passing();

    let result = result_of(Configuration::Baseline, graded(&execution, &grading, None));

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
        hook_trace: hook_trace(),
        session_start: successful_hook(Client::ClaudeCode, HookSource::trace(1)),
        sync: recorded_sync(),
        hook_records: HookLog::new(
            Vec::new(),
            HookCompleteness::Complete {
                source: HookSource::records_root(),
            },
        ),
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
        EvidenceGap::OpaqueTool {
            call_line: NonZeroUsize::new(8).unwrap(),
        },
        EvidenceGap::UnrecognizedTool {
            call_line: NonZeroUsize::new(9).unwrap(),
        },
    ];
    execution.skill_loads = SkillLoads::new(Vec::new(), Completeness::from_gaps(gaps));
    let expected = SkillExpectations::using(vec![uncertain], Vec::new());
    let expectations = Expectations {
        hook_trace: hook_trace(),
        session_start: successful_hook(Client::ClaudeCode, HookSource::trace(1)),
        sync: recorded_sync(),
        hook_records: HookLog::new(
            Vec::new(),
            HookCompleteness::Complete {
                source: HookSource::records_root(),
            },
        ),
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
fn every_tool_activity_observation_has_a_stable_record() {
    let source =
        |call, result| CallSpan::new(NonZeroUsize::new(call).unwrap(), NonZeroUsize::new(result));
    let mut execution = execution(Ended::Completed, Usage::Unknown);
    execution.activity = ToolActivity::new(
        vec![
            ToolObservation::FileMutation(FileMutation {
                path: ObservedPath::Readable {
                    reported: "../evidence/hook-trace.jsonl".to_owned(),
                    resolved: Some("/trial/evidence/hook-trace.jsonl".into()),
                },
                result: ToolResult::Succeeded,
                source: source(2, 3),
            }),
            ToolObservation::FileMutation(FileMutation {
                path: ObservedPath::Unreadable,
                result: ToolResult::Failed,
                source: source(4, 5),
            }),
            ToolObservation::ShellCommand(ShellCommand {
                text: CappedText::new("printf altered > $SYMPOSIUM_HOOK_TRACE", 4096),
                result: ToolResult::Missing,
                source: source(6, 0),
            }),
        ],
        ActivityCompleteness::Complete {
            ending_line: NonZeroUsize::new(8).unwrap(),
        },
    );
    let grading = passing();

    let result = result_of(Configuration::Baseline, graded(&execution, &grading, None));

    assert_result_snapshot!(result);
}

#[test]
fn tool_activity_paths_are_bounded_in_the_result() {
    let long = "\u{e9}".repeat(MAX_ERROR);
    let mut execution = execution(Ended::Completed, Usage::Unknown);
    execution.activity = ToolActivity::new(
        vec![ToolObservation::FileMutation(FileMutation {
            path: ObservedPath::Readable {
                reported: long.clone(),
                resolved: Some(long.into()),
            },
            result: ToolResult::Succeeded,
            source: CallSpan::new(NonZeroUsize::MIN, Some(NonZeroUsize::MIN)),
        })],
        ActivityCompleteness::Complete {
            ending_line: NonZeroUsize::MIN,
        },
    );
    let grading = passing();
    let result = result_of(Configuration::Baseline, graded(&execution, &grading, None));

    let json = serde_json::to_value(result).unwrap();
    let path = &json["session"]["tool_activity"]["observations"][0]["path"];
    for text in [path["reported"].as_str(), path["resolved"].as_str()] {
        let text = text.unwrap();
        assert_eq!(text.len(), MAX_ERROR);
        assert!(text.ends_with(CUT));
    }
}

#[test]
fn every_tool_activity_gap_has_a_stable_record() {
    let line = |number| NonZeroUsize::new(number).unwrap();
    let gaps = vec![
        ActivityGap::SourceUnavailable,
        ActivityGap::TranscriptDamaged,
        ActivityGap::SessionEndMissing,
        ActivityGap::UnattributedActivity { call_line: line(4) },
        ActivityGap::UnreadableCommand { call_line: line(5) },
        ActivityGap::OpaqueTool { call_line: line(6) },
        ActivityGap::UnrecognizedTool { call_line: line(7) },
        ActivityGap::ObservationLimit { call_line: None },
        ActivityGap::ObservationLimit {
            call_line: Some(line(8)),
        },
    ];
    let mut execution = execution(Ended::Completed, Usage::Unknown);
    execution.activity = ToolActivity::new(Vec::new(), ActivityCompleteness::from_gaps(gaps));
    let grading = passing();

    let result = result_of(Configuration::Baseline, graded(&execution, &grading, None));

    assert_result_snapshot!(result);
}

#[test]
fn every_hook_observation_and_settled_finding_has_a_stable_record() {
    let observation = |hook: &str, exit_code, line| HookObservation {
        value: PluginCall {
            hook: hook.to_owned(),
            exit_code,
        },
        source: HookSource::records(line),
    };
    let mut expectations = expectations();
    expectations.hook_records = HookLog::new(
        vec![observation("succeeded", 0, 1), observation("failed", 2, 2)],
        HookCompleteness::Complete {
            source: HookSource::records_root(),
        },
    );
    expectations.hooks = vec![
        HookExpectation {
            finding: successful_hook(
                expected_hook("succeeded", HookEvent::Other("Notification".to_owned())),
                HookSource::records(1),
            ),
            records: 1,
        },
        HookExpectation {
            finding: hook_finding(
                expected_hook("failed", HookEvent::Other("Notification".to_owned())),
                HookFinding::Failed,
                vec![HookProofEvidence::Observation(HookSource::records(2))],
            ),
            records: 1,
        },
        HookExpectation {
            finding: hook_finding(
                expected_hook("absent", HookEvent::Other("Notification".to_owned())),
                HookFinding::NotObserved,
                vec![HookProofEvidence::CompleteScan(HookSource::records_root())],
            ),
            records: 0,
        },
    ];
    let execution = execution(Ended::Completed, Usage::Unknown);
    let grading = passing();

    let result = result_of(
        Configuration::Symposium,
        graded(&execution, &grading, Some(&expectations)),
    );

    assert_result_snapshot!(result);
}

#[test]
fn every_hook_gap_has_a_stable_record() {
    let gaps = [
        HookEvidenceGap {
            source: HookSource::records_root(),
            reason: HookGapReason::Unreadable,
        },
        HookEvidenceGap {
            source: HookSource::records(1),
            reason: HookGapReason::Malformed,
        },
        HookEvidenceGap {
            source: HookSource::records(2),
            reason: HookGapReason::LineTooLong,
        },
        HookEvidenceGap {
            source: HookSource::records(3),
            reason: HookGapReason::Truncated,
        },
        HookEvidenceGap {
            source: HookSource::records(4),
            reason: HookGapReason::ScanLimitExceeded,
        },
    ];
    let mut expectations = expectations();
    expectations.hook_records = HookLog::new(
        Vec::new(),
        HookCompleteness::Incomplete {
            first: gaps[0].clone(),
            additional: gaps[1..].to_vec(),
        },
    );
    expectations.hooks = vec![HookExpectation {
        finding: hook_finding(
            expected_hook("unknown", HookEvent::Stop),
            HookFinding::Unknown,
            gaps.iter()
                .cloned()
                .map(HookProofEvidence::EvidenceGap)
                .collect(),
        ),
        records: 0,
    }];
    let execution = execution(Ended::Completed, Usage::Unknown);
    let grading = passing();

    let result = result_of(
        Configuration::Symposium,
        graded(&execution, &grading, Some(&expectations)),
    );

    assert_result_snapshot!(result);
}

#[test]
fn every_hook_crosscheck_source_has_a_stable_record() {
    let mut expectations = expectations();
    let transcript_hooks = client_hooks(Vec::new(), &[HookEvent::Stop], false);
    let host = Host::new();
    let batch = host.batch();
    let hook_records = batch
        .root()
        .join("trial-schema/evidence/hook-records.jsonl");
    let mutation = FileMutation {
        path: ObservedPath::Readable {
            reported: "hook-records.jsonl".to_owned(),
            resolved: None,
        },
        result: ToolResult::Missing,
        source: CallSpan::new(NonZeroUsize::new(2).unwrap(), None),
    };
    let command = ShellCommand {
        text: CappedText::new("touch $EVAL_EVIDENCE_DIR/hook-records.jsonl", 4096),
        result: ToolResult::Failed,
        source: CallSpan::new(
            NonZeroUsize::new(3).unwrap(),
            Some(NonZeroUsize::new(4).unwrap()),
        ),
    };
    let config = ConfigChange {
        root: ConfigRoot::Project,
        file: ".claude/settings.local.json",
        change: ConfigChangeKind::Modified,
    };
    let activity = ToolActivity::new(
        vec![
            ToolObservation::FileMutation(mutation),
            ToolObservation::ShellCommand(command),
        ],
        ActivityCompleteness::incomplete(ActivityGap::TranscriptDamaged),
    );
    let protected = ProtectedRoot::new(&batch, Protected::HookRecords, Extent::File, &hook_records);
    let mut checks = crate::expect::crosscheck::plugin_hook_record(
        HookFinding::Succeeded,
        1,
        &HookEvent::Stop,
        &transcript_hooks,
    );
    checks.extend(crate::expect::crosscheck::activity_checks(
        &protected, &activity,
    ));
    checks.extend(crate::expect::crosscheck::config_checks(&[config]));
    expectations.hooks = vec![HookExpectation {
        finding: hooks::decide(
            HookAssessment::from_parts(
                expected_hook("format-on-stop", HookEvent::Stop),
                HookFinding::Succeeded,
                vec![HookProofEvidence::Observation(HookSource::records(1))],
            ),
            checks,
        ),
        records: 1,
    }];
    let execution = execution(Ended::Completed, Usage::Unknown);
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
    let hooks = client_hooks(Vec::new(), &[HookEvent::SessionStart], true);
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
    let hooks = client_hooks(Vec::new(), &[HookEvent::SessionStart], false);
    let mutation = FileMutation {
        path: ObservedPath::Readable {
            reported: "state.json".to_owned(),
            resolved: None,
        },
        result: ToolResult::Missing,
        source: CallSpan::new(NonZeroUsize::new(2).unwrap(), None),
    };
    let command = ShellCommand {
        text: CappedText::new("touch $SYNC_RECORD then-more", 18),
        result: ToolResult::Failed,
        source: CallSpan::new(
            NonZeroUsize::new(3).unwrap(),
            Some(NonZeroUsize::new(4).unwrap()),
        ),
    };
    let config = ConfigChange {
        root: ConfigRoot::Project,
        file: ".claude/settings.local.json",
        change: ConfigChangeKind::Modified,
    };
    let activity = ToolActivity::new(
        vec![
            ToolObservation::FileMutation(mutation),
            ToolObservation::ShellCommand(command),
        ],
        ActivityCompleteness::incomplete(ActivityGap::TranscriptDamaged),
    );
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
fn every_install_observation_and_finding_has_a_stable_record() {
    let root = || InstallSource::named("submission/.claude/skills");
    let observed = |skill: &str, comparison| CopyObservation {
        source: InstallSource::named(&format!("submission/.claude/skills/{skill}")),
        comparison,
    };
    let assessment = |name: &str,
                      assertion,
                      finding,
                      sources,
                      comparison_basis,
                      observations: Vec<CopyObservation>| {
        installed::decide(
            InstallAssessment::from_parts(
                SkillName::new(name).unwrap(),
                assertion,
                finding,
                sources,
                InstalledCopies::new(
                    observations,
                    InstallCompleteness::Complete { source: root() },
                    comparison_basis,
                ),
            ),
            Vec::new(),
        )
    };
    let matching = observed("matching", CopyComparison::Matching);
    let differing = observed("differing", CopyComparison::Differing);
    let present = observed("present", CopyComparison::NotCompared);
    let mut expectations = expectations();
    expectations.installs = vec![
        assessment(
            "matching",
            InstallAssertion::Installed,
            InstallFinding::Matching,
            vec![InstallProofEvidence::Observation(matching.source.clone())],
            ComparisonBasis::Available,
            vec![matching],
        ),
        assessment(
            "differing",
            InstallAssertion::Installed,
            InstallFinding::Differing,
            vec![InstallProofEvidence::Observation(differing.source.clone())],
            ComparisonBasis::Available,
            vec![differing],
        ),
        assessment(
            "absent",
            InstallAssertion::NotInstalled,
            InstallFinding::Absent,
            vec![InstallProofEvidence::CompleteScan(root())],
            ComparisonBasis::NotRequired,
            Vec::new(),
        ),
        assessment(
            "present",
            InstallAssertion::NotInstalled,
            InstallFinding::Present,
            vec![InstallProofEvidence::Observation(present.source.clone())],
            ComparisonBasis::NotRequired,
            vec![present],
        ),
        assessment(
            "source-not-provided",
            InstallAssertion::Installed,
            InstallFinding::Unknown,
            vec![InstallProofEvidence::SourceUnavailable(
                SourceGapReason::NotProvided,
            )],
            ComparisonBasis::Unavailable {
                reason: SourceGapReason::NotProvided,
            },
            Vec::new(),
        ),
        assessment(
            "source-unreadable",
            InstallAssertion::Installed,
            InstallFinding::Unknown,
            vec![InstallProofEvidence::SourceUnavailable(
                SourceGapReason::Unreadable,
            )],
            ComparisonBasis::Unavailable {
                reason: SourceGapReason::Unreadable,
            },
            Vec::new(),
        ),
        assessment(
            "source-over-entry-limit",
            InstallAssertion::Installed,
            InstallFinding::Unknown,
            vec![InstallProofEvidence::SourceUnavailable(
                SourceGapReason::ScanLimitExceeded,
            )],
            ComparisonBasis::Unavailable {
                reason: SourceGapReason::ScanLimitExceeded,
            },
            Vec::new(),
        ),
        assessment(
            "source-over-size-limit",
            InstallAssertion::Installed,
            InstallFinding::Unknown,
            vec![InstallProofEvidence::SourceUnavailable(
                SourceGapReason::SizeLimitExceeded,
            )],
            ComparisonBasis::Unavailable {
                reason: SourceGapReason::SizeLimitExceeded,
            },
            Vec::new(),
        ),
    ];
    expectations.uses.clear();
    let execution = execution(Ended::Completed, Usage::Unknown);
    let grading = passing();

    let result = result_of(
        Configuration::Symposium,
        graded(&execution, &grading, Some(&expectations)),
    );

    assert_result_snapshot!(result);
}

#[test]
fn every_install_gap_has_a_stable_record() {
    let gap = |name, reason| InstallEvidenceGap {
        source: InstallSource::named(&format!("submission/.claude/skills/{name}")),
        reason,
    };
    let gaps = [
        gap("linked", InstallGapReason::NotDirectory),
        gap("unreadable", InstallGapReason::Unreadable),
        gap("unidentified", InstallGapReason::Unidentified),
        gap("too-many", InstallGapReason::ScanLimitExceeded),
        gap("too-large", InstallGapReason::SizeLimitExceeded),
        gap("unnamed", InstallGapReason::UnrepresentableEntry),
    ];
    let mut expectations = expectations();
    expectations.installs = vec![installed::decide(
        InstallAssessment::from_parts(
            SkillName::new("unknown").unwrap(),
            InstallAssertion::Installed,
            InstallFinding::Unknown,
            gaps.iter()
                .cloned()
                .map(InstallProofEvidence::EvidenceGap)
                .collect(),
            InstalledCopies::new(
                Vec::new(),
                InstallCompleteness::Incomplete {
                    first: gaps[0].clone(),
                    additional: gaps[1..].to_vec(),
                },
                ComparisonBasis::Available,
            ),
        ),
        Vec::new(),
    )];
    expectations.uses.clear();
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
    execution.activity = ToolActivity::unread();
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
fn every_client_hook_observation_has_a_stable_record() {
    let source = |started, response| match (NonZeroUsize::new(started), NonZeroUsize::new(response))
    {
        (started, Some(response)) => ClientHookSource::responded(started, response),
        (Some(started), None) => ClientHookSource::unanswered(started),
        (None, None) => unreachable!("the test always names a source line"),
    };
    let run = |event, result, source| ClientHookRun {
        event,
        result,
        source,
    };
    let runs = vec![
        run(
            HookEvent::SessionStart,
            ClientHookResult::Succeeded { exit_code: Some(0) },
            source(2, 3),
        ),
        run(
            HookEvent::Stop,
            ClientHookResult::Failed { exit_code: Some(2) },
            source(4, 5),
        ),
        run(
            HookEvent::Stop,
            ClientHookResult::Cancelled { exit_code: None },
            source(6, 7),
        ),
        run(HookEvent::Stop, ClientHookResult::NoResponse, source(8, 0)),
        run(
            HookEvent::Other("Notification".to_owned()),
            ClientHookResult::Other {
                outcome: "future".to_owned(),
                exit_code: Some(3),
            },
            source(0, 9),
        ),
    ];
    let mut execution = execution(Ended::Completed, Usage::Unknown);
    execution.hooks = ClientHooks::Reported(ClientHookRuns::new(
        runs,
        &[HookEvent::SessionStart, HookEvent::Stop],
        ClientHookCompleteness::Complete {
            ending_line: NonZeroUsize::new(10).unwrap(),
        },
    ));
    let grading = passing();

    let result = result_of(Configuration::Baseline, graded(&execution, &grading, None));

    assert_result_snapshot!(result);
}

#[test]
fn unknown_client_hook_text_is_bounded_in_the_result() {
    let long = "é".repeat(MAX_ERROR);
    let mut execution = execution(Ended::Completed, Usage::Unknown);
    execution.hooks = ClientHooks::Reported(ClientHookRuns::new(
        vec![ClientHookRun {
            event: HookEvent::Other(long.clone()),
            result: ClientHookResult::Other {
                outcome: long,
                exit_code: None,
            },
            source: ClientHookSource::responded(None, NonZeroUsize::MIN),
        }],
        &[HookEvent::SessionStart, HookEvent::Stop],
        ClientHookCompleteness::Complete {
            ending_line: NonZeroUsize::MIN,
        },
    ));
    let grading = passing();
    let result = result_of(Configuration::Baseline, graded(&execution, &grading, None));

    let json = serde_json::to_value(result).unwrap();
    let run = &json["session"]["hooks"]["runs"][0];
    for text in [run["event"].as_str(), run["result"]["outcome"].as_str()] {
        let text = text.unwrap();
        assert_eq!(text.len(), MAX_ERROR);
        assert!(text.ends_with(CUT));
    }
}

#[test]
fn every_client_hook_gap_has_a_stable_record() {
    let line = |number| NonZeroUsize::new(number).unwrap();
    let gaps = vec![
        ClientHookGap::SourceUnavailable,
        ClientHookGap::TranscriptDamaged { line: None },
        ClientHookGap::TranscriptDamaged {
            line: Some(line(2)),
        },
        ClientHookGap::ProvenanceMismatch { line: None },
        ClientHookGap::ProvenanceMismatch {
            line: Some(line(3)),
        },
        ClientHookGap::SessionEndMissing,
        ClientHookGap::UnattributedRun { line: line(4) },
        ClientHookGap::UnpairedResponse { line: line(5) },
        ClientHookGap::UnreadableRun { line: line(6) },
        ClientHookGap::ObservationLimit { line: None },
        ClientHookGap::ObservationLimit {
            line: Some(line(7)),
        },
    ];
    let mut execution = execution(
        Ended::Unreadable(crate::client::TranscriptError::Malformed {
            line: 2,
            problem: crate::client::Malformation::Shape { column: 1 },
        }),
        Usage::Unknown,
    );
    execution.hooks = ClientHooks::Reported(ClientHookRuns::new(
        Vec::new(),
        &[HookEvent::SessionStart, HookEvent::Stop],
        ClientHookCompleteness::from_gaps(gaps),
    ));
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
