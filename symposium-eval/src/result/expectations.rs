//! What a result records of a Symposium trial's expectations.

use std::collections::BTreeMap;

use serde::Serialize;

use super::concern::ConcernRecord;
use super::session::EvidenceGapRecord;
use crate::client::HookEvent;
use crate::expect::decide::{Checked, Expectations, HasVerdict, HookExpectation};
use crate::expect::installed::{InstallAssertion, InstallEvidence, SkillInstall};
use crate::expect::log::CallEvidence;
use crate::expect::sync::{FindingSource, SyncAssessment, SyncFinding};
use crate::expect::{SkillLoadFinding, SkillUse, SkillUseSource, UseAssertion, Verdict};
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
    sync_recorded: SyncAssessmentRecord,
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
        let entry = skills.entry(used.skill.to_string()).or_default();
        match used.assertion {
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
    match event {
        HookEvent::SessionStart => "SessionStart",
        HookEvent::Stop => "Stop",
        HookEvent::Other(name) => name,
    }
}
