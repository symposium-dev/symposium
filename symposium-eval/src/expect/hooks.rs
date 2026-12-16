//! Pure findings over hook-log observations.
//!
//! A task can ask whether any invocation succeeded, or whether the first matching
//! invocation succeeded. The latter preserves JSONL order: a gap before the first
//! readable match makes the finding unknown, while a later gap cannot change what the
//! first invocation was.

use super::Verdict;
use crate::observe::hook::{Completeness, EvidenceGap, HookLog, HookObservation, HookSource};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HookFinding {
    Succeeded,
    Failed,
    NotObserved,
    Unknown,
}

impl HookFinding {
    pub(crate) fn verdict(self) -> Verdict {
        match self {
            Self::Succeeded => Verdict::Pass,
            Self::Failed | Self::NotObserved => Verdict::Fail,
            Self::Unknown => Verdict::Inconclusive,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FindingSource {
    Observation(HookSource),
    CompleteScan(HookSource),
    EvidenceGap(EvidenceGap),
}

#[must_use = "a hook assessment must contribute to an expectation"]
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct HookAssessment {
    pub(crate) finding: HookFinding,
    pub(crate) sources: Vec<FindingSource>,
}

impl HookAssessment {
    pub(crate) fn verdict(&self) -> Verdict {
        self.finding.verdict()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Counted {
    /// Any successful matching call decides.
    Any,
    /// The first matching call decides.
    First,
}

/// Derives a finding from `log`, with `exit_of` selecting the calls in the claim.
pub(crate) fn assess<T>(
    log: &HookLog<T>,
    counted: Counted,
    exit_of: impl Fn(&T) -> Option<u8>,
) -> HookAssessment {
    match counted {
        Counted::Any => any(log, exit_of),
        Counted::First => first(log, exit_of),
    }
}

/// How many readable observations `wanted` selects.
pub(crate) fn count<T>(log: &HookLog<T>, wanted: impl Fn(&T) -> bool) -> usize {
    log.observations()
        .iter()
        .filter(|observation| wanted(&observation.value))
        .count()
}

fn any<T>(log: &HookLog<T>, exit_of: impl Fn(&T) -> Option<u8>) -> HookAssessment {
    let matching = || {
        log.observations()
            .iter()
            .filter_map(|observation| exit_of(&observation.value).map(|exit| (observation, exit)))
    };
    let succeeded = matching()
        .filter(|(_, exit)| *exit == 0)
        .map(|(observation, _)| observation_source(observation))
        .collect::<Vec<_>>();
    if !succeeded.is_empty() {
        return HookAssessment {
            finding: HookFinding::Succeeded,
            sources: succeeded,
        };
    }

    let gaps = gap_sources(log);
    if !gaps.is_empty() {
        return HookAssessment {
            finding: HookFinding::Unknown,
            sources: gaps,
        };
    }

    let failed = matching()
        .map(|(observation, _)| observation_source(observation))
        .collect::<Vec<_>>();
    if !failed.is_empty() {
        return HookAssessment {
            finding: HookFinding::Failed,
            sources: failed,
        };
    }

    HookAssessment {
        finding: HookFinding::NotObserved,
        sources: vec![complete_source(log)],
    }
}

fn first<T>(log: &HookLog<T>, exit_of: impl Fn(&T) -> Option<u8>) -> HookAssessment {
    let call = log
        .observations()
        .iter()
        .filter_map(|observation| exit_of(&observation.value).map(|exit| (observation, exit)))
        .min_by_key(|(observation, _)| observation.source.position());
    let before = call.map_or(usize::MAX, |(observation, _)| observation.source.position());
    let gaps = log
        .completeness()
        .gaps()
        .filter(|gap| gap.source.position() <= before)
        .cloned()
        .map(FindingSource::EvidenceGap)
        .collect::<Vec<_>>();
    if !gaps.is_empty() {
        return HookAssessment {
            finding: HookFinding::Unknown,
            sources: gaps,
        };
    }
    if let Some((observation, exit)) = call {
        return HookAssessment {
            finding: if exit == 0 {
                HookFinding::Succeeded
            } else {
                HookFinding::Failed
            },
            sources: vec![observation_source(observation)],
        };
    }
    HookAssessment {
        finding: HookFinding::NotObserved,
        sources: vec![complete_source(log)],
    }
}

fn observation_source<T>(observation: &HookObservation<T>) -> FindingSource {
    FindingSource::Observation(observation.source.clone())
}

fn gap_sources<T>(log: &HookLog<T>) -> Vec<FindingSource> {
    log.completeness()
        .gaps()
        .cloned()
        .map(FindingSource::EvidenceGap)
        .collect()
}

fn complete_source<T>(log: &HookLog<T>) -> FindingSource {
    let Completeness::Complete { source } = log.completeness() else {
        unreachable!("an incomplete hook log has at least one gap")
    };
    FindingSource::CompleteScan(source.clone())
}

#[cfg(test)]
mod tests {
    use crate::observe::hook::{GapReason, HookObservation, PluginCall};

    use super::*;

    fn call(hook: &str, exit_code: u8, line: usize) -> HookObservation<PluginCall> {
        HookObservation {
            value: PluginCall {
                hook: hook.to_owned(),
                exit_code,
            },
            source: HookSource::records(line),
        }
    }

    fn gap(line: usize) -> EvidenceGap {
        EvidenceGap {
            source: HookSource::records(line),
            reason: GapReason::Malformed,
        }
    }

    fn log(
        observations: Vec<HookObservation<PluginCall>>,
        gaps: Vec<EvidenceGap>,
    ) -> HookLog<PluginCall> {
        let completeness = if gaps.is_empty() {
            Completeness::Complete {
                source: HookSource::records_root(),
            }
        } else {
            let mut gaps = gaps.into_iter();
            Completeness::Incomplete {
                first: gaps.next().unwrap(),
                additional: gaps.collect(),
            }
        };
        HookLog::new(observations, completeness)
    }

    fn wanted(call: &PluginCall) -> Option<u8> {
        (call.hook == "wanted").then_some(call.exit_code)
    }

    #[test]
    fn any_successful_call_satisfies_the_claim_even_beside_failures_and_gaps() {
        let log = log(
            vec![call("wanted", 1, 1), call("wanted", 0, 3)],
            vec![gap(2)],
        );

        let assessment = assess(&log, Counted::Any, wanted);

        assert_eq!(assessment.finding, HookFinding::Succeeded);
        assert_eq!(
            assessment.sources,
            [FindingSource::Observation(HookSource::records(3))]
        );
    }

    #[test]
    fn any_call_is_unknown_when_a_gap_could_hide_a_success() {
        let log = log(vec![call("wanted", 1, 1)], vec![gap(2), gap(3)]);

        let assessment = assess(&log, Counted::Any, wanted);

        assert_eq!(assessment.finding, HookFinding::Unknown);
        assert_eq!(assessment.sources.len(), 2);
    }

    #[test]
    fn any_call_fails_only_after_a_complete_scan_of_failures() {
        let log = log(vec![call("other", 0, 1), call("wanted", 2, 2)], vec![]);

        let assessment = assess(&log, Counted::Any, wanted);

        assert_eq!(assessment.finding, HookFinding::Failed);
        assert_eq!(
            assessment.sources,
            [FindingSource::Observation(HookSource::records(2))]
        );
    }

    #[test]
    fn no_call_is_absent_only_after_a_complete_scan() {
        let log = log(vec![call("other", 0, 1)], vec![]);

        let assessment = assess(&log, Counted::Any, wanted);

        assert_eq!(assessment.finding, HookFinding::NotObserved);
        assert_eq!(
            assessment.sources,
            [FindingSource::CompleteScan(HookSource::records_root())]
        );
    }

    #[test]
    fn the_first_matching_call_decides_when_every_earlier_line_is_known() {
        let log = log(
            vec![
                call("other", 0, 1),
                call("wanted", 1, 2),
                call("wanted", 0, 4),
            ],
            vec![gap(3)],
        );

        let assessment = assess(&log, Counted::First, wanted);

        assert_eq!(assessment.finding, HookFinding::Failed);
        assert_eq!(
            assessment.sources,
            [FindingSource::Observation(HookSource::records(2))]
        );
    }

    #[test]
    fn a_gap_before_the_first_matching_call_makes_it_unknown() {
        let log = log(vec![call("wanted", 0, 4)], vec![gap(1), gap(3), gap(5)]);

        let assessment = assess(&log, Counted::First, wanted);

        assert_eq!(assessment.finding, HookFinding::Unknown);
        assert_eq!(assessment.sources.len(), 2);
        assert!(assessment.sources.iter().all(|source| {
            matches!(source, FindingSource::EvidenceGap(gap) if gap.source.position() < 4)
        }));
    }

    #[test]
    fn count_uses_the_same_observations_as_the_finding() {
        let log = log(
            vec![
                call("wanted", 1, 1),
                call("other", 0, 2),
                call("wanted", 0, 3),
            ],
            vec![gap(4)],
        );

        assert_eq!(count(&log, |call| call.hook == "wanted"), 2);
    }

    /// Runs the real Symposium hook under real `srt` and follows the same observation
    /// and finding path as a trial.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "needs node, srt, and bubblewrap installed, and builds symposium"]
    fn the_session_start_hook_leaves_an_observation_this_finding_reads() {
        use crate::observe::hook;
        use crate::run::Configuration;
        use crate::run::client::Client;
        use crate::run::stage::{Audience, Tool};
        use crate::run::test_support::{RealSrt, api_key, built_symposium};

        let mut real = RealSrt::new(api_key());
        real.stage(
            "symposium",
            &Tool::Executable(built_symposium()),
            Audience::Symposium,
        );
        let trial = real.trial(1, Configuration::Symposium);
        real.set_up_symposium(&trial, Client::ClaudeCode);
        assert!(!trial.hook_trace().exists(), "a trace before the hook ran");

        let finished = real.run_session_start(&trial);
        let observations = hook::trace(&trial.hook_trace());
        let assessment = assess(&observations, Counted::Any, |call| {
            (call.event == "SessionStart" && call.agent == "claude").then_some(call.exit_code)
        });

        assert!(finished.succeeded(), "{}", finished.stderr.tail());
        assert_eq!(assessment.finding, HookFinding::Succeeded);
    }

    /// Runs the real `Stop` hook, and with it the plugin's hook, under real `srt`.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "needs node, srt, and bubblewrap installed, and builds symposium"]
    fn the_format_on_stop_hook_leaves_an_observation_this_finding_reads() {
        use crate::observe::hook;
        use crate::run::Configuration;
        use crate::run::client::Client;
        use crate::run::stage::{Audience, Tool};
        use crate::run::test_support::{RealSrt, api_key, built_symposium};
        use crate::task::TaskName;

        let mut real = RealSrt::new(api_key());
        real.stage(
            "symposium",
            &Tool::Executable(built_symposium()),
            Audience::Symposium,
        );
        let task = TaskName::new("formatting").unwrap();
        let trial = real.trial_of(&task, 1, Configuration::Symposium);
        real.set_up_symposium(&trial, Client::ClaudeCode);
        assert!(
            !trial.hook_records().exists(),
            "a record before the hook ran"
        );

        let finished = real.run_stop(&trial);
        let observations = hook::records(&trial.hook_records());
        let assessment = assess(&observations, Counted::First, |call| {
            (call.hook == "format-on-stop").then_some(call.exit_code)
        });

        assert!(finished.succeeded(), "{}", finished.stderr.tail());
        assert_eq!(assessment.finding, HookFinding::Succeeded);
    }
}
