//! Hook findings and the proof trees derived from hook-log observations.
//!
//! A task can ask whether any invocation succeeded, or whether the first matching
//! invocation succeeded. The latter preserves JSONL order: a gap before the first
//! readable match makes the finding unknown, while a later gap cannot change what the
//! first invocation was.

use super::crosscheck::{Check, Concern, Reason, Source as CrosscheckSource};
use super::{Finding, FindingStatus, Premise, Proof, RulesetVersion};
use crate::observe::hook::{Completeness, EvidenceGap, HookLog, HookObservation, HookSource};

// Bump this when the log-to-finding or cross-check-to-claim rules change meaning.
const RULESET_VERSION: RulesetVersion = RulesetVersion::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HookFinding {
    Succeeded,
    Failed,
    NotObserved,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HookEvidence {
    Observation(HookSource),
    CompleteScan(HookSource),
    EvidenceGap(EvidenceGap),
    Crosscheck(CrosscheckSource),
}

#[must_use = "a hook assessment must contribute to an expectation"]
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct HookAssessment<C> {
    claim: C,
    finding: HookFinding,
    sources: Vec<HookEvidence>,
}

impl<C> HookAssessment<C> {
    #[cfg(test)]
    pub(crate) fn claim(&self) -> &C {
        &self.claim
    }

    pub(crate) fn finding(&self) -> HookFinding {
        self.finding
    }

    #[cfg(test)]
    pub(crate) fn from_parts(claim: C, finding: HookFinding, sources: Vec<HookEvidence>) -> Self {
        Self {
            claim,
            finding,
            sources,
        }
    }
}

/// The rule that turns a hook-log finding and its cross-checks into the claim status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HookRule {
    SuccessfulCallSatisfiesHook,
    FailedCallContradictsHook,
    CompleteScanContradictsHook,
    HookEvidenceIncomplete,
    EvidenceContested,
}

/// One derivation step in the proof that an expected hook succeeded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HookStep {
    Rule(HookRule),
    LogFinding(HookFinding),
    /// Why an observation outside the hook log weakens that log's evidence.
    EvidenceIntegrity(Reason),
}

/// The claim that one expected hook invocation succeeded, with its derivation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HookSucceeded<C> {
    finding: Finding<C, HookStep, HookEvidence>,
}

impl<C> HookSucceeded<C> {
    pub(crate) fn claim(&self) -> &C {
        self.finding.claim()
    }

    pub(crate) fn status(&self) -> FindingStatus {
        self.finding.status()
    }

    pub(crate) fn ruleset_version(&self) -> u32 {
        self.finding.ruleset().get()
    }

