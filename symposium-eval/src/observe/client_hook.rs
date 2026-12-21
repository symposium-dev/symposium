//! Hook runs reported by a client's retained transcript.

use std::num::NonZeroUsize;

pub(crate) type Completeness = super::transcript::Completeness<EvidenceGap>;

/// What a client transcript can say about hook runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ClientHooks {
    Reported(HookRuns),
    /// This client does not report hook runs in its retained output.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "a client that reports no hooks comes with Codex")
    )]
    Unsupported,
}

/// Every retained hook run and whether absence is meaningful.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HookRuns {
    runs: Vec<HookRun>,
    /// Events for which the adapter promises to report every run.
    observed: &'static [HookEvent],
    completeness: Completeness,
}

impl HookRuns {
    pub(crate) fn new(
        runs: Vec<HookRun>,
        observed: &'static [HookEvent],
        completeness: Completeness,
    ) -> Self {
        Self {
            runs,
            observed,
            completeness,
        }
    }

    /// No runs, from a transcript that could not be read.
    pub(crate) fn unread(observed: &'static [HookEvent]) -> Self {
        Self::new(
            Vec::new(),
            observed,
            Completeness::incomplete(EvidenceGap::SourceUnavailable),
        )
    }

    pub(crate) fn runs(&self) -> &[HookRun] {
        &self.runs
    }

    pub(crate) fn observed(&self) -> &'static [HookEvent] {
        self.observed
    }

    /// Whether every run of `event` would be reported.
    pub(crate) fn observes(&self, event: &HookEvent) -> bool {
        self.observed.contains(event)
    }

    pub(crate) fn completeness(&self) -> &Completeness {
        &self.completeness
    }
}

/// Why the hook record cannot establish that an event did not run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EvidenceGap {
    /// The runner could not safely read a transcript at all.
    SourceUnavailable,
    /// A transcript line that could hide a hook event was malformed or dropped.
    TranscriptDamaged { line: Option<NonZeroUsize> },
    /// An event belonged to another session or client.
    ProvenanceMismatch { line: Option<NonZeroUsize> },
    /// The session never reached its terminal result event.
    SessionEndMissing,
    /// A hook event did not identify the session that emitted it.
    UnattributedRun { line: NonZeroUsize },
    /// A response identified the run's event and outcome, but not the start it answered.
    UnpairedResponse { line: NonZeroUsize },
    /// A hook event could not be interpreted.
    UnreadableRun { line: NonZeroUsize },
    /// The adapter's bounded observation record could not retain another item.
    ObservationLimit { line: Option<NonZeroUsize> },
}

/// One hook run reported by the client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HookRun {
    pub(crate) event: HookEvent,
    pub(crate) result: HookResult,
    pub(crate) source: TranscriptSpan,
}

/// The transcript lines that establish one hook run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TranscriptSpan {
    started_line: Option<NonZeroUsize>,
    response_line: Option<NonZeroUsize>,
}

impl TranscriptSpan {
    pub(crate) fn responded(
        started_line: Option<NonZeroUsize>,
        response_line: NonZeroUsize,
    ) -> Self {
        Self {
            started_line,
            response_line: Some(response_line),
        }
    }

    pub(crate) fn unanswered(started_line: NonZeroUsize) -> Self {
        Self {
            started_line: Some(started_line),
            response_line: None,
        }
    }

    pub(crate) fn started_line(self) -> Option<NonZeroUsize> {
        self.started_line
    }

    pub(crate) fn response_line(self) -> Option<NonZeroUsize> {
        self.response_line
    }

    pub(crate) fn first_line(self) -> NonZeroUsize {
        self.started_line
            .or(self.response_line)
            .expect("constructors always give a hook run a source line")
    }
}

/// A hook event, by Symposium's names, which clients share.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HookEvent {
    SessionStart,
    Stop,
    /// Kept for diagnosis; no adapter promises to report these.
    Other(String),
}

impl HookEvent {
    pub(crate) fn named(name: &str) -> Self {
        match name {
            "SessionStart" => Self::SessionStart,
            "Stop" => Self::Stop,
            other => Self::Other(other.to_owned()),
        }
    }

    pub(crate) fn name(&self) -> &str {
        match self {
            Self::SessionStart => "SessionStart",
            Self::Stop => "Stop",
            Self::Other(name) => name,
        }
    }
}

/// How one hook run ended, as its client reported it. Exit codes are detail: the
/// client's outcome decides, and a missing code is never taken for zero.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HookResult {
    Succeeded {
        exit_code: Option<i32>,
    },
    Failed {
        exit_code: Option<i32>,
    },
    Cancelled {
        exit_code: Option<i32>,
    },
    /// It started, and the transcript ended without its response.
    NoResponse,
    /// An outcome the adapter does not know, which decides nothing.
    Other {
        outcome: String,
        exit_code: Option<i32>,
    },
}

impl HookResult {
    pub(crate) fn reported(outcome: &str, exit_code: Option<i32>) -> Self {
        match outcome {
            "success" => Self::Succeeded { exit_code },
            "error" => Self::Failed { exit_code },
            "cancelled" => Self::Cancelled { exit_code },
            other => Self::Other {
                outcome: other.to_owned(),
                exit_code,
            },
        }
    }
}
