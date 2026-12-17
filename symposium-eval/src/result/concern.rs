//! What a result records of a concern: a stable `reason` code for scripts, and a
//! `detail` for people, which may change.

use serde::Serialize;

use super::capped;
use super::expectations::event_name;
use crate::expect::crosscheck::{Concern, Reason};
use crate::observe::activity::EvidenceGap as ActivityGap;

#[derive(Debug, Serialize)]
pub(super) struct ConcernRecord {
    kind: ConcernKind,
    reason: ReasonCode,
    detail: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum ConcernKind {
    Contradiction,
    Uncertainty,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum ReasonCode {
    HookAbsent,
    HookDidNotSucceed,
    HookSucceeded,
    HookRecordIncomplete,
    ExtraHookRecords,
    HookOutcomeUnknown,
    Mutated,
    MutationUnsettled,
    UnplacedMutation,
    CaseOnlyMatch,
    ActivityIncomplete,
    CommandNamesProtected,
    CommandTruncated,
    ConfigChanged,
}

impl From<&Concern> for ConcernRecord {
    fn from(concern: &Concern) -> Self {
        let (kind, reason) = match concern {
            Concern::Contradiction(reason) => (ConcernKind::Contradiction, reason),
            Concern::Uncertainty(reason) => (ConcernKind::Uncertainty, reason),
        };
        Self {
            kind,
            reason: ReasonCode::from(reason),
            detail: capped(detail(reason)),
        }
    }
}

impl From<&Reason> for ReasonCode {
    fn from(reason: &Reason) -> Self {
        match reason {
            Reason::HookAbsent { .. } => Self::HookAbsent,
            Reason::HookDidNotSucceed { .. } => Self::HookDidNotSucceed,
            Reason::HookSucceeded { .. } => Self::HookSucceeded,
            Reason::HookRecordIncomplete { .. } => Self::HookRecordIncomplete,
            Reason::ExtraHookRecords { .. } => Self::ExtraHookRecords,
            Reason::HookOutcomeUnknown { .. } => Self::HookOutcomeUnknown,
            Reason::Mutated { .. } => Self::Mutated,
            Reason::MutationUnsettled { .. } => Self::MutationUnsettled,
            Reason::UnplacedMutation { .. } => Self::UnplacedMutation,
            Reason::CaseOnlyMatch { .. } => Self::CaseOnlyMatch,
            Reason::ActivityIncomplete { .. } => Self::ActivityIncomplete,
            Reason::CommandNamesProtected { .. } => Self::CommandNamesProtected,
            Reason::CommandTruncated { .. } => Self::CommandTruncated,
            Reason::ConfigChanged(_) => Self::ConfigChanged,
        }
    }
}

/// What a person needs to follow up on `reason`.
fn detail(reason: &Reason) -> String {
    match reason {
        Reason::HookAbsent { event }
        | Reason::HookSucceeded { event }
        | Reason::HookRecordIncomplete { event }
        | Reason::HookOutcomeUnknown { event } => event_name(event).to_owned(),
        Reason::HookDidNotSucceed { event, results } => {
            format!("{}: {results:?}", event_name(event))
        }
        Reason::ExtraHookRecords {
            event,
            records,
            runs,
        } => format!("records: {records}, runs of {}: {runs}", event_name(event)),
        Reason::Mutated {
            protected,
            path,
            source,
        } => format!(
            "{protected:?} at {} ({})",
            path.display(),
            transcript_source(*source)
        ),
        Reason::MutationUnsettled {
            protected,
            path,
            result,
            source,
        }
        | Reason::CaseOnlyMatch {
            protected,
            path,
            result,
            source,
        } => format!(
            "{protected:?} at {} ({result:?}, {})",
            path.display(),
            transcript_source(*source)
        ),
        Reason::UnplacedMutation {
            reported,
            result,
            source,
        } => {
            let path = reported.as_deref().unwrap_or("an unreadable path");
            format!("{path} ({result:?}, {})", transcript_source(*source))
        }
        Reason::ActivityIncomplete { gap } => activity_gap(*gap),
        Reason::CommandNamesProtected {
            protected,
            command,
            result,
            source,
        } => format!(
            "{protected:?}: {} ({result:?}, {})",
            command.prefix,
            transcript_source(*source)
        ),
        Reason::CommandTruncated {
            command,
            result,
            source,
        } => format!(
            "{} of {} bytes kept ({result:?}, {})",
            command.prefix.len(),
            command.original_bytes,
            transcript_source(*source)
        ),
        Reason::ConfigChanged(change) => {
            format!("{:?} {} {:?}", change.root, change.file, change.change)
        }
    }
}

fn activity_gap(gap: ActivityGap) -> String {
    match gap {
        ActivityGap::SourceUnavailable => "activity source unavailable".to_owned(),
        ActivityGap::TranscriptDamaged => "transcript was damaged".to_owned(),
        ActivityGap::SessionEndMissing => "session ending was not observed".to_owned(),
        ActivityGap::UnattributedActivity { call_line } => {
            format!("activity at transcript line {call_line} named no session")
        }
        ActivityGap::UnreadableCommand { call_line } => {
            format!("command at transcript line {call_line} could not be read")
        }
        ActivityGap::OpaqueTool { call_line } => {
            format!("opaque tool at transcript line {call_line} may hide activity")
        }
        ActivityGap::UnrecognizedTool { call_line } => {
            format!("unrecognized tool at transcript line {call_line} may hide activity")
        }
        ActivityGap::ObservationLimit { call_line } => match call_line {
            Some(call_line) => {
                format!("activity gap limit reached at transcript line {call_line}")
            }
            None => "activity gap limit reached".to_owned(),
        },
    }
}

fn transcript_source(source: crate::observe::transcript::CallSpan) -> String {
    match source.result_line() {
        Some(result) => format!("transcript lines {} and {}", source.call_line(), result),
        None => format!("transcript line {}", source.call_line()),
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;

    use super::*;

    #[test]
    fn activity_gap_details_are_written_for_people() {
        let line = NonZeroUsize::MIN;
        let cases = [
            (
                ActivityGap::SourceUnavailable,
                "activity source unavailable",
            ),
            (ActivityGap::TranscriptDamaged, "transcript was damaged"),
            (
                ActivityGap::SessionEndMissing,
                "session ending was not observed",
            ),
            (
                ActivityGap::UnattributedActivity { call_line: line },
                "activity at transcript line 1 named no session",
            ),
            (
                ActivityGap::UnreadableCommand { call_line: line },
                "command at transcript line 1 could not be read",
            ),
            (
                ActivityGap::OpaqueTool { call_line: line },
                "opaque tool at transcript line 1 may hide activity",
            ),
            (
                ActivityGap::UnrecognizedTool { call_line: line },
                "unrecognized tool at transcript line 1 may hide activity",
            ),
            (
                ActivityGap::ObservationLimit { call_line: None },
                "activity gap limit reached",
            ),
            (
                ActivityGap::ObservationLimit {
                    call_line: Some(line),
                },
                "activity gap limit reached at transcript line 1",
            ),
        ];

        for (gap, expected) in cases {
            assert_eq!(activity_gap(gap), expected);
        }
    }
}
