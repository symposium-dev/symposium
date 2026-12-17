//! File mutations and shell commands observed in a client's transcript.

use std::num::NonZeroUsize;
use std::path::PathBuf;

use super::transcript::{CallSpan, Completeness as TranscriptCompleteness};

pub(crate) type Completeness = TranscriptCompleteness<EvidenceGap>;

/// Every retained tool action relevant to protected evidence, in transcript order,
/// and whether absence is meaningful.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ToolActivity {
    observations: Vec<ToolObservation>,
    completeness: Completeness,
}

impl ToolActivity {
    pub(crate) fn new(observations: Vec<ToolObservation>, completeness: Completeness) -> Self {
        Self {
            observations,
            completeness,
        }
    }

    /// No activity, from a transcript that could not be read.
    pub(crate) fn unread() -> Self {
        Self::new(
            Vec::new(),
            Completeness::incomplete(EvidenceGap::SourceUnavailable),
        )
    }

    pub(crate) fn observations(&self) -> &[ToolObservation] {
        &self.observations
    }

    pub(crate) fn completeness(&self) -> &Completeness {
        &self.completeness
    }
}

/// Why the activity record cannot establish that no relevant tool call occurred.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EvidenceGap {
    /// The runner could not safely read a transcript at all.
    SourceUnavailable,
    /// Some transcript data that could contain a call was malformed or dropped.
    TranscriptDamaged,
    /// The session never reached its terminal result event.
    SessionEndMissing,
    /// A relevant call did not identify the session that made it.
    UnattributedActivity { call_line: NonZeroUsize },
    /// A command-running tool's input could not be interpreted.
    UnreadableCommand { call_line: NonZeroUsize },
    /// A tool may have performed nested work absent from the parent transcript.
    OpaqueTool { call_line: NonZeroUsize },
    /// A tool unknown to this adapter may have performed relevant work.
    UnrecognizedTool { call_line: NonZeroUsize },
    /// The adapter's bounded observation record could not retain another gap.
    ObservationLimit { call_line: Option<NonZeroUsize> },
}

impl EvidenceGap {
    pub(crate) fn call_line(self) -> Option<NonZeroUsize> {
        match self {
            Self::UnattributedActivity { call_line }
            | Self::UnreadableCommand { call_line }
            | Self::OpaqueTool { call_line }
            | Self::UnrecognizedTool { call_line } => Some(call_line),
            Self::ObservationLimit { call_line } => call_line,
            Self::SourceUnavailable | Self::TranscriptDamaged | Self::SessionEndMissing => None,
        }
    }
}

/// One relevant action the transcript shows the agent asking a tool to perform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ToolObservation {
    FileMutation(FileMutation),
    ShellCommand(ShellCommand),
}

/// A call to a tool that creates, changes or deletes the file at `path`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileMutation {
    pub(crate) path: ObservedPath,
    pub(crate) result: ToolResult,
    pub(crate) source: CallSpan,
}

/// The path a call named.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ObservedPath {
    Readable {
        reported: String,
        /// Resolved by name against where the session ran; `None` when that leaves it
        /// without a root.
        resolved: Option<PathBuf>,
    },
    /// The call named no path that could be read, so it could have been any file.
    Unreadable,
}

/// A shell command the agent asked to run. Only its text is known, never its effects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ShellCommand {
    pub(crate) text: CappedText,
    pub(crate) result: ToolResult,
    pub(crate) source: CallSpan,
}

/// Text the agent chose, kept only up to a limit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CappedText {
    /// Its first bytes, ending on a character boundary.
    pub(crate) prefix: String,
    pub(crate) original_bytes: usize,
}

impl CappedText {
    pub(crate) fn new(text: &str, limit: usize) -> Self {
        Self {
            prefix: text[..text.floor_char_boundary(limit)].to_owned(),
            original_bytes: text.len(),
        }
    }
}

/// How a tool call's result arrived.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToolResult {
    Succeeded,
    /// An error, which is also how a denial arrives.
    Failed,
    /// No result in the transcript.
    Missing,
}
