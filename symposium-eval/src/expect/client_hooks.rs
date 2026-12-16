//! Findings derived from a client's retained hook-run observations.

use crate::observe::client_hook::{ClientHooks, Completeness, HookEvent, HookResult, HookRun};

/// What one client's hook record establishes for an event it promises to report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Finding {
    Succeeded,
    /// A run may be absent only because the record is incomplete.
    Incomplete,
    Absent,
    /// It ran, no run is known to have succeeded, and at least one outcome is unknown.
    Unknown,
    NotSucceeded,
}

/// The finding for one event, with the observations from which it was derived.
#[derive(Debug)]
pub(crate) struct Assessment<'a> {
    pub(crate) finding: Finding,
    runs: Vec<&'a HookRun>,
    complete: bool,
}

impl Assessment<'_> {
    pub(crate) fn run_count(&self) -> usize {
        self.runs.len()
    }

    pub(crate) fn is_complete(&self) -> bool {
        self.complete
    }

    pub(crate) fn results(&self) -> impl Iterator<Item = &HookResult> {
        self.runs.iter().map(|run| &run.result)
    }
}

/// Interprets `hooks` for `event`. `None` means this client does not promise to report
/// the event, so its transcript cannot cross-check another evidence source.
pub(crate) fn assess<'a>(hooks: &'a ClientHooks, event: &HookEvent) -> Option<Assessment<'a>> {
    let ClientHooks::Reported(record) = hooks else {
        return None;
    };
    if !record.observes(event) {
        return None;
    }
    let runs: Vec<_> = record
        .runs()
        .iter()
        .filter(|run| &run.event == event)
        .collect();
    let complete = matches!(record.completeness(), Completeness::Complete { .. });
    let finding = if runs
        .iter()
        .any(|run| matches!(run.result, HookResult::Succeeded { .. }))
    {
        Finding::Succeeded
    } else if !complete {
        Finding::Incomplete
    } else if runs.is_empty() {
        Finding::Absent
    } else if runs
        .iter()
        .any(|run| matches!(run.result, HookResult::Other { .. }))
    {
        Finding::Unknown
    } else {
        Finding::NotSucceeded
    };
    Some(Assessment {
        finding,
        runs,
        complete,
    })
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;

    use super::*;
    use crate::observe::client_hook::{EvidenceGap, HookRuns, TranscriptSpan};

    const OBSERVED: &[HookEvent] = &[HookEvent::Stop];

    fn line(number: usize) -> NonZeroUsize {
        NonZeroUsize::new(number).unwrap()
    }

    fn run(result: HookResult) -> HookRun {
        HookRun {
            event: HookEvent::Stop,
            result,
            source: TranscriptSpan::responded(Some(line(2)), line(3)),
        }
    }

    fn reported(runs: Vec<HookRun>, completeness: Completeness) -> ClientHooks {
        ClientHooks::Reported(HookRuns::new(runs, OBSERVED, completeness))
    }

    fn complete(runs: Vec<HookRun>) -> ClientHooks {
        reported(
            runs,
            Completeness::Complete {
                ending_line: line(4),
            },
        )
    }

    #[test]
    fn the_finding_table_is_explicit() {
        let success = HookResult::Succeeded { exit_code: Some(0) };
        let failure = HookResult::Failed { exit_code: Some(1) };
        let unknown = HookResult::Other {
            outcome: "future".to_owned(),
            exit_code: None,
        };
        let failed_and_unknown = vec![run(failure.clone()), run(unknown.clone())];
        let rows = [
            (complete(vec![run(success)]), Finding::Succeeded),
            (complete(Vec::new()), Finding::Absent),
            (complete(vec![run(failure)]), Finding::NotSucceeded),
            (complete(vec![run(unknown)]), Finding::Unknown),
            (complete(failed_and_unknown), Finding::Unknown),
            (
                reported(
                    Vec::new(),
                    Completeness::incomplete(EvidenceGap::TranscriptDamaged {
                        line: Some(line(2)),
                    }),
                ),
                Finding::Incomplete,
            ),
        ];

        for (hooks, expected) in rows {
            assert_eq!(assess(&hooks, &HookEvent::Stop).unwrap().finding, expected);
        }
    }

    #[test]
    fn a_success_is_kept_even_beside_a_gap() {
        let hooks = reported(
            vec![run(HookResult::Succeeded { exit_code: None })],
            Completeness::incomplete(EvidenceGap::SessionEndMissing),
        );

        assert_eq!(
            assess(&hooks, &HookEvent::Stop).unwrap().finding,
            Finding::Succeeded
        );
    }

    #[test]
    fn unsupported_and_unobserved_events_make_no_finding() {
        assert!(assess(&ClientHooks::Unsupported, &HookEvent::Stop).is_none());
        assert!(assess(&complete(Vec::new()), &HookEvent::SessionStart).is_none());
    }
}
