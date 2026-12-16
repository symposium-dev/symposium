//! Stable result-schema types for hook facts reported by a client.
//!
//! These are observations, not claims. The expectation records separately retain the
//! proof that interprets them.

use std::num::NonZeroUsize;

use serde::Serialize;

use crate::observe::client_hook::{
    ClientHooks, Completeness, EvidenceGap, HookEvent, HookResult, HookRun,
};

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub(super) enum TranscriptHookEvidenceRecord {
    Unsupported,
    Reported {
        observed_events: Vec<String>,
        completeness: CompletenessRecord,
        runs: Vec<HookRunRecord>,
    },
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub(super) enum CompletenessRecord {
    Complete { ending_line: usize },
    Incomplete { gaps: Vec<EvidenceGapRecord> },
}

#[derive(Debug, Serialize)]
pub(super) struct EvidenceGapRecord {
    reason: EvidenceGapReasonRecord,
    #[serde(skip_serializing_if = "Option::is_none")]
    line: Option<usize>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum EvidenceGapReasonRecord {
    SourceUnavailable,
    TranscriptDamaged,
    ProvenanceMismatch,
    SessionEndMissing,
    UnattributedRun,
    UnpairedResponse,
    UnreadableRun,
    ObservationLimit,
}

#[derive(Debug, Serialize)]
pub(super) struct HookRunRecord {
    event: String,
    result: HookResultRecord,
    source: HookSourceRecord,
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub(super) enum HookResultRecord {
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
pub(super) struct HookSourceRecord {
    #[serde(skip_serializing_if = "Option::is_none")]
    started_line: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    response_line: Option<usize>,
}

impl From<&ClientHooks> for TranscriptHookEvidenceRecord {
    fn from(hooks: &ClientHooks) -> Self {
        match hooks {
            ClientHooks::Unsupported => Self::Unsupported,
            ClientHooks::Reported(runs) => Self::Reported {
                observed_events: runs
                    .observed()
                    .iter()
                    .map(event_name)
                    .map(str::to_owned)
                    .collect(),
                completeness: CompletenessRecord::from(runs.completeness()),
                runs: runs.runs().iter().map(HookRunRecord::from).collect(),
            },
        }
    }
}

impl From<&Completeness> for CompletenessRecord {
    fn from(completeness: &Completeness) -> Self {
        match completeness {
            Completeness::Complete { ending_line } => Self::Complete {
                ending_line: ending_line.get(),
            },
            Completeness::Incomplete { .. } => Self::Incomplete {
                gaps: completeness.gaps().map(EvidenceGapRecord::from).collect(),
            },
        }
    }
}

impl From<EvidenceGap> for EvidenceGapRecord {
    fn from(gap: EvidenceGap) -> Self {
        let (reason, line) = match gap {
            EvidenceGap::SourceUnavailable => (EvidenceGapReasonRecord::SourceUnavailable, None),
            EvidenceGap::TranscriptDamaged { line } => {
                (EvidenceGapReasonRecord::TranscriptDamaged, line)
            }
            EvidenceGap::ProvenanceMismatch { line } => {
                (EvidenceGapReasonRecord::ProvenanceMismatch, line)
            }
            EvidenceGap::SessionEndMissing => (EvidenceGapReasonRecord::SessionEndMissing, None),
            EvidenceGap::UnattributedRun { line } => {
                (EvidenceGapReasonRecord::UnattributedRun, Some(line))
            }
            EvidenceGap::UnpairedResponse { line } => {
                (EvidenceGapReasonRecord::UnpairedResponse, Some(line))
            }
            EvidenceGap::UnreadableRun { line } => {
                (EvidenceGapReasonRecord::UnreadableRun, Some(line))
            }
            EvidenceGap::ObservationLimit { line } => {
                (EvidenceGapReasonRecord::ObservationLimit, line)
            }
        };
        Self {
            reason,
            line: line.map(NonZeroUsize::get),
        }
    }
}

impl From<&HookRun> for HookRunRecord {
    fn from(run: &HookRun) -> Self {
        Self {
            event: super::capped_copy(event_name(&run.event)),
            result: HookResultRecord::from(&run.result),
            source: HookSourceRecord {
                started_line: run.source.started_line().map(NonZeroUsize::get),
                response_line: run.source.response_line().map(NonZeroUsize::get),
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
                outcome: super::capped_copy(outcome),
                exit_code: *exit_code,
            },
        }
    }
}

/// An event by Symposium's name for it.
pub(super) fn event_name(event: &HookEvent) -> &str {
    event.name()
}
