//! What a result records of a Symposium trial's expectations.

use std::collections::BTreeMap;

use serde::Serialize;

use super::concern::ConcernRecord;
use super::session::EvidenceGapRecord;
use crate::client::HookEvent;
use crate::expect::decide::{Checked, Expectations, HasVerdict, HookExpectation};
use crate::expect::installed::{InstallAssertion, InstallEvidence, SkillInstall};
use crate::expect::log::CallEvidence;
use crate::expect::sync::SyncEvidence;
use crate::expect::{
    FindingStatus, Premise, Proof, SkillLoadFinding, SkillUse, SkillUseRule, SkillUseSource,
    SkillUseStep, UseAssertion, Verdict,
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
    sync_recorded: EvidenceRecord,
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
    Recorded,
    NotRecorded,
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
                sync_recorded: EvidenceRecord::new(
                    &expectations.sync,
                    EvidenceKind::from(expectations.sync.decided),
                ),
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

impl From<SyncEvidence> for EvidenceKind {
    fn from(evidence: SyncEvidence) -> Self {
        match evidence {
            SyncEvidence::Recorded => Self::Recorded,
            SyncEvidence::NotRecorded => Self::NotRecorded,
            SyncEvidence::Unknown => Self::Unknown,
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

/// An event by Symposium's name for it.
pub(super) fn event_name(event: &HookEvent) -> &str {
    match event {
        HookEvent::SessionStart => "SessionStart",
        HookEvent::Stop => "Stop",
        HookEvent::Other(name) => name,
    }
}