    pub(crate) fn proof(&self) -> &Proof<HookStep, HookEvidence> {
        self.finding.proof()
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
pub(crate) fn assess<T, C>(
    log: &HookLog<T>,
    claim: C,
    counted: Counted,
    exit_of: impl Fn(&T) -> Option<u8>,
) -> HookAssessment<C> {
    let (finding, sources) = match counted {
        Counted::Any => any(log, exit_of),
        Counted::First => first(log, exit_of),
    };
    HookAssessment {
        claim,
        finding,
        sources,
    }
}

/// How many readable observations `wanted` selects.
pub(crate) fn count<T>(log: &HookLog<T>, wanted: impl Fn(&T) -> bool) -> usize {
    log.observations()
        .iter()
        .filter(|observation| wanted(&observation.value))
        .count()
}

/// Decides that an expected hook succeeded from its log assessment and every check
/// made against observations outside that log.
pub(crate) fn decide<C>(assessment: HookAssessment<C>, checks: Vec<Check>) -> HookSucceeded<C> {
    let HookAssessment {
        claim,
        finding,
        sources,
    } = assessment;
    let finding_status = match finding {
        HookFinding::Succeeded | HookFinding::Failed | HookFinding::NotObserved => {
            FindingStatus::Satisfied
        }
        HookFinding::Unknown => FindingStatus::Unknown,
    };
    let log_finding = Proof::derived(
        HookStep::LogFinding(finding),
        finding_status,
        sources.into_iter().map(Premise::evidence).collect(),
    );
    let (rule, status) = if checks.is_empty() {
        match finding {
            HookFinding::Succeeded => (
                HookRule::SuccessfulCallSatisfiesHook,
                FindingStatus::Satisfied,
            ),
            HookFinding::Failed => (
                HookRule::FailedCallContradictsHook,
                FindingStatus::Contradicted,
            ),
            HookFinding::NotObserved => (
                HookRule::CompleteScanContradictsHook,
                FindingStatus::Contradicted,
            ),
            HookFinding::Unknown => (HookRule::HookEvidenceIncomplete, FindingStatus::Unknown),
        }
    } else {
        (HookRule::EvidenceContested, FindingStatus::Unknown)
    };
    let mut premises = Vec::with_capacity(1 + checks.len());
    premises.push(Premise::derived(log_finding));
    premises.extend(checks.into_iter().map(integrity_proof));
    let proof = Proof::derived(HookStep::Rule(rule), status, premises);
    HookSucceeded {
        finding: Finding::new(claim, RULESET_VERSION, proof),
    }
}

fn integrity_proof(check: Check) -> Premise<HookStep, HookEvidence> {
    let (concern, source) = check.into_parts();
    let (status, reason) = match concern {
        Concern::Contradiction(reason) => (FindingStatus::Contradicted, reason),
        Concern::Uncertainty(reason) => (FindingStatus::Unknown, reason),
    };
    Premise::derived(Proof::derived(
        HookStep::EvidenceIntegrity(reason),
        status,
        vec![Premise::evidence(HookEvidence::Crosscheck(source))],
    ))
}

fn any<T>(
    log: &HookLog<T>,
    exit_of: impl Fn(&T) -> Option<u8>,
) -> (HookFinding, Vec<HookEvidence>) {
    let mut succeeded = Vec::new();
    let mut failed = Vec::new();
    for observation in log.observations() {
        match exit_of(&observation.value) {
            Some(0) => succeeded.push(observation_source(observation)),
            Some(_) => failed.push(observation_source(observation)),
            None => {}
        }
    }
    if !succeeded.is_empty() {
        return (HookFinding::Succeeded, succeeded);
    }

    let gaps = gap_sources(log);
    if !gaps.is_empty() {
        return (HookFinding::Unknown, gaps);
    }

    if !failed.is_empty() {
        return (HookFinding::Failed, failed);
    }

    (HookFinding::NotObserved, vec![complete_source(log)])
}

fn first<T>(
    log: &HookLog<T>,
    exit_of: impl Fn(&T) -> Option<u8>,
) -> (HookFinding, Vec<HookEvidence>) {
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
        .map(HookEvidence::EvidenceGap)
        .collect::<Vec<_>>();
    if !gaps.is_empty() {
        return (HookFinding::Unknown, gaps);
    }
    if let Some((observation, exit)) = call {
        return (
            if exit == 0 {
                HookFinding::Succeeded
            } else {
                HookFinding::Failed
            },
            vec![observation_source(observation)],
        );
    }
    (HookFinding::NotObserved, vec![complete_source(log)])
}

fn observation_source<T>(observation: &HookObservation<T>) -> HookEvidence {
    HookEvidence::Observation(observation.source.clone())
}

fn gap_sources<T>(log: &HookLog<T>) -> Vec<HookEvidence> {
    log.completeness()
        .gaps()
        .cloned()
        .map(HookEvidence::EvidenceGap)
        .collect()
}

fn complete_source<T>(log: &HookLog<T>) -> HookEvidence {
    let Completeness::Complete { source } = log.completeness() else {
        unreachable!("an incomplete hook log has at least one gap")
    };
    HookEvidence::CompleteScan(source.clone())
}

#[cfg(test)]
mod tests {
    use crate::expect::crosscheck::{Reason, Source as CrosscheckSource};
    use crate::observe::client_hook::HookEvent;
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

        let assessment = assess(&log, "wanted", Counted::Any, wanted);

        assert_eq!(assessment.finding, HookFinding::Succeeded);
        assert_eq!(assessment.claim(), &"wanted");
        assert_eq!(
            assessment.sources,
            [HookEvidence::Observation(HookSource::records(3))]
        );
    }

    #[test]
    fn any_call_is_unknown_when_a_gap_could_hide_a_success() {
        let log = log(vec![call("wanted", 1, 1)], vec![gap(2), gap(3)]);

        let assessment = assess(&log, "wanted", Counted::Any, wanted);

        assert_eq!(assessment.finding, HookFinding::Unknown);
        assert_eq!(assessment.sources.len(), 2);
    }

    #[test]
    fn any_call_fails_only_after_a_complete_scan_of_failures() {
        let log = log(vec![call("other", 0, 1), call("wanted", 2, 2)], vec![]);

        let assessment = assess(&log, "wanted", Counted::Any, wanted);

        assert_eq!(assessment.finding, HookFinding::Failed);
        assert_eq!(
            assessment.sources,
            [HookEvidence::Observation(HookSource::records(2))]
        );
    }

    #[test]
    fn no_call_is_absent_only_after_a_complete_scan() {
        let log = log(vec![call("other", 0, 1)], vec![]);

        let assessment = assess(&log, "wanted", Counted::Any, wanted);

        assert_eq!(assessment.finding, HookFinding::NotObserved);
        assert_eq!(
            assessment.sources,
            [HookEvidence::CompleteScan(HookSource::records_root())]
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

        let assessment = assess(&log, "wanted", Counted::First, wanted);

        assert_eq!(assessment.finding, HookFinding::Failed);
        assert_eq!(
            assessment.sources,
            [HookEvidence::Observation(HookSource::records(2))]
        );
    }

    #[test]
    fn a_gap_before_the_first_matching_call_makes_it_unknown() {
        let log = log(vec![call("wanted", 0, 4)], vec![gap(1), gap(3), gap(5)]);

        let assessment = assess(&log, "wanted", Counted::First, wanted);

        assert_eq!(assessment.finding, HookFinding::Unknown);
        assert_eq!(assessment.sources.len(), 2);
        assert!(assessment.sources.iter().all(|source| {
            matches!(source, HookEvidence::EvidenceGap(gap) if gap.source.position() < 4)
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

    fn assessment(finding: HookFinding) -> HookAssessment<&'static str> {
        let sources = match finding {
            HookFinding::Succeeded | HookFinding::Failed => {
                vec![HookEvidence::Observation(HookSource::records(1))]
            }
            HookFinding::NotObserved => {
                vec![HookEvidence::CompleteScan(HookSource::records_root())]
            }
            HookFinding::Unknown => vec![HookEvidence::EvidenceGap(gap(1))],
        };
        HookAssessment::from_parts("wanted", finding, sources)
    }

    #[test]
    fn every_log_finding_has_an_explicit_rule_and_status() {
        let cases = [
            (
                HookFinding::Succeeded,
                HookRule::SuccessfulCallSatisfiesHook,
                FindingStatus::Satisfied,
                FindingStatus::Satisfied,
            ),
            (
                HookFinding::Failed,
                HookRule::FailedCallContradictsHook,
                FindingStatus::Contradicted,
                FindingStatus::Satisfied,
            ),
            (
                HookFinding::NotObserved,
                HookRule::CompleteScanContradictsHook,
                FindingStatus::Contradicted,
                FindingStatus::Satisfied,
            ),
            (
                HookFinding::Unknown,
                HookRule::HookEvidenceIncomplete,
                FindingStatus::Unknown,
                FindingStatus::Unknown,
            ),
        ];

        for (log_finding, rule, status, log_status) in cases {
            let assessment = assessment(log_finding);
            let sources = assessment.sources.clone();

            let succeeded = decide(assessment, Vec::new());
            let log = Proof::derived(
                HookStep::LogFinding(log_finding),
                log_status,
                sources.into_iter().map(Premise::evidence).collect(),
            );
            let expected =
                Proof::derived(HookStep::Rule(rule), status, vec![Premise::derived(log)]);

            assert_eq!(succeeded.status(), status);
            assert_eq!(succeeded.claim(), &"wanted");
            assert_eq!(succeeded.ruleset_version(), 1);
            assert_eq!(succeeded.proof(), &expected);
        }
    }

    #[test]
    fn an_integrity_check_is_a_sourced_premise_and_leaves_the_claim_unknown() {
        let event = HookEvent::Stop;
        let reason = Reason::HookAbsent {
            event: event.clone(),
        };
        let source = CrosscheckSource::HookRecord {
            event,
            results: Vec::new(),
            complete: true,
        };
        let succeeded = decide(
            assessment(HookFinding::Succeeded),
            vec![Check::from_parts(
                Concern::Contradiction(reason.clone()),
                source.clone(),
            )],
        );

        assert_eq!(succeeded.status(), FindingStatus::Unknown);
        assert_eq!(
            succeeded.proof().step(),
            &HookStep::Rule(HookRule::EvidenceContested)
        );
        let Premise::Derived(integrity) = &succeeded.proof().premises()[1] else {
            panic!("the outside check must remain a derived integrity step")
        };
        assert_eq!(integrity.step(), &HookStep::EvidenceIntegrity(reason));
        assert_eq!(integrity.status(), FindingStatus::Contradicted);
        assert_eq!(
            integrity.premises(),
            [Premise::evidence(HookEvidence::Crosscheck(source))]
        );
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
        let assessment = assess(&observations, "SessionStart", Counted::Any, |call| {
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
        let assessment = assess(&observations, "format-on-stop", Counted::First, |call| {
            (call.hook == "format-on-stop").then_some(call.exit_code)
        });

        assert!(finished.succeeded(), "{}", finished.stderr.tail());
        assert_eq!(assessment.finding, HookFinding::Succeeded);
    }
}
