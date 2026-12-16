//! Skill-load attempts observed in a client's transcript.

use std::num::NonZeroUsize;

use crate::task::SkillName;

pub(crate) type Completeness = super::transcript::Completeness<EvidenceGap>;

/// Every attributable attempt to load a task skill, and whether absence is meaningful.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SkillLoads {
    attempts: Vec<SkillLoadAttempt>,
    completeness: Completeness,
}

impl SkillLoads {
    pub(crate) fn new(attempts: Vec<SkillLoadAttempt>, completeness: Completeness) -> Self {
        Self {
            attempts,
            completeness,
        }
    }

    pub(crate) fn attempts(&self) -> &[SkillLoadAttempt] {
        &self.attempts
    }

    /// No usable transcript record.
    pub(crate) fn unread() -> Self {
        Self::new(
            Vec::new(),
            Completeness::incomplete(EvidenceGap::SourceUnavailable),
        )
    }

    pub(crate) fn completeness(&self) -> &Completeness {
        &self.completeness
    }
}

/// Why absence cannot be concluded from a skill-load record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EvidenceGap {
    /// The runner could not safely read a transcript at all.
    SourceUnavailable,
    /// Some transcript data that could contain a call was malformed or dropped.
    TranscriptDamaged,
    /// The session never reached its terminal result event.
    SessionEndMissing,
    /// A relevant call did not identify the session that made it.
    UnattributedAttempt { call_line: NonZeroUsize },
    /// A relevant call's input could not be interpreted.
    UnreadableAttempt { call_line: NonZeroUsize },
}

/// One tool call attributable to loading a trusted, installed skill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SkillLoadAttempt {
    pub(crate) skill: SkillName,
    pub(crate) method: LoadMethod,
    pub(crate) call_line: NonZeroUsize,
    pub(crate) result: AttemptResult,
}

impl SkillLoadAttempt {
    pub(crate) fn source(&self) -> TranscriptSpan {
        TranscriptSpan {
            call_line: self.call_line,
            result_line: self.result.result_line(),
        }
    }
}

/// How the agent asked to load the skill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LoadMethod {
    SkillTool,
    FileRead,
}

/// What the transcript says happened to the load attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AttemptResult {
    Succeeded { result_line: NonZeroUsize },
    Failed { result_line: NonZeroUsize },
    Unresolved,
}

impl AttemptResult {
    pub(crate) fn result_line(self) -> Option<NonZeroUsize> {
        match self {
            Self::Succeeded { result_line } | Self::Failed { result_line } => Some(result_line),
            Self::Unresolved => None,
        }
    }
}

/// The lines containing a tool call and its attributable result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TranscriptSpan {
    pub(crate) call_line: NonZeroUsize,
    pub(crate) result_line: Option<NonZeroUsize>,
}
