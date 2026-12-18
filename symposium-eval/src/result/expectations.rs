//! What a result records of a Symposium trial's expectations.

use std::collections::BTreeMap;

use serde::Serialize;

use super::concern::ConcernRecord;
use super::session::EvidenceGapRecord;
use crate::expect::decide::{Checked, Expectations, HookExpectation};
use crate::expect::hooks::{FindingSource as HookFindingSource, HookAssessment, HookFinding};
use crate::expect::installed::{
    FindingSource as InstallFindingSource, InstallAssertion, InstallFinding, SkillInstall,
};
use crate::expect::sync::{FindingSource, SyncAssessment, SyncFinding};
use crate::expect::{SkillLoadFinding, SkillUse, SkillUseSource, UseAssertion, Verdict};
use crate::observe::client_hook::HookEvent;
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
    session_start: HookAssessmentRecord,
    sync_recorded: SyncAssessmentRecord,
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
struct HookAssessmentRecord {
    verdict: VerdictRecord,
    finding: HookFindingRecord,
    finding_verdict: VerdictRecord,
    sources: Vec<HookFindingSourceRecord>,
    concerns: Vec<ConcernRecord>,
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
#[serde(tag = "kind", rename_all = "snake_case")]
enum HookFindingSourceRecord {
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
struct SyncAssessmentRecord {
    verdict: VerdictRecord,
    finding: SyncFindingRecord,
    finding_verdict: VerdictRecord,
    sources: Vec<SyncFindingSourceRecord>,
    observations: Vec<SyncObservationRecord>,
    completeness: SyncCompletenessRecord,
    concerns: Vec<ConcernRecord>,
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
enum SyncFindingSourceRecord {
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

/// One installed or not-installed claim and the observations behind its finding.
#[derive(Debug, Serialize)]
struct InstallAssessmentRecord {
    verdict: VerdictRecord,
    finding: InstallFindingRecord,
    finding_verdict: VerdictRecord,
    sources: Vec<InstallFindingSourceRecord>,
    comparison_basis: InstallComparisonBasisRecord,
    observations: Vec<InstallObservationRecord>,
    completeness: InstallCompletenessRecord,
    concerns: Vec<ConcernRecord>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum VerdictRecord {
    Pass,
    Fail,
    Inconclusive,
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
enum InstallFindingSourceRecord {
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
    expectation: HookAssessmentRecord,
    event: String,
    records: usize,
}

/// Each assertion the task makes about one skill.
#[derive(Debug, Default, Serialize)]
struct SkillRecord {
    #[serde(skip_serializing_if = "Option::is_none")]
    installed: Option<InstallAssessmentRecord>,
    #[serde(skip_serializing_if = "Option::is_none")]
    not_installed: Option<InstallAssessmentRecord>,
    #[serde(skip_serializing_if = "Option::is_none")]
    used: Option<UseRecord>,
    #[serde(skip_serializing_if = "Option::is_none")]
    not_used: Option<UseRecord>,
}

#[derive(Debug, Serialize)]
struct UseRecord {
    verdict: VerdictRecord,
    finding: SkillLoadFindingRecord,
    sources: Vec<SkillUseSourceRecord>,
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
                    .map(|checked| {
                        (
                            checked.decided.hook.name.to_string(),
                            ExpectedHookRecord::from(checked),
                        )
                    })
                    .collect(),
            },
            sync: SyncRecord {
                hook_trace: HookTraceRecord::from(&expectations.hook_trace),
                session_start: HookAssessmentRecord::from(&expectations.session_start),
                sync_recorded: SyncAssessmentRecord::from(&expectations.sync),
            },
        }
    }
}

/// Every skill's assertions, keyed by the skill.
fn skills(installs: &[Checked<SkillInstall>], uses: &[SkillUse]) -> BTreeMap<String, SkillRecord> {
    let mut skills: BTreeMap<String, SkillRecord> = BTreeMap::new();
    for checked in installs {
        let install = &checked.decided;
        let record = Some(InstallAssessmentRecord::from(checked));
        let entry = skills.entry(install.skill.to_string()).or_default();
        match install.assertion {
            InstallAssertion::Installed => entry.installed = record,
            InstallAssertion::NotInstalled => entry.not_installed = record,
        }
    }
    for used in uses {
        let record = Some(UseRecord::from(used));
        let entry = skills.entry(used.skill.to_string()).or_default();
        match used.assertion {
            UseAssertion::Used => entry.used = record,
            UseAssertion::NotUsed => entry.not_used = record,
        }
    }
    skills
}

impl From<&Checked<SkillInstall>> for InstallAssessmentRecord {
    fn from(checked: &Checked<SkillInstall>) -> Self {
        let install = &checked.decided;
        Self {
            verdict: VerdictRecord::from(checked.verdict()),
            finding: InstallFindingRecord::from(install.finding),
            finding_verdict: VerdictRecord::from(checked.evidence_verdict()),
            sources: install
                .sources
                .iter()
                .map(InstallFindingSourceRecord::from)
                .collect(),
            comparison_basis: InstallComparisonBasisRecord::from(install.comparison_basis()),
            observations: install
                .copies
                .observations()
                .iter()
                .map(InstallObservationRecord::from)
                .collect(),
            completeness: InstallCompletenessRecord::from(install.copies.completeness()),
            concerns: checked.concerns.iter().map(ConcernRecord::from).collect(),
        }
    }
}

impl From<&Checked<HookExpectation>> for ExpectedHookRecord {
    fn from(checked: &Checked<HookExpectation>) -> Self {
        let hook = &checked.decided;
        Self {
            expectation: HookAssessmentRecord::new(
                checked.verdict(),
                &hook.assessment,
                &checked.concerns,
            ),
            event: event_name(&hook.hook.event).to_owned(),
            records: hook.records,
        }
    }
}

impl From<&Checked<HookAssessment>> for HookAssessmentRecord {
    fn from(checked: &Checked<HookAssessment>) -> Self {
        Self::new(checked.verdict(), &checked.decided, &checked.concerns)
    }
}

impl HookAssessmentRecord {
    fn new(
        verdict: Verdict,
        assessment: &HookAssessment,
        concerns: &[crate::expect::crosscheck::Concern],
    ) -> Self {
        Self {
            verdict: VerdictRecord::from(verdict),
            finding: HookFindingRecord::from(assessment.finding),
            finding_verdict: VerdictRecord::from(assessment.verdict()),
            sources: assessment
                .sources
                .iter()
                .map(HookFindingSourceRecord::from)
                .collect(),
            concerns: concerns.iter().map(ConcernRecord::from).collect(),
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
            verdict: VerdictRecord::from(used.verdict),
            finding: SkillLoadFindingRecord::from(used.finding),
            sources: used
                .sources
                .iter()
                .copied()
                .map(SkillUseSourceRecord::from)
                .collect(),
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

impl From<Verdict> for VerdictRecord {
    fn from(verdict: Verdict) -> Self {
        match verdict {
            Verdict::Pass => Self::Pass,
            Verdict::Fail => Self::Fail,
            Verdict::Inconclusive => Self::Inconclusive,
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

impl From<&InstallFindingSource> for InstallFindingSourceRecord {
    fn from(source: &InstallFindingSource) -> Self {
        match source {
            InstallFindingSource::Observation(source) => Self::Observation {
                source: source.as_str().to_owned(),
            },
            InstallFindingSource::CompleteScan(source) => Self::CompleteScan {
                source: source.as_str().to_owned(),
            },
            InstallFindingSource::EvidenceGap(gap) => Self::EvidenceGap {
                source: gap.source.as_str().to_owned(),
                reason: InstallGapReasonRecord::from(gap.reason),
            },
            InstallFindingSource::SourceUnavailable(reason) => Self::SourceUnavailable {
                reason: InstallSourceGapReasonRecord::from(*reason),
            },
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

impl From<&HookFindingSource> for HookFindingSourceRecord {
    fn from(source: &HookFindingSource) -> Self {
        match source {
            HookFindingSource::Observation(source) => Self::Observation {
                source: source.path().to_owned(),
                line: source
                    .line_number()
                    .expect("a hook observation names its line")
                    .get(),
            },
            HookFindingSource::CompleteScan(source) => Self::CompleteScan {
                source: source.path().to_owned(),
            },
            HookFindingSource::EvidenceGap(gap) => Self::EvidenceGap {
                source: gap.source.path().to_owned(),
                line: gap.source.line_number().map(std::num::NonZeroUsize::get),
                reason: HookGapReasonRecord::from(gap.reason),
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

impl From<&Checked<SyncAssessment>> for SyncAssessmentRecord {
    fn from(checked: &Checked<SyncAssessment>) -> Self {
        let assessment = &checked.decided;
        Self {
            verdict: VerdictRecord::from(checked.verdict()),
            finding: SyncFindingRecord::from(assessment.finding),
            finding_verdict: VerdictRecord::from(checked.evidence_verdict()),
            sources: assessment
                .sources
                .iter()
                .map(SyncFindingSourceRecord::from)
                .collect(),
            observations: assessment
                .records
                .observations()
                .iter()
                .map(SyncObservationRecord::from)
                .collect(),
            completeness: SyncCompletenessRecord::from(assessment.records.completeness()),
            concerns: checked.concerns.iter().map(ConcernRecord::from).collect(),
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

impl From<&FindingSource> for SyncFindingSourceRecord {
    fn from(source: &FindingSource) -> Self {
        match source {
            FindingSource::Record(source) => Self::Record {
                source: source.as_str().to_owned(),
            },
            FindingSource::CompleteScan(source) => Self::CompleteScan {
                source: source.as_str().to_owned(),
            },
            FindingSource::EvidenceGap(gap) => Self::EvidenceGap {
                source: gap.source.as_str().to_owned(),
                reason: SyncGapReasonRecord::from(gap.reason),
            },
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
    event.name()
}
