//! Stable result-schema types for hook facts reported by a client.
//!
//! These are observations, not claims. The expectation records separately retain the
//! proof that interprets them.

use serde::Serialize;

use crate::client::{HookEvent, HookEvidence, HookResult, HookRun, HookRuns};

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub(super) enum TranscriptHookEvidenceRecord {
    Unsupported,
    Reported {
        observed_events: Vec<String>,
        runs: Vec<TranscriptHookRunRecord>,
        complete: bool,
    },
}

#[derive(Debug, Serialize)]
pub(super) struct TranscriptHookRunRecord {
    event: String,
    result: HookResultRecord,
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

impl From<&HookEvidence> for TranscriptHookEvidenceRecord {
    fn from(evidence: &HookEvidence) -> Self {
        match evidence {
            HookEvidence::Unsupported => Self::Unsupported,
            HookEvidence::Reported(runs) => Self::from(runs),
        }
    }
}

impl From<&HookRuns> for TranscriptHookEvidenceRecord {
    fn from(hooks: &HookRuns) -> Self {
        Self::Reported {
            observed_events: hooks
                .observed
                .iter()
                .map(event_name)
                .map(str::to_owned)
                .collect(),
            runs: hooks
                .runs
                .iter()
                .map(TranscriptHookRunRecord::from)
                .collect(),
            complete: hooks.complete,
        }
    }
}

impl From<&HookRun> for TranscriptHookRunRecord {
    fn from(run: &HookRun) -> Self {
        Self {
            event: event_name(&run.event).to_owned(),
            result: HookResultRecord::from(&run.result),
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

/// An event by Symposium's name for it.
pub(super) fn event_name(event: &HookEvent) -> &str {
    match event {
        HookEvent::SessionStart => "SessionStart",
        HookEvent::Stop => "Stop",
        HookEvent::Other(name) => name,
    }
}
