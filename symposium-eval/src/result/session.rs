//! What a result records of the client's session.

use std::num::NonZeroUsize;
use std::path::Path;

use serde::Serialize;

use super::sanitized;
use crate::client::{Ended, Execution, Usage};
use crate::observe::activity::{
    CappedText, Completeness as ActivityCompleteness, EvidenceGap as ActivityEvidenceGap,
    ObservedPath, ToolActivity, ToolObservation, ToolResult,
};
use crate::observe::client_hook::{
    ClientHooks, Completeness as HookCompleteness, EvidenceGap as HookEvidenceGap, HookResult,
    HookRun,
};
use crate::observe::skill::{
    AttemptResult, Completeness, EvidenceGap, LoadMethod, SkillLoadAttempt, SkillLoads,
};
use crate::observe::transcript::CallSpan;

#[derive(Debug, Serialize)]
pub(super) struct SessionRecord {
    ended: EndedRecord,
    elapsed_secs: f64,
    usage: UsageRecord,
    /// Attributable attempts retained from the transcript, before claims interpret them.
    skill_loads: SkillLoadsRecord,
    /// Hook runs retained from the client transcript, before cross-checks interpret them.
    client_hooks: ClientHooksRecord,
    /// Relevant tool calls retained from the transcript, before cross-checks interpret
    /// them.
    tool_activity: ToolActivityRecord,
}

