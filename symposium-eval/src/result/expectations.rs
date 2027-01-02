//! What a result records of a Symposium trial's expectations.

use std::collections::BTreeMap;

use serde::Serialize;

use super::concern::{ConcernRecord, ReasonRecord};
use super::session::EvidenceGapRecord;
use crate::client::{HookEvent, HookResult, ObservedPath, ToolResult};
use crate::expect::config::{Change as ConfigChangeKind, Root as ConfigRoot};
use crate::expect::crosscheck::Source as CrosscheckSource;
use crate::expect::decide::{Checked, Expectations, HasVerdict, HookExpectation};
use crate::expect::installed::{InstallAssertion, InstallEvidence, SkillInstall};
use crate::expect::log::CallEvidence;
use crate::expect::sync::{SyncEvidence, SyncFinding, SyncRecorded, SyncRule, SyncStep};
use crate::expect::{
    FindingStatus, Premise, Proof, SkillLoadFinding, SkillUse, SkillUseRule, SkillUseSource,
    SkillUseStep, UseAssertion, Verdict,
};
use crate::observe::sync::{
    Completeness as SyncCompleteness, EvidenceGap as SyncEvidenceGap, GapReason, SyncObservation,
};

#[derive(Debug, Serialize)]
pub(super) struct ExpectationsRecord {
    skills: BTreeMap<String, SkillRecord>,
    hooks: BTreeMap<String, HookRecord>,
    sync: SyncRecord,
}

#[derive(Debug, Serialize)]
struct SyncRecord {
    session_start: EvidenceRecord,
    sync_recorded: SyncRecordedRecord,
}

#[derive(Debug, Serialize)]
struct SyncRecordedRecord {
    status: FindingStatusRecord,
    ruleset_version: u32,
    proof: SyncProofRecord,
    observations: Vec<SyncObservationRecord>,
    completeness: SyncCompletenessRecord,
}

