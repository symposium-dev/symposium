//! What a result records of a Symposium trial's expectations.

use std::collections::BTreeMap;

use serde::Serialize;

use super::concern::ReasonRecord;
use super::hook::{HookResultRecord, event_name};
use super::session::{ActivityGapRecord, EvidenceGapRecord, TranscriptSpanRecord};
use crate::expect::config::{Change as ConfigChangeKind, Root as ConfigRoot};
use crate::expect::crosscheck::Source as CrosscheckSource;
use crate::expect::decide::{Expectations, HookExpectation};
use crate::expect::hooks::{
    HookEvidence as HookProofEvidence, HookFinding, HookRule, HookStep, HookSucceeded,
};
use crate::expect::installed::{
    InstallAssertion, InstallEvidence as InstallProofEvidence, InstallFinding, InstallRule,
    InstallStep, SkillInstall,
};
use crate::expect::sync::{SyncEvidence, SyncFinding, SyncRecorded, SyncRule, SyncStep};
use crate::expect::{
    FindingStatus, Premise, Proof, SkillLoadFinding, SkillUse, SkillUseRule, SkillUseSource,
    SkillUseStep, UseAssertion,
};
use crate::observe::activity::{CappedText, ObservedPath, ToolResult};
use crate::observe::hook::{
    Completeness as HookCompleteness, EvidenceGap as HookEvidenceGap, GapReason as HookGapReason,
    HookLog, HookObservation, PluginCall, TraceCall,
};
use crate::observe::install::{
    ComparisonBasis, Completeness as InstallCompleteness, CopyComparison, CopyObservation,
    EvidenceGap as InstallEvidenceGap, GapReason as InstallGapReason, SourceGapReason,
};
use crate::observe::sync::{
    Completeness as SyncCompleteness, EvidenceGap as SyncEvidenceGap, GapReason, SyncObservation,
};

#[derive(Debug, Serialize)]
pub(super) struct ExpectationsRecord {
    skills: BTreeMap<String, SkillRecord>,
    hooks: HooksRecord,
    sync: SyncRecord,
}