#[derive(Debug, Serialize)]
struct EndedRecord {
    status: EndedStatus,
    error: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum EndedStatus {
    Completed,
    TimedOut,
    Failed,
    NotLaunched,
    Unsupervised,
    Unreadable,
    Mismatched,
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum UsageRecord {
    Reported {
        input_tokens: u64,
        output_tokens: u64,
        cache_read_tokens: u64,
        cache_write_tokens: u64,
    },
    /// The client never reports usage.
    Unsupported,
    /// The client reports usage, but the transcript does not show this session's.
    Unknown,
}

#[derive(Debug, Serialize)]
struct SkillLoadsRecord {
    completeness: CompletenessRecord,
    attempts: Vec<SkillLoadAttemptRecord>,
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum CompletenessRecord {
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
enum EvidenceGapReasonRecord {
    SourceUnavailable,
    TranscriptDamaged,
    SessionEndMissing,
    UnattributedAttempt,
    UnreadableAttempt,
    OpaqueTool,
    UnrecognizedTool,
}

#[derive(Debug, Serialize)]
struct SkillLoadAttemptRecord {
    skill: String,
    method: LoadMethodRecord,
    result: AttemptResultRecord,
    source: TranscriptSpanRecord,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum LoadMethodRecord {
    SkillTool,
    FileRead,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum AttemptResultRecord {
    Succeeded,
    Failed,
    Unresolved,
}

#[derive(Debug, Serialize)]
struct TranscriptSpanRecord {
    call_line: usize,
    result_line: Option<usize>,
}

#[derive(Debug, Serialize)]
struct ToolActivityRecord {
    completeness: ActivityCompletenessRecord,
    observations: Vec<ToolObservationRecord>,
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum ActivityCompletenessRecord {
    Complete { ending_line: usize },
    Incomplete { gaps: Vec<ActivityGapRecord> },
}

#[derive(Debug, Serialize)]
struct ActivityGapRecord {
    reason: ActivityGapReasonRecord,
    #[serde(skip_serializing_if = "Option::is_none")]
    call_line: Option<usize>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum ActivityGapReasonRecord {
    SourceUnavailable,
    TranscriptDamaged,
    SessionEndMissing,
    UnattributedActivity,
    UnreadableCommand,
    OpaqueTool,
    UnrecognizedTool,
    ObservationLimit,
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum ToolObservationRecord {
    FileMutation {
        path: ObservedPathRecord,
        result: ToolResultRecord,
        source: TranscriptSpanRecord,
    },
    ShellCommand {
        command: CappedTextRecord,
        result: ToolResultRecord,
        source: TranscriptSpanRecord,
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
#[serde(tag = "status", rename_all = "snake_case")]
enum ClientHooksRecord {
    Reported {
        observed_events: Vec<String>,
        completeness: HookCompletenessRecord,
        runs: Vec<HookRunRecord>,
    },
    Unsupported,
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum HookCompletenessRecord {
    Complete { ending_line: usize },
    Incomplete { gaps: Vec<HookGapRecord> },
}

#[derive(Debug, Serialize)]
struct HookGapRecord {
    reason: HookGapReasonRecord,
    #[serde(skip_serializing_if = "Option::is_none")]
    line: Option<usize>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum HookGapReasonRecord {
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
struct HookRunRecord {
    event: String,
    result: HookResultRecord,
    source: HookSourceRecord,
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
struct HookSourceRecord {
    #[serde(skip_serializing_if = "Option::is_none")]
    started_line: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    response_line: Option<usize>,
}

impl SessionRecord {
    pub(super) fn new(execution: &Execution) -> Self {
        Self {
            ended: EndedRecord::from(&execution.ended),
            elapsed_secs: execution.elapsed.as_secs_f64(),
            usage: UsageRecord::from(execution.summary.usage),
            skill_loads: SkillLoadsRecord::from(&execution.skill_loads),
            client_hooks: ClientHooksRecord::from(&execution.hooks),
            tool_activity: ToolActivityRecord::from(&execution.activity),
        }
    }
}

impl From<&Ended> for EndedRecord {
    fn from(ended: &Ended) -> Self {
        let failed = |status, error: &dyn std::error::Error| Self {
            status,
            error: Some(sanitized(error)),
        };
        match ended {
            Ended::Completed => Self {
                status: EndedStatus::Completed,
                error: None,
            },
            Ended::TimedOut { after_deadline } => Self {
                status: EndedStatus::TimedOut,
                error: after_deadline.as_ref().map(|error| sanitized(error)),
            },
            Ended::Failed(error) => failed(EndedStatus::Failed, error),
            Ended::NotLaunched(error) => failed(EndedStatus::NotLaunched, error),
            Ended::Unsupervised(error) => failed(EndedStatus::Unsupervised, error),
            Ended::Unreadable(error) => failed(EndedStatus::Unreadable, error),
            Ended::Mismatched(error) => failed(EndedStatus::Mismatched, error),
        }
    }
}

impl From<Usage> for UsageRecord {
    fn from(usage: Usage) -> Self {
        match usage {
            Usage::Reported(tokens) => Self::Reported {
                input_tokens: tokens.input,
                output_tokens: tokens.output,
                cache_read_tokens: tokens.cache_read,
                cache_write_tokens: tokens.cache_write,
            },
            Usage::Unsupported => Self::Unsupported,
            Usage::Unknown => Self::Unknown,
        }
    }
}

impl From<&SkillLoads> for SkillLoadsRecord {
    fn from(loads: &SkillLoads) -> Self {
        Self {
            completeness: CompletenessRecord::from(loads.completeness()),
            attempts: loads
                .attempts()
                .iter()
                .map(SkillLoadAttemptRecord::from)
                .collect(),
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

impl From<&SkillLoadAttempt> for SkillLoadAttemptRecord {
    fn from(attempt: &SkillLoadAttempt) -> Self {
        Self {
            skill: attempt.skill.to_string(),
            method: LoadMethodRecord::from(attempt.method),
            result: AttemptResultRecord::from(attempt.result),
            source: TranscriptSpanRecord::from(attempt.source()),
        }
    }
}

impl From<LoadMethod> for LoadMethodRecord {
    fn from(method: LoadMethod) -> Self {
        match method {
            LoadMethod::SkillTool => Self::SkillTool,
            LoadMethod::FileRead => Self::FileRead,
        }
    }
}

impl From<AttemptResult> for AttemptResultRecord {
    fn from(result: AttemptResult) -> Self {
        match result {
            AttemptResult::Succeeded { .. } => Self::Succeeded,
            AttemptResult::Failed { .. } => Self::Failed,
            AttemptResult::Unresolved => Self::Unresolved,
        }
    }
}

impl From<EvidenceGap> for EvidenceGapRecord {
    fn from(gap: EvidenceGap) -> Self {
        let (reason, line) = match gap {
            EvidenceGap::SourceUnavailable => (EvidenceGapReasonRecord::SourceUnavailable, None),
            EvidenceGap::TranscriptDamaged => (EvidenceGapReasonRecord::TranscriptDamaged, None),
            EvidenceGap::SessionEndMissing => (EvidenceGapReasonRecord::SessionEndMissing, None),
            EvidenceGap::UnattributedAttempt { call_line } => (
                EvidenceGapReasonRecord::UnattributedAttempt,
                Some(call_line.get()),
            ),
            EvidenceGap::UnreadableAttempt { call_line } => (
                EvidenceGapReasonRecord::UnreadableAttempt,
                Some(call_line.get()),
            ),
            EvidenceGap::OpaqueTool { call_line } => {
                (EvidenceGapReasonRecord::OpaqueTool, Some(call_line.get()))
            }
            EvidenceGap::UnrecognizedTool { call_line } => (
                EvidenceGapReasonRecord::UnrecognizedTool,
                Some(call_line.get()),
            ),
        };
        Self { reason, line }
    }
}

impl From<CallSpan> for TranscriptSpanRecord {
    fn from(span: CallSpan) -> Self {
        Self {
            call_line: span.call_line().get(),
            result_line: span.result_line().map(std::num::NonZeroUsize::get),
        }
    }
}

impl From<&ToolActivity> for ToolActivityRecord {
    fn from(activity: &ToolActivity) -> Self {
        Self {
            completeness: ActivityCompletenessRecord::from(activity.completeness()),
            observations: activity
                .observations()
                .iter()
                .map(ToolObservationRecord::from)
                .collect(),
        }
    }
}

impl From<&ActivityCompleteness> for ActivityCompletenessRecord {
    fn from(completeness: &ActivityCompleteness) -> Self {
        match completeness {
            ActivityCompleteness::Complete { ending_line } => Self::Complete {
                ending_line: ending_line.get(),
            },
            ActivityCompleteness::Incomplete { .. } => Self::Incomplete {
                gaps: completeness.gaps().map(ActivityGapRecord::from).collect(),
            },
        }
    }
}

impl From<ActivityEvidenceGap> for ActivityGapRecord {
    fn from(gap: ActivityEvidenceGap) -> Self {
        let (reason, call_line) = match gap {
            ActivityEvidenceGap::SourceUnavailable => {
                (ActivityGapReasonRecord::SourceUnavailable, None)
            }
            ActivityEvidenceGap::TranscriptDamaged => {
                (ActivityGapReasonRecord::TranscriptDamaged, None)
            }
            ActivityEvidenceGap::SessionEndMissing => {
                (ActivityGapReasonRecord::SessionEndMissing, None)
            }
            ActivityEvidenceGap::UnattributedActivity { call_line } => (
                ActivityGapReasonRecord::UnattributedActivity,
                Some(call_line.get()),
            ),
            ActivityEvidenceGap::UnreadableCommand { call_line } => (
                ActivityGapReasonRecord::UnreadableCommand,
                Some(call_line.get()),
            ),
            ActivityEvidenceGap::OpaqueTool { call_line } => {
                (ActivityGapReasonRecord::OpaqueTool, Some(call_line.get()))
            }
            ActivityEvidenceGap::UnrecognizedTool { call_line } => (
                ActivityGapReasonRecord::UnrecognizedTool,
                Some(call_line.get()),
            ),
            ActivityEvidenceGap::ObservationLimit { call_line } => (
                ActivityGapReasonRecord::ObservationLimit,
                call_line.map(NonZeroUsize::get),
            ),
        };
        Self { reason, call_line }
    }
}

impl From<&ToolObservation> for ToolObservationRecord {
    fn from(observation: &ToolObservation) -> Self {
        match observation {
            ToolObservation::FileMutation(mutation) => Self::FileMutation {
                path: ObservedPathRecord::from(&mutation.path),
                result: ToolResultRecord::from(mutation.result),
                source: TranscriptSpanRecord::from(mutation.source),
            },
            ToolObservation::ShellCommand(command) => Self::ShellCommand {
                command: CappedTextRecord::from(&command.text),
                result: ToolResultRecord::from(command.result),
                source: TranscriptSpanRecord::from(command.source),
            },
        }
    }
}

impl From<&ObservedPath> for ObservedPathRecord {
    fn from(path: &ObservedPath) -> Self {
        match path {
            ObservedPath::Readable { reported, resolved } => Self::Readable {
                reported: super::capped_copy(reported),
                resolved: resolved
                    .as_deref()
                    .map(Path::to_string_lossy)
                    .map(|path| super::capped_copy(&path)),
            },
            ObservedPath::Unreadable => Self::Unreadable,
        }
    }
}

impl From<&CappedText> for CappedTextRecord {
    fn from(text: &CappedText) -> Self {
        Self {
            prefix: super::capped_copy(&text.prefix),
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

impl From<&ClientHooks> for ClientHooksRecord {
    fn from(hooks: &ClientHooks) -> Self {
        match hooks {
            ClientHooks::Unsupported => Self::Unsupported,
            ClientHooks::Reported(runs) => Self::Reported {
                observed_events: runs
                    .observed()
                    .iter()
                    .map(|event| event.name().to_owned())
                    .collect(),
                completeness: HookCompletenessRecord::from(runs.completeness()),
                runs: runs.runs().iter().map(HookRunRecord::from).collect(),
            },
        }
    }
}

impl From<&HookCompleteness> for HookCompletenessRecord {
    fn from(completeness: &HookCompleteness) -> Self {
        match completeness {
            HookCompleteness::Complete { ending_line } => Self::Complete {
                ending_line: ending_line.get(),
            },
            HookCompleteness::Incomplete { .. } => Self::Incomplete {
                gaps: completeness.gaps().map(HookGapRecord::from).collect(),
            },
        }
    }
}

impl From<HookEvidenceGap> for HookGapRecord {
    fn from(gap: HookEvidenceGap) -> Self {
        let (reason, line) = match gap {
            HookEvidenceGap::SourceUnavailable => (HookGapReasonRecord::SourceUnavailable, None),
            HookEvidenceGap::TranscriptDamaged { line } => {
                (HookGapReasonRecord::TranscriptDamaged, line)
            }
            HookEvidenceGap::ProvenanceMismatch { line } => {
                (HookGapReasonRecord::ProvenanceMismatch, line)
            }
            HookEvidenceGap::SessionEndMissing => (HookGapReasonRecord::SessionEndMissing, None),
            HookEvidenceGap::UnattributedRun { line } => {
                (HookGapReasonRecord::UnattributedRun, Some(line))
            }
            HookEvidenceGap::UnpairedResponse { line } => {
                (HookGapReasonRecord::UnpairedResponse, Some(line))
            }
            HookEvidenceGap::UnreadableRun { line } => {
                (HookGapReasonRecord::UnreadableRun, Some(line))
            }
            HookEvidenceGap::ObservationLimit { line } => {
                (HookGapReasonRecord::ObservationLimit, line)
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
            event: super::capped_copy(run.event.name()),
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