#[derive(Debug, Serialize)]
struct SyncProofRecord {
    status: FindingStatusRecord,
    #[serde(flatten)]
    step: SyncStepRecord,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    premises: Vec<SyncPremiseRecord>,
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum SyncStepRecord {
    Rule {
        rule: SyncRuleRecord,
    },
    CacheFinding {
        finding: SyncFindingRecord,
    },
    EvidenceIntegrity {
        #[serde(flatten)]
        reason: ReasonRecord,
    },
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
enum SyncPremiseRecord {
    Derived(SyncProofRecord),
    Evidence(SyncEvidenceRecord),
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum SyncEvidenceRecord {
    Evidence { source: SyncSourceRecord },
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum SyncRuleRecord {
    MatchingRecordSatisfiesSync,
    CompleteScanContradictsSync,
    CacheEvidenceIncomplete,
    EvidenceContested,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum SyncFindingRecord {
    Recorded,
    NotRecorded,
    Unknown,
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum SyncSourceRecord {
    Record {
        source: String,
    },
    CompleteScan {
        source: String,
    },
    EvidenceGap {
        source: String,
        reason: SyncGapReasonRecord,
    },
    HookRecord {
        event: String,
        results: Vec<HookResultRecord>,
        complete: bool,
    },
    ActivityIncomplete,
    Mutation {
        path: ObservedPathRecord,
        result: ToolResultRecord,
    },
    Command {
        text: CappedTextRecord,
        result: ToolResultRecord,
    },
    ConfigChange {
        root: ConfigRootRecord,
        file: &'static str,
        change: ConfigChangeRecord,
    },
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum HookResultRecord {
    Succeeded {
        exit_code: Option<i32>,
    },
    Failed {
        exit_code: Option<i32>,
    },
    Cancelled {
        exit_code: Option<i32>,
    },
    NoResponse,
    Other {
        outcome: String,
        exit_code: Option<i32>,
    },
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum ObservedPathRecord {
    Readable {
        reported: String,
        resolved: Option<String>,
    },
    Unreadable,
}

#[derive(Debug, Serialize)]
struct CappedTextRecord {
    prefix: String,
    original_bytes: usize,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum ToolResultRecord {
    Succeeded,
    Failed,
    Missing,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum ConfigRootRecord {
    Home,
    Project,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum ConfigChangeRecord {
    Created,
    Modified,
    Removed,
    Unreadable,
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum SyncObservationRecord {
    NotYet { source: String },
    Successful { source: String, root: String },
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum SyncCompletenessRecord {
    Complete { source: String },
    Incomplete { gaps: Vec<SyncGapRecord> },
}

#[derive(Debug, Serialize)]
struct SyncGapRecord {
    source: String,
    reason: SyncGapReasonRecord,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum SyncGapReasonRecord {
    NotDirectory,
    Unreadable,
    Malformed,
    RelativeRoot,
    ScanLimitExceeded,
    UnrepresentableEntry,
}

/// An expectation's reported verdict, the verdict its evidence gives alone, and every
/// concern about that evidence.
#[derive(Debug, Serialize)]
struct EvidenceRecord {
    verdict: VerdictRecord,
    evidence: EvidenceKind,
    evidence_verdict: VerdictRecord,
    concerns: Vec<ConcernRecord>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum VerdictRecord {
    Pass,
    Fail,
    Inconclusive,
}

/// What the evidence for one expectation showed.
#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum EvidenceKind {
    Succeeded,
    Failed,
    Missing,
    Unknown,
    Absent,
    Matching,
    Differing,
    Present,
    Unreadable,
    Unidentified,
    NoSource,
}

#[derive(Debug, Serialize)]
struct HookRecord {
    #[serde(flatten)]
    expectation: EvidenceRecord,
    event: String,
    records: usize,
}

/// Each assertion the task makes about one skill.
#[derive(Debug, Default, Serialize)]
struct SkillRecord {
    #[serde(skip_serializing_if = "Option::is_none")]
    installed: Option<EvidenceRecord>,
    #[serde(skip_serializing_if = "Option::is_none")]
    not_installed: Option<EvidenceRecord>,
    #[serde(skip_serializing_if = "Option::is_none")]
    used: Option<UseRecord>,
    #[serde(skip_serializing_if = "Option::is_none")]
    not_used: Option<UseRecord>,
}

#[derive(Debug, Serialize)]
struct UseRecord {
    status: FindingStatusRecord,
    ruleset_version: u32,
    proof: SkillUseProofRecord,
}

#[derive(Debug, Serialize)]
struct SkillUseProofRecord {
    status: FindingStatusRecord,
    #[serde(flatten)]
    step: SkillUseStepRecord,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    premises: Vec<SkillUsePremiseRecord>,
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum SkillUseStepRecord {
    Rule { rule: SkillUseRuleRecord },
    LoadFinding { finding: SkillLoadFindingRecord },
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
enum SkillUsePremiseRecord {
    Derived(SkillUseProofRecord),
    Evidence(SkillUseEvidenceRecord),
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum SkillUseEvidenceRecord {
    Evidence { source: SkillUseSourceRecord },
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum SkillUseRuleRecord {
    SuccessfulLoadSatisfiesUse,
    SuccessfulLoadContradictsNonUse,
    NoSuccessfulLoadContradictsUse,
    NoSuccessfulLoadSatisfiesNonUse,
    LoadNotSettled,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum FindingStatusRecord {
    Satisfied,
    Contradicted,
    Unknown,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum SkillLoadFindingRecord {
    Loaded,
    Attempted,
    NotObserved,
    Unknown,
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum SkillUseSourceRecord {
    Attempt {
        call_line: usize,
        result_line: Option<usize>,
    },
    TranscriptEnd {
        line: usize,
    },
    EvidenceGap {
        #[serde(flatten)]
        gap: EvidenceGapRecord,
    },
}

impl From<&Expectations> for ExpectationsRecord {
    fn from(expectations: &Expectations) -> Self {
        Self {
            skills: skills(&expectations.installs, &expectations.uses),
            hooks: expectations
                .hooks
                .iter()
                .map(|checked| {
                    (
                        checked.decided.hook.name.to_string(),
                        HookRecord::from(checked),
                    )
                })
                .collect(),
            sync: SyncRecord {
                session_start: EvidenceRecord::new(
                    &expectations.session_start,
                    EvidenceKind::from(expectations.session_start.decided),
                ),
                sync_recorded: SyncRecordedRecord::from(&expectations.sync),
            },
        }
    }
}

/// Every skill's assertions, keyed by the skill.
fn skills(installs: &[Checked<SkillInstall>], uses: &[SkillUse]) -> BTreeMap<String, SkillRecord> {
    let mut skills: BTreeMap<String, SkillRecord> = BTreeMap::new();
    for checked in installs {
        let install = &checked.decided;
        let record = Some(EvidenceRecord::new(
            checked,
            EvidenceKind::from(install.evidence),
        ));
        let entry = skills.entry(install.skill.to_string()).or_default();
        match install.assertion {
            InstallAssertion::Installed => entry.installed = record,
            InstallAssertion::NotInstalled => entry.not_installed = record,
        }
    }
    for used in uses {
        let record = Some(UseRecord::from(used));
        let entry = skills.entry(used.skill().to_string()).or_default();
        match used.assertion() {
            UseAssertion::Used => entry.used = record,
            UseAssertion::NotUsed => entry.not_used = record,
        }
    }
    skills
}

impl EvidenceRecord {
    fn new<T: HasVerdict>(checked: &Checked<T>, evidence: EvidenceKind) -> Self {
        Self {
            verdict: VerdictRecord::from(checked.verdict()),
            evidence,
            evidence_verdict: VerdictRecord::from(checked.evidence_verdict()),
            concerns: checked.concerns.iter().map(ConcernRecord::from).collect(),
        }
    }
}

impl From<&Checked<HookExpectation>> for HookRecord {
    fn from(checked: &Checked<HookExpectation>) -> Self {
        let hook = &checked.decided;
        Self {
            expectation: EvidenceRecord::new(checked, EvidenceKind::from(hook.evidence)),
            event: event_name(&hook.hook.event).to_owned(),
            records: hook.records,
        }
    }
}

impl From<&SkillUse> for UseRecord {
    fn from(used: &SkillUse) -> Self {
        Self {
            status: FindingStatusRecord::from(used.status()),
            ruleset_version: used.ruleset_version(),
            proof: SkillUseProofRecord::from(used.proof()),
        }
    }
}

impl From<&Proof<SkillUseStep, SkillUseSource>> for SkillUseProofRecord {
    fn from(proof: &Proof<SkillUseStep, SkillUseSource>) -> Self {
        Self {
            status: FindingStatusRecord::from(proof.status()),
            step: SkillUseStepRecord::from(*proof.step()),
            premises: proof
                .premises()
                .iter()
                .map(SkillUsePremiseRecord::from)
                .collect(),
        }
    }
}

impl From<&Premise<SkillUseStep, SkillUseSource>> for SkillUsePremiseRecord {
    fn from(premise: &Premise<SkillUseStep, SkillUseSource>) -> Self {
        match premise {
            Premise::Derived(proof) => Self::Derived(SkillUseProofRecord::from(proof)),
            Premise::Evidence(source) => Self::Evidence(SkillUseEvidenceRecord::Evidence {
                source: SkillUseSourceRecord::from(*source),
            }),
        }
    }
}

impl From<SkillUseStep> for SkillUseStepRecord {
    fn from(step: SkillUseStep) -> Self {
        match step {
            SkillUseStep::Rule(rule) => Self::Rule {
                rule: SkillUseRuleRecord::from(rule),
            },
            SkillUseStep::LoadFinding(finding) => Self::LoadFinding {
                finding: SkillLoadFindingRecord::from(finding),
            },
        }
    }
}

impl From<SkillUseRule> for SkillUseRuleRecord {
    fn from(rule: SkillUseRule) -> Self {
        match rule {
            SkillUseRule::SuccessfulLoadSatisfiesUse => Self::SuccessfulLoadSatisfiesUse,
            SkillUseRule::SuccessfulLoadContradictsNonUse => Self::SuccessfulLoadContradictsNonUse,
            SkillUseRule::NoSuccessfulLoadContradictsUse => Self::NoSuccessfulLoadContradictsUse,
            SkillUseRule::NoSuccessfulLoadSatisfiesNonUse => Self::NoSuccessfulLoadSatisfiesNonUse,
            SkillUseRule::LoadNotSettled => Self::LoadNotSettled,
        }
    }
}

impl From<FindingStatus> for FindingStatusRecord {
    fn from(status: FindingStatus) -> Self {
        match status {
            FindingStatus::Satisfied => Self::Satisfied,
            FindingStatus::Contradicted => Self::Contradicted,
            FindingStatus::Unknown => Self::Unknown,
        }
    }
}

impl From<SkillUseSource> for SkillUseSourceRecord {
    fn from(source: SkillUseSource) -> Self {
        match source {
            SkillUseSource::Attempt(span) => Self::Attempt {
                call_line: span.call_line.get(),
                result_line: span.result_line.map(std::num::NonZeroUsize::get),
            },
            SkillUseSource::TranscriptEnd { line } => Self::TranscriptEnd { line: line.get() },
            SkillUseSource::EvidenceGap(gap) => Self::EvidenceGap {
                gap: EvidenceGapRecord::from(gap),
            },
        }
    }
}

impl From<SkillLoadFinding> for SkillLoadFindingRecord {
    fn from(finding: SkillLoadFinding) -> Self {
        match finding {
            SkillLoadFinding::Loaded => Self::Loaded,
            SkillLoadFinding::Attempted => Self::Attempted,
            SkillLoadFinding::NotObserved => Self::NotObserved,
            SkillLoadFinding::Unknown => Self::Unknown,
        }
    }
}

impl From<Verdict> for VerdictRecord {
    fn from(verdict: Verdict) -> Self {
        match verdict {
            Verdict::Pass => Self::Pass,
            Verdict::Fail => Self::Fail,
            Verdict::Inconclusive => Self::Inconclusive,
        }
    }
}

impl From<CallEvidence> for EvidenceKind {
    fn from(evidence: CallEvidence) -> Self {
        match evidence {
            CallEvidence::Succeeded => Self::Succeeded,
            CallEvidence::Failed => Self::Failed,
            CallEvidence::Missing => Self::Missing,
            CallEvidence::Unknown => Self::Unknown,
        }
    }
}

impl From<InstallEvidence> for EvidenceKind {
    fn from(evidence: InstallEvidence) -> Self {
        match evidence {
            InstallEvidence::Absent => Self::Absent,
            InstallEvidence::Matching => Self::Matching,
            InstallEvidence::Differing => Self::Differing,
            InstallEvidence::Present => Self::Present,
            InstallEvidence::Unreadable => Self::Unreadable,
            InstallEvidence::Unidentified => Self::Unidentified,
            InstallEvidence::NoSource => Self::NoSource,
        }
    }
}

impl From<&SyncRecorded> for SyncRecordedRecord {
    fn from(recorded: &SyncRecorded) -> Self {
        Self {
            status: FindingStatusRecord::from(recorded.status()),
            ruleset_version: recorded.ruleset_version(),
            proof: SyncProofRecord::from(recorded.proof()),
            observations: recorded
                .records()
                .observations()
                .iter()
                .map(SyncObservationRecord::from)
                .collect(),
            completeness: SyncCompletenessRecord::from(recorded.records().completeness()),
        }
    }
}

impl From<&Proof<SyncStep, SyncEvidence>> for SyncProofRecord {
    fn from(proof: &Proof<SyncStep, SyncEvidence>) -> Self {
        Self {
            status: FindingStatusRecord::from(proof.status()),
            step: SyncStepRecord::from(proof.step()),
            premises: proof
                .premises()
                .iter()
                .map(SyncPremiseRecord::from)
                .collect(),
        }
    }
}

impl From<&Premise<SyncStep, SyncEvidence>> for SyncPremiseRecord {
    fn from(premise: &Premise<SyncStep, SyncEvidence>) -> Self {
        match premise {
            Premise::Derived(proof) => Self::Derived(SyncProofRecord::from(proof)),
            Premise::Evidence(source) => Self::Evidence(SyncEvidenceRecord::Evidence {
                source: SyncSourceRecord::from(source),
            }),
        }
    }
}

impl From<&SyncStep> for SyncStepRecord {
    fn from(step: &SyncStep) -> Self {
        match step {
            SyncStep::Rule(rule) => Self::Rule {
                rule: SyncRuleRecord::from(*rule),
            },
            SyncStep::CacheFinding(finding) => Self::CacheFinding {
                finding: SyncFindingRecord::from(*finding),
            },
            SyncStep::EvidenceIntegrity(reason) => Self::EvidenceIntegrity {
                reason: ReasonRecord::from(reason),
            },
        }
    }
}

impl From<SyncRule> for SyncRuleRecord {
    fn from(rule: SyncRule) -> Self {
        match rule {
            SyncRule::MatchingRecordSatisfiesSync => Self::MatchingRecordSatisfiesSync,
            SyncRule::CompleteScanContradictsSync => Self::CompleteScanContradictsSync,
            SyncRule::CacheEvidenceIncomplete => Self::CacheEvidenceIncomplete,
            SyncRule::EvidenceContested => Self::EvidenceContested,
        }
    }
}

impl From<SyncFinding> for SyncFindingRecord {
    fn from(finding: SyncFinding) -> Self {
        match finding {
            SyncFinding::Recorded => Self::Recorded,
            SyncFinding::NotRecorded => Self::NotRecorded,
            SyncFinding::Unknown => Self::Unknown,
        }
    }
}

impl From<&SyncEvidence> for SyncSourceRecord {
    fn from(source: &SyncEvidence) -> Self {
        match source {
            SyncEvidence::Record(source) => Self::Record {
                source: source.as_str().to_owned(),
            },
            SyncEvidence::CompleteScan(source) => Self::CompleteScan {
                source: source.as_str().to_owned(),
            },
            SyncEvidence::EvidenceGap(gap) => Self::EvidenceGap {
                source: gap.source.as_str().to_owned(),
                reason: SyncGapReasonRecord::from(gap.reason),
            },
            SyncEvidence::Crosscheck(source) => Self::from(source),
        }
    }
}

impl From<&CrosscheckSource> for SyncSourceRecord {
    fn from(source: &CrosscheckSource) -> Self {
        match source {
            CrosscheckSource::HookRecord {
                event,
                results,
                complete,
            } => Self::HookRecord {
                event: event_name(event).to_owned(),
                results: results.iter().map(HookResultRecord::from).collect(),
                complete: *complete,
            },
            CrosscheckSource::ActivityIncomplete => Self::ActivityIncomplete,
            CrosscheckSource::Mutation(mutation) => Self::Mutation {
                path: ObservedPathRecord::from(&mutation.path),
                result: ToolResultRecord::from(mutation.result),
            },
            CrosscheckSource::Command(command) => Self::Command {
                text: CappedTextRecord {
                    prefix: command.text.prefix.clone(),
                    original_bytes: command.text.original_bytes,
                },
                result: ToolResultRecord::from(command.result),
            },
            CrosscheckSource::ConfigChange(change) => Self::ConfigChange {
                root: ConfigRootRecord::from(change.root),
                file: change.file,
                change: ConfigChangeRecord::from(change.change),
            },
        }
    }
}

impl From<&HookResult> for HookResultRecord {
    fn from(result: &HookResult) -> Self {
        match result {
            HookResult::Succeeded { exit_code } => Self::Succeeded {
                exit_code: *exit_code,
            },
            HookResult::Failed { exit_code } => Self::Failed {
                exit_code: *exit_code,
            },
            HookResult::Cancelled { exit_code } => Self::Cancelled {
                exit_code: *exit_code,
            },
            HookResult::NoResponse => Self::NoResponse,
            HookResult::Other { outcome, exit_code } => Self::Other {
                outcome: outcome.clone(),
                exit_code: *exit_code,
            },
        }
    }
}

impl From<&ObservedPath> for ObservedPathRecord {
    fn from(path: &ObservedPath) -> Self {
        match path {
            ObservedPath::Readable { reported, resolved } => Self::Readable {
                reported: reported.clone(),
                resolved: resolved
                    .as_ref()
                    .map(|path| path.to_string_lossy().into_owned()),
            },
            ObservedPath::Unreadable => Self::Unreadable,
        }
    }
}

impl From<ToolResult> for ToolResultRecord {
    fn from(result: ToolResult) -> Self {
        match result {
            ToolResult::Succeeded => Self::Succeeded,
            ToolResult::Failed => Self::Failed,
            ToolResult::Missing => Self::Missing,
        }
    }
}

impl From<ConfigRoot> for ConfigRootRecord {
    fn from(root: ConfigRoot) -> Self {
        match root {
            ConfigRoot::Home => Self::Home,
            ConfigRoot::Project => Self::Project,
        }
    }
}

impl From<ConfigChangeKind> for ConfigChangeRecord {
    fn from(change: ConfigChangeKind) -> Self {
        match change {
            ConfigChangeKind::Created => Self::Created,
            ConfigChangeKind::Modified => Self::Modified,
            ConfigChangeKind::Removed => Self::Removed,
            ConfigChangeKind::Unreadable => Self::Unreadable,
        }
    }
}

impl From<&SyncObservation> for SyncObservationRecord {
    fn from(observation: &SyncObservation) -> Self {
        match observation {
            SyncObservation::NotYet { source } => Self::NotYet {
                source: source.as_str().to_owned(),
            },
            SyncObservation::Successful { source, root } => Self::Successful {
                source: source.as_str().to_owned(),
                root: root.to_string_lossy().into_owned(),
            },
        }
    }
}

impl From<&SyncCompleteness> for SyncCompletenessRecord {
    fn from(completeness: &SyncCompleteness) -> Self {
        match completeness {
            SyncCompleteness::Complete { source } => Self::Complete {
                source: source.as_str().to_owned(),
            },
            SyncCompleteness::Incomplete { .. } => Self::Incomplete {
                gaps: completeness.gaps().map(SyncGapRecord::from).collect(),
            },
        }
    }
}

impl From<&SyncEvidenceGap> for SyncGapRecord {
    fn from(gap: &SyncEvidenceGap) -> Self {
        Self {
            source: gap.source.as_str().to_owned(),
            reason: SyncGapReasonRecord::from(gap.reason),
        }
    }
}

impl From<GapReason> for SyncGapReasonRecord {
    fn from(reason: GapReason) -> Self {
        match reason {
            GapReason::NotDirectory => Self::NotDirectory,
            GapReason::Unreadable => Self::Unreadable,
            GapReason::Malformed => Self::Malformed,
            GapReason::RelativeRoot => Self::RelativeRoot,
            GapReason::ScanLimitExceeded => Self::ScanLimitExceeded,
            GapReason::UnrepresentableEntry => Self::UnrepresentableEntry,
        }
    }
}

/// An event by Symposium's name for it.
pub(super) fn event_name(event: &HookEvent) -> &str {
    match event {
        HookEvent::SessionStart => "SessionStart",
        HookEvent::Stop => "Stop",
        HookEvent::Other(name) => name,
    }
}