#[derive(Debug, Serialize)]
struct SyncRecord {
    hook_trace: HookTraceRecord,
    session_start: HookSucceededRecord,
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
struct HooksRecord {
    observations: Vec<PluginObservationRecord>,
    completeness: HookCompletenessRecord,
    expectations: BTreeMap<String, ExpectedHookRecord>,
}

#[derive(Debug, Serialize)]
struct HookTraceRecord {
    observations: Vec<TraceObservationRecord>,
    completeness: HookCompletenessRecord,
}

#[derive(Debug, Serialize)]
struct HookSucceededRecord {
    status: FindingStatusRecord,
    ruleset_version: u32,
    proof: HookProofRecord,
}

#[derive(Debug, Serialize)]
struct HookProofRecord {
    status: FindingStatusRecord,
    #[serde(flatten)]
    step: HookStepRecord,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    premises: Vec<HookPremiseRecord>,
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum HookStepRecord {
    Rule {
        rule: HookRuleRecord,
    },
    LogFinding {
        finding: HookFindingRecord,
    },
    EvidenceIntegrity {
        #[serde(flatten)]
        reason: ReasonRecord,
    },
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
enum HookPremiseRecord {
    Derived(HookProofRecord),
    Evidence(HookEvidenceRecord),
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum HookEvidenceRecord {
    Evidence { source: HookSourceRecord },
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum HookRuleRecord {
    SuccessfulCallSatisfiesHook,
    FailedCallContradictsHook,
    CompleteScanContradictsHook,
    HookEvidenceIncomplete,
    EvidenceContested,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum HookFindingRecord {
    Succeeded,
    Failed,
    NotObserved,
    Unknown,
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
enum HookSourceRecord {
    Log(HookLogSourceRecord),
    Crosscheck(IntegritySourceRecord),
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum HookLogSourceRecord {
    Observation {
        source: String,
        line: usize,
    },
    CompleteScan {
        source: String,
    },
    EvidenceGap {
        source: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        line: Option<usize>,
        reason: HookGapReasonRecord,
    },
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum IntegritySourceRecord {
    HookRecord {
        event: String,
        results: Vec<HookResultRecord>,
        complete: bool,
    },
    ActivityGap {
        #[serde(flatten)]
        gap: ActivityGapRecord,
    },
    Mutation {
        path: ObservedPathRecord,
        result: ToolResultRecord,
        source: TranscriptSpanRecord,
    },
    Command {
        text: CappedTextRecord,
        result: ToolResultRecord,
        source: TranscriptSpanRecord,
    },
    ConfigChange {
        root: ConfigRootRecord,
        file: &'static str,
        change: ConfigChangeRecord,
    },
}

#[derive(Debug, Serialize)]
struct TraceObservationRecord {
    source: String,
    line: usize,
    event: String,
    agent: String,
    exit_code: u8,
}

#[derive(Debug, Serialize)]
struct PluginObservationRecord {
    source: String,
    line: usize,
    hook: String,
    exit_code: u8,
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum HookCompletenessRecord {
    Complete { source: String },
    Incomplete { gaps: Vec<HookGapRecord> },
}

#[derive(Debug, Serialize)]
struct HookGapRecord {
    source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    line: Option<usize>,
    reason: HookGapReasonRecord,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum HookGapReasonRecord {
    Unreadable,
    Malformed,
    LineTooLong,
    Truncated,
    ScanLimitExceeded,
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
#[serde(untagged)]
enum SyncSourceRecord {
    Cache(SyncCacheSourceRecord),
    Crosscheck(IntegritySourceRecord),
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum SyncCacheSourceRecord {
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

/// One installed or not-installed claim and the observations behind its proof.
#[derive(Debug, Serialize)]
struct InstallRecord {
    status: FindingStatusRecord,
    ruleset_version: u32,
    proof: InstallProofRecord,
    comparison_basis: InstallComparisonBasisRecord,
    observations: Vec<InstallObservationRecord>,
    completeness: InstallCompletenessRecord,
}

#[derive(Debug, Serialize)]
struct InstallProofRecord {
    status: FindingStatusRecord,
    #[serde(flatten)]
    step: InstallStepRecord,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    premises: Vec<InstallPremiseRecord>,
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum InstallStepRecord {
    Rule {
        rule: InstallRuleRecord,
    },
    NamespaceFinding {
        finding: InstallFindingRecord,
    },
    EvidenceIntegrity {
        #[serde(flatten)]
        reason: ReasonRecord,
    },
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
enum InstallPremiseRecord {
    Derived(InstallProofRecord),
    Evidence(InstallEvidenceRecord),
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum InstallEvidenceRecord {
    Evidence { source: InstallSourceRecord },
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum InstallRuleRecord {
    MatchingCopySatisfiesInstalled,
    CompleteScanContradictsInstalled,
    DifferingCopyContradictsInstalled,
    CompleteScanSatisfiesNotInstalled,
    ObservedCopyContradictsNotInstalled,
    InstallEvidenceIncomplete,
    EvidenceContested,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum InstallFindingRecord {
    Absent,
    Matching,
    Differing,
    Present,
    Unknown,
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum InstallComparisonBasisRecord {
    NotRequired,
    Available,
    Unavailable {
        reason: InstallSourceGapReasonRecord,
    },
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum InstallNamespaceSourceRecord {
    Observation {
        source: String,
    },
    CompleteScan {
        source: String,
    },
    EvidenceGap {
        source: String,
        reason: InstallGapReasonRecord,
    },
    SourceUnavailable {
        reason: InstallSourceGapReasonRecord,
    },
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
enum InstallSourceRecord {
    Namespace(InstallNamespaceSourceRecord),
    Crosscheck(IntegritySourceRecord),
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum InstallSourceGapReasonRecord {
    NotProvided,
    Unreadable,
    ScanLimitExceeded,
    SizeLimitExceeded,
}

#[derive(Debug, Serialize)]
struct InstallObservationRecord {
    source: String,
    comparison: InstallComparisonRecord,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum InstallComparisonRecord {
    NotCompared,
    Matching,
    Differing,
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum InstallCompletenessRecord {
    Complete { source: String },
    Incomplete { gaps: Vec<InstallGapRecord> },
}

#[derive(Debug, Serialize)]
struct InstallGapRecord {
    source: String,
    reason: InstallGapReasonRecord,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum InstallGapReasonRecord {
    NotDirectory,
    Unreadable,
    Unidentified,
    ScanLimitExceeded,
    SizeLimitExceeded,
    UnrepresentableEntry,
}

#[derive(Debug, Serialize)]
struct ExpectedHookRecord {
    #[serde(flatten)]
    expectation: HookSucceededRecord,
    event: String,
    records: usize,
}

/// Each assertion the task makes about one skill.
#[derive(Debug, Default, Serialize)]
struct SkillRecord {
    #[serde(skip_serializing_if = "Option::is_none")]
    installed: Option<InstallRecord>,
    #[serde(skip_serializing_if = "Option::is_none")]
    not_installed: Option<InstallRecord>,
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
            hooks: HooksRecord {
                observations: expectations
                    .hook_records
                    .observations()
                    .iter()
                    .map(PluginObservationRecord::from)
                    .collect(),
                completeness: HookCompletenessRecord::from(
                    expectations.hook_records.completeness(),
                ),
                expectations: expectations
                    .hooks
                    .iter()
                    .map(|hook| (hook.hook().name.to_string(), ExpectedHookRecord::from(hook)))
                    .collect(),
            },
            sync: SyncRecord {
                hook_trace: HookTraceRecord::from(&expectations.hook_trace),
                session_start: HookSucceededRecord::from(&expectations.session_start),
                sync_recorded: SyncRecordedRecord::from(&expectations.sync),
            },
        }
    }
}

/// Every skill's assertions, keyed by the skill.
fn skills(installs: &[SkillInstall], uses: &[SkillUse]) -> BTreeMap<String, SkillRecord> {
    let mut skills: BTreeMap<String, SkillRecord> = BTreeMap::new();
    for install in installs {
        let record = Some(InstallRecord::from(install));
        let entry = skills.entry(install.skill().to_string()).or_default();
        match install.assertion() {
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

impl From<&SkillInstall> for InstallRecord {
    fn from(install: &SkillInstall) -> Self {
        Self {
            status: FindingStatusRecord::from(install.status()),
            ruleset_version: install.ruleset_version(),
            proof: InstallProofRecord::from(install.proof()),
            comparison_basis: InstallComparisonBasisRecord::from(install.comparison_basis()),
            observations: install
                .copies()
                .observations()
                .iter()
                .map(InstallObservationRecord::from)
                .collect(),
            completeness: InstallCompletenessRecord::from(install.copies().completeness()),
        }
    }
}

impl From<&HookExpectation> for ExpectedHookRecord {
    fn from(hook: &HookExpectation) -> Self {
        Self {
            expectation: HookSucceededRecord::from(&hook.finding),
            event: event_name(&hook.hook().event).to_owned(),
            records: hook.records,
        }
    }
}

impl From<&HookLog<TraceCall>> for HookTraceRecord {
    fn from(log: &HookLog<TraceCall>) -> Self {
        Self {
            observations: log
                .observations()
                .iter()
                .map(TraceObservationRecord::from)
                .collect(),
            completeness: HookCompletenessRecord::from(log.completeness()),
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
                call_line: span.call_line().get(),
                result_line: span.result_line().map(std::num::NonZeroUsize::get),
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

impl<C> From<&HookSucceeded<C>> for HookSucceededRecord {
    fn from(succeeded: &HookSucceeded<C>) -> Self {
        Self {
            status: FindingStatusRecord::from(succeeded.status()),
            ruleset_version: succeeded.ruleset_version(),
            proof: HookProofRecord::from(succeeded.proof()),
        }
    }
}

impl From<InstallFinding> for InstallFindingRecord {
    fn from(finding: InstallFinding) -> Self {
        match finding {
            InstallFinding::Absent => Self::Absent,
            InstallFinding::Matching => Self::Matching,
            InstallFinding::Differing => Self::Differing,
            InstallFinding::Present => Self::Present,
            InstallFinding::Unknown => Self::Unknown,
        }
    }
}

impl From<ComparisonBasis> for InstallComparisonBasisRecord {
    fn from(basis: ComparisonBasis) -> Self {
        match basis {
            ComparisonBasis::NotRequired => Self::NotRequired,
            ComparisonBasis::Available => Self::Available,
            ComparisonBasis::Unavailable { reason } => Self::Unavailable {
                reason: InstallSourceGapReasonRecord::from(reason),
            },
        }
    }
}

impl From<&InstallProofEvidence> for InstallSourceRecord {
    fn from(source: &InstallProofEvidence) -> Self {
        match source {
            InstallProofEvidence::Observation(source) => {
                Self::Namespace(InstallNamespaceSourceRecord::Observation {
                    source: source.as_str().to_owned(),
                })
            }
            InstallProofEvidence::CompleteScan(source) => {
                Self::Namespace(InstallNamespaceSourceRecord::CompleteScan {
                    source: source.as_str().to_owned(),
                })
            }
            InstallProofEvidence::EvidenceGap(gap) => {
                Self::Namespace(InstallNamespaceSourceRecord::EvidenceGap {
                    source: gap.source.as_str().to_owned(),
                    reason: InstallGapReasonRecord::from(gap.reason),
                })
            }
            InstallProofEvidence::SourceUnavailable(reason) => {
                Self::Namespace(InstallNamespaceSourceRecord::SourceUnavailable {
                    reason: InstallSourceGapReasonRecord::from(*reason),
                })
            }
            InstallProofEvidence::Crosscheck(source) => {
                Self::Crosscheck(IntegritySourceRecord::from(source))
            }
        }
    }
}

impl From<&Proof<InstallStep, InstallProofEvidence>> for InstallProofRecord {
    fn from(proof: &Proof<InstallStep, InstallProofEvidence>) -> Self {
        Self {
            status: FindingStatusRecord::from(proof.status()),
            step: InstallStepRecord::from(proof.step()),
            premises: proof
                .premises()
                .iter()
                .map(InstallPremiseRecord::from)
                .collect(),
        }
    }
}

impl From<&Premise<InstallStep, InstallProofEvidence>> for InstallPremiseRecord {
    fn from(premise: &Premise<InstallStep, InstallProofEvidence>) -> Self {
        match premise {
            Premise::Derived(proof) => Self::Derived(InstallProofRecord::from(proof)),
            Premise::Evidence(source) => Self::Evidence(InstallEvidenceRecord::Evidence {
                source: InstallSourceRecord::from(source),
            }),
        }
    }
}

impl From<&InstallStep> for InstallStepRecord {
    fn from(step: &InstallStep) -> Self {
        match step {
            InstallStep::Rule(rule) => Self::Rule {
                rule: InstallRuleRecord::from(*rule),
            },
            InstallStep::NamespaceFinding(finding) => Self::NamespaceFinding {
                finding: InstallFindingRecord::from(*finding),
            },
            InstallStep::EvidenceIntegrity(reason) => Self::EvidenceIntegrity {
                reason: ReasonRecord::from(reason),
            },
        }
    }
}

impl From<InstallRule> for InstallRuleRecord {
    fn from(rule: InstallRule) -> Self {
        match rule {
            InstallRule::MatchingCopySatisfiesInstalled => Self::MatchingCopySatisfiesInstalled,
            InstallRule::CompleteScanContradictsInstalled => Self::CompleteScanContradictsInstalled,
            InstallRule::DifferingCopyContradictsInstalled => {
                Self::DifferingCopyContradictsInstalled
            }
            InstallRule::CompleteScanSatisfiesNotInstalled => {
                Self::CompleteScanSatisfiesNotInstalled
            }
            InstallRule::ObservedCopyContradictsNotInstalled => {
                Self::ObservedCopyContradictsNotInstalled
            }
            InstallRule::InstallEvidenceIncomplete => Self::InstallEvidenceIncomplete,
            InstallRule::EvidenceContested => Self::EvidenceContested,
        }
    }
}

impl From<SourceGapReason> for InstallSourceGapReasonRecord {
    fn from(reason: SourceGapReason) -> Self {
        match reason {
            SourceGapReason::NotProvided => Self::NotProvided,
            SourceGapReason::Unreadable => Self::Unreadable,
            SourceGapReason::ScanLimitExceeded => Self::ScanLimitExceeded,
            SourceGapReason::SizeLimitExceeded => Self::SizeLimitExceeded,
        }
    }
}

impl From<&CopyObservation> for InstallObservationRecord {
    fn from(observation: &CopyObservation) -> Self {
        Self {
            source: observation.source.as_str().to_owned(),
            comparison: InstallComparisonRecord::from(observation.comparison),
        }
    }
}

impl From<&Proof<HookStep, HookProofEvidence>> for HookProofRecord {
    fn from(proof: &Proof<HookStep, HookProofEvidence>) -> Self {
        Self {
            status: FindingStatusRecord::from(proof.status()),
            step: HookStepRecord::from(proof.step()),
            premises: proof
                .premises()
                .iter()
                .map(HookPremiseRecord::from)
                .collect(),
        }
    }
}

impl From<CopyComparison> for InstallComparisonRecord {
    fn from(comparison: CopyComparison) -> Self {
        match comparison {
            CopyComparison::NotCompared => Self::NotCompared,
            CopyComparison::Matching => Self::Matching,
            CopyComparison::Differing => Self::Differing,
        }
    }
}

impl From<&InstallCompleteness> for InstallCompletenessRecord {
    fn from(completeness: &InstallCompleteness) -> Self {
        match completeness {
            InstallCompleteness::Complete { source } => Self::Complete {
                source: source.as_str().to_owned(),
            },
            InstallCompleteness::Incomplete { first, additional } => Self::Incomplete {
                gaps: std::iter::once(first)
                    .chain(additional)
                    .map(InstallGapRecord::from)
                    .collect(),
            },
        }
    }
}

impl From<&InstallEvidenceGap> for InstallGapRecord {
    fn from(gap: &InstallEvidenceGap) -> Self {
        Self {
            source: gap.source.as_str().to_owned(),
            reason: InstallGapReasonRecord::from(gap.reason),
        }
    }
}

impl From<&Premise<HookStep, HookProofEvidence>> for HookPremiseRecord {
    fn from(premise: &Premise<HookStep, HookProofEvidence>) -> Self {
        match premise {
            Premise::Derived(proof) => Self::Derived(HookProofRecord::from(proof)),
            Premise::Evidence(source) => Self::Evidence(HookEvidenceRecord::Evidence {
                source: HookSourceRecord::from(source),
            }),
        }
    }
}

impl From<&HookStep> for HookStepRecord {
    fn from(step: &HookStep) -> Self {
        match step {
            HookStep::Rule(rule) => Self::Rule {
                rule: HookRuleRecord::from(*rule),
            },
            HookStep::LogFinding(finding) => Self::LogFinding {
                finding: HookFindingRecord::from(*finding),
            },
            HookStep::EvidenceIntegrity(reason) => Self::EvidenceIntegrity {
                reason: ReasonRecord::from(reason),
            },
        }
    }
}

impl From<HookRule> for HookRuleRecord {
    fn from(rule: HookRule) -> Self {
        match rule {
            HookRule::SuccessfulCallSatisfiesHook => Self::SuccessfulCallSatisfiesHook,
            HookRule::FailedCallContradictsHook => Self::FailedCallContradictsHook,
            HookRule::CompleteScanContradictsHook => Self::CompleteScanContradictsHook,
            HookRule::HookEvidenceIncomplete => Self::HookEvidenceIncomplete,
            HookRule::EvidenceContested => Self::EvidenceContested,
        }
    }
}

impl From<InstallGapReason> for InstallGapReasonRecord {
    fn from(reason: InstallGapReason) -> Self {
        match reason {
            InstallGapReason::NotDirectory => Self::NotDirectory,
            InstallGapReason::Unreadable => Self::Unreadable,
            InstallGapReason::Unidentified => Self::Unidentified,
            InstallGapReason::ScanLimitExceeded => Self::ScanLimitExceeded,
            InstallGapReason::SizeLimitExceeded => Self::SizeLimitExceeded,
            InstallGapReason::UnrepresentableEntry => Self::UnrepresentableEntry,
        }
    }
}

impl From<HookFinding> for HookFindingRecord {
    fn from(finding: HookFinding) -> Self {
        match finding {
            HookFinding::Succeeded => Self::Succeeded,
            HookFinding::Failed => Self::Failed,
            HookFinding::NotObserved => Self::NotObserved,
            HookFinding::Unknown => Self::Unknown,
        }
    }
}

impl From<&HookProofEvidence> for HookSourceRecord {
    fn from(source: &HookProofEvidence) -> Self {
        match source {
            HookProofEvidence::Observation(source) => Self::Log(HookLogSourceRecord::Observation {
                source: source.path().to_owned(),
                line: source
                    .line_number()
                    .expect("a hook observation names its line")
                    .get(),
            }),
            HookProofEvidence::CompleteScan(source) => {
                Self::Log(HookLogSourceRecord::CompleteScan {
                    source: source.path().to_owned(),
                })
            }
            HookProofEvidence::EvidenceGap(gap) => Self::Log(HookLogSourceRecord::EvidenceGap {
                source: gap.source.path().to_owned(),
                line: gap.source.line_number().map(std::num::NonZeroUsize::get),
                reason: HookGapReasonRecord::from(gap.reason),
            }),
            HookProofEvidence::Crosscheck(source) => {
                Self::Crosscheck(IntegritySourceRecord::from(source))
            }
        }
    }
}

impl From<&CrosscheckSource> for IntegritySourceRecord {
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
            CrosscheckSource::ActivityGap(gap) => Self::ActivityGap {
                gap: ActivityGapRecord::from(*gap),
            },
            CrosscheckSource::Mutation(mutation) => Self::Mutation {
                path: ObservedPathRecord::from(&mutation.path),
                result: ToolResultRecord::from(mutation.result),
                source: TranscriptSpanRecord::from(mutation.source),
            },
            CrosscheckSource::Command(command) => Self::Command {
                text: CappedTextRecord::from(&command.text),
                result: ToolResultRecord::from(command.result),
                source: TranscriptSpanRecord::from(command.source),
            },
            CrosscheckSource::ConfigChange(change) => Self::ConfigChange {
                root: ConfigRootRecord::from(change.root),
                file: change.file,
                change: ConfigChangeRecord::from(change.change),
            },
        }
    }
}

impl From<&HookObservation<TraceCall>> for TraceObservationRecord {
    fn from(observation: &HookObservation<TraceCall>) -> Self {
        let call = &observation.value;
        Self {
            source: observation.source.path().to_owned(),
            line: observation
                .source
                .line_number()
                .expect("a hook observation names its line")
                .get(),
            event: call.event.clone(),
            agent: call.agent.clone(),
            exit_code: call.exit_code,
        }
    }
}

impl From<&HookObservation<PluginCall>> for PluginObservationRecord {
    fn from(observation: &HookObservation<PluginCall>) -> Self {
        let call = &observation.value;
        Self {
            source: observation.source.path().to_owned(),
            line: observation
                .source
                .line_number()
                .expect("a hook observation names its line")
                .get(),
            hook: call.hook.clone(),
            exit_code: call.exit_code,
        }
    }
}

impl From<&HookCompleteness> for HookCompletenessRecord {
    fn from(completeness: &HookCompleteness) -> Self {
        match completeness {
            HookCompleteness::Complete { source } => Self::Complete {
                source: source.path().to_owned(),
            },
            HookCompleteness::Incomplete { .. } => Self::Incomplete {
                gaps: completeness.gaps().map(HookGapRecord::from).collect(),
            },
        }
    }
}

impl From<&HookEvidenceGap> for HookGapRecord {
    fn from(gap: &HookEvidenceGap) -> Self {
        Self {
            source: gap.source.path().to_owned(),
            line: gap.source.line_number().map(std::num::NonZeroUsize::get),
            reason: HookGapReasonRecord::from(gap.reason),
        }
    }
}

impl From<HookGapReason> for HookGapReasonRecord {
    fn from(reason: HookGapReason) -> Self {
        match reason {
            HookGapReason::Unreadable => Self::Unreadable,
            HookGapReason::Malformed => Self::Malformed,
            HookGapReason::LineTooLong => Self::LineTooLong,
            HookGapReason::Truncated => Self::Truncated,
            HookGapReason::ScanLimitExceeded => Self::ScanLimitExceeded,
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
            SyncEvidence::Record(source) => Self::Cache(SyncCacheSourceRecord::Record {
                source: source.as_str().to_owned(),
            }),
            SyncEvidence::CompleteScan(source) => {
                Self::Cache(SyncCacheSourceRecord::CompleteScan {
                    source: source.as_str().to_owned(),
                })
            }
            SyncEvidence::EvidenceGap(gap) => Self::Cache(SyncCacheSourceRecord::EvidenceGap {
                source: gap.source.as_str().to_owned(),
                reason: SyncGapReasonRecord::from(gap.reason),
            }),
            SyncEvidence::Crosscheck(source) => {
                Self::Crosscheck(IntegritySourceRecord::from(source))
            }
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

impl From<&CappedText> for CappedTextRecord {
    fn from(text: &CappedText) -> Self {
        Self {
            prefix: text.prefix.clone(),
            original_bytes: text.original_bytes,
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
