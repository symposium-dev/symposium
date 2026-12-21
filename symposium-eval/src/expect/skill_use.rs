//! Findings derived from observed skill-load attempts.

use std::num::NonZeroUsize;

use crate::observe::skill::{AttemptResult, Completeness, EvidenceGap, SkillLoads, TranscriptSpan};
use crate::task::{SkillExpectations, SkillName};

use super::{Finding, FindingStatus, Premise, Proof, RulesetVersion};

// Bump this when the evidence-to-finding or finding-to-claim rules change meaning.
const RULESET_VERSION: RulesetVersion = RulesetVersion::new(1);

/// What the retained transcript evidence establishes about loading one skill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SkillLoadFinding {
    Loaded,
    Attempted,
    NotObserved,
    Unknown,
}

/// Which of the two use assertions a skill is under.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UseAssertion {
    Used,
    NotUsed,
}

/// One skill-use claim and the proof derived from retained observations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SkillUse {
    finding: Finding<SkillUseClaim, SkillUseStep, SkillUseSource>,
}

/// The statement being tested about one skill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SkillUseClaim {
    skill: SkillName,
    assertion: UseAssertion,
}

/// The rule that turns an inferred load finding into a claim status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SkillUseRule {
    SuccessfulLoadSatisfiesUse,
    SuccessfulLoadContradictsNonUse,
    NoSuccessfulLoadContradictsUse,
    NoSuccessfulLoadSatisfiesNonUse,
    LoadNotSettled,
}

/// One derivation step in the proof of a skill-use claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SkillUseStep {
    Rule(SkillUseRule),
    LoadFinding(SkillLoadFinding),
}

/// The transcript fact that directly supports a skill-use finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SkillUseSource {
    Attempt(TranscriptSpan),
    TranscriptEnd { line: NonZeroUsize },
    EvidenceGap(EvidenceGap),
}

struct Assessment {
    finding: SkillLoadFinding,
    sources: Vec<SkillUseSource>,
}

impl UseAssertion {
    fn decide(self, finding: SkillLoadFinding) -> (SkillUseRule, FindingStatus) {
        match (self, finding) {
            (_, SkillLoadFinding::Unknown) => {
                (SkillUseRule::LoadNotSettled, FindingStatus::Unknown)
            }
            (Self::Used, SkillLoadFinding::Loaded) => (
                SkillUseRule::SuccessfulLoadSatisfiesUse,
                FindingStatus::Satisfied,
            ),
            (Self::NotUsed, SkillLoadFinding::Loaded) => (
                SkillUseRule::SuccessfulLoadContradictsNonUse,
                FindingStatus::Contradicted,
            ),
            (Self::Used, SkillLoadFinding::Attempted | SkillLoadFinding::NotObserved) => (
                SkillUseRule::NoSuccessfulLoadContradictsUse,
                FindingStatus::Contradicted,
            ),
            (Self::NotUsed, SkillLoadFinding::Attempted | SkillLoadFinding::NotObserved) => (
                SkillUseRule::NoSuccessfulLoadSatisfiesNonUse,
                FindingStatus::Satisfied,
            ),
        }
    }
}

impl SkillUse {
    fn new(skill: SkillName, assertion: UseAssertion, assessment: Assessment) -> Self {
        let (rule, status) = assertion.decide(assessment.finding);
        let load_status = match assessment.finding {
            SkillLoadFinding::Unknown => FindingStatus::Unknown,
            SkillLoadFinding::Loaded
            | SkillLoadFinding::Attempted
            | SkillLoadFinding::NotObserved => FindingStatus::Satisfied,
        };
        let evidence = assessment
            .sources
            .into_iter()
            .map(Premise::evidence)
            .collect();
        let load = Proof::derived(
            SkillUseStep::LoadFinding(assessment.finding),
            load_status,
            evidence,
        );
        let proof = Proof::derived(
            SkillUseStep::Rule(rule),
            status,
            vec![Premise::derived(load)],
        );
        Self {
            finding: Finding::new(SkillUseClaim { skill, assertion }, RULESET_VERSION, proof),
        }
    }

    pub(crate) fn skill(&self) -> &SkillName {
        &self.finding.claim().skill
    }

    pub(crate) fn assertion(&self) -> UseAssertion {
        self.finding.claim().assertion
    }

    pub(crate) fn status(&self) -> FindingStatus {
        self.finding.status()
    }

    pub(crate) fn ruleset_version(&self) -> u32 {
        self.finding.ruleset().get()
    }

    pub(crate) fn proof(&self) -> &Proof<SkillUseStep, SkillUseSource> {
        self.finding.proof()
    }
}

/// Decides the task's `used` and `not_used` claims from retained load observations.
pub(crate) fn skill_use(expected: &SkillExpectations, loads: &SkillLoads) -> Vec<SkillUse> {
    let named = |assertion, skills: &[SkillName]| {
        skills
            .iter()
            .map(|skill| {
                let assessment = assess(loads, skill);
                SkillUse::new(skill.clone(), assertion, assessment)
            })
            .collect::<Vec<_>>()
    };
    let mut decided = named(UseAssertion::Used, expected.used());
    decided.extend(named(UseAssertion::NotUsed, expected.not_used()));
    decided
}

#[cfg(test)]
pub(crate) fn finding(loads: &SkillLoads, skill: &SkillName) -> SkillLoadFinding {
    assess(loads, skill).finding
}

fn assess(loads: &SkillLoads, skill: &SkillName) -> Assessment {
    let mut succeeded = Vec::new();
    let mut failed = Vec::new();
    let mut unresolved = Vec::new();
    for attempt in loads
        .attempts()
        .iter()
        .filter(|attempt| attempt.skill == *skill)
    {
        match attempt.result {
            AttemptResult::Succeeded { .. } => {
                succeeded.push(SkillUseSource::Attempt(attempt.source()))
            }
            AttemptResult::Failed { .. } => failed.push(SkillUseSource::Attempt(attempt.source())),
            AttemptResult::Unresolved => unresolved.push(SkillUseSource::Attempt(attempt.source())),
        }
    }
    if !succeeded.is_empty() {
        return Assessment {
            finding: SkillLoadFinding::Loaded,
            sources: succeeded,
        };
    }
    match loads.completeness() {
        completeness @ Completeness::Incomplete { .. } => {
            unresolved.extend(completeness.gaps().map(SkillUseSource::EvidenceGap));
            Assessment {
                finding: SkillLoadFinding::Unknown,
                sources: unresolved,
            }
        }
        Completeness::Complete { .. } if !unresolved.is_empty() => Assessment {
            finding: SkillLoadFinding::Unknown,
            sources: unresolved,
        },
        Completeness::Complete { ending_line } if !failed.is_empty() => {
            failed.push(SkillUseSource::TranscriptEnd { line: *ending_line });
            Assessment {
                finding: SkillLoadFinding::Attempted,
                sources: failed,
            }
        }
        Completeness::Complete { ending_line } => Assessment {
            finding: SkillLoadFinding::NotObserved,
            sources: vec![SkillUseSource::TranscriptEnd { line: *ending_line }],
        },
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;

    use super::*;
    use crate::observe::skill::{
        AttemptResult, Completeness, LoadMethod, SkillLoadAttempt, TranscriptSpan,
    };

    fn line(number: usize) -> NonZeroUsize {
        NonZeroUsize::new(number).unwrap()
    }

    fn skill(name: &str) -> SkillName {
        SkillName::new(name).unwrap()
    }

    fn expected_proof(
        rule: SkillUseRule,
        status: FindingStatus,
        finding: SkillLoadFinding,
        load_status: FindingStatus,
        sources: impl IntoIterator<Item = SkillUseSource>,
    ) -> Proof<SkillUseStep, SkillUseSource> {
        let load = Proof::derived(
            SkillUseStep::LoadFinding(finding),
            load_status,
            sources.into_iter().map(Premise::evidence).collect(),
        );
        Proof::derived(
            SkillUseStep::Rule(rule),
            status,
            vec![Premise::derived(load)],
        )
    }

    fn succeeded(
        skill: &SkillName,
        method: LoadMethod,
        call: usize,
        result: usize,
    ) -> SkillLoadAttempt {
        SkillLoadAttempt {
            skill: skill.clone(),
            method,
            call_line: line(call),
            result: AttemptResult::Succeeded {
                result_line: line(result),
            },
        }
    }

    fn failed(
        skill: &SkillName,
        method: LoadMethod,
        call: usize,
        result: usize,
    ) -> SkillLoadAttempt {
        SkillLoadAttempt {
            skill: skill.clone(),
            method,
            call_line: line(call),
            result: AttemptResult::Failed {
                result_line: line(result),
            },
        }
    }

    fn unresolved(skill: &SkillName, method: LoadMethod, call: usize) -> SkillLoadAttempt {
        SkillLoadAttempt {
            skill: skill.clone(),
            method,
            call_line: line(call),
            result: AttemptResult::Unresolved,
        }
    }

    #[test]
    fn a_successful_attempt_establishes_that_the_skill_loaded() {
        let expected = skill("rust-formatting");
        let loads = SkillLoads::new(
            vec![succeeded(&expected, LoadMethod::SkillTool, 4, 5)],
            Completeness::Complete {
                ending_line: line(8),
            },
        );

        assert_eq!(finding(&loads, &expected), SkillLoadFinding::Loaded);
        assert_eq!(loads.attempts().len(), 1);
    }

    #[test]
    fn a_complete_record_without_an_attempt_establishes_absence() {
        let expected = skill("rust-formatting");
        let loads = SkillLoads::new(
            Vec::new(),
            Completeness::Complete {
                ending_line: line(8),
            },
        );

        assert_eq!(finding(&loads, &expected), SkillLoadFinding::NotObserved);
    }

    #[test]
    fn a_failed_attempt_in_a_complete_record_establishes_an_attempt() {
        let expected = skill("rust-formatting");
        let failed_attempt = failed(&expected, LoadMethod::SkillTool, 4, 5);
        let loads = SkillLoads::new(
            vec![failed_attempt],
            Completeness::Complete {
                ending_line: line(8),
            },
        );

        let assessment = assess(&loads, &expected);
        assert_eq!(assessment.finding, SkillLoadFinding::Attempted);
        assert_eq!(
            assessment.sources,
            [
                SkillUseSource::Attempt(TranscriptSpan {
                    call_line: line(4),
                    result_line: Some(line(5)),
                }),
                SkillUseSource::TranscriptEnd { line: line(8) },
            ]
        );
    }

    #[test]
    fn a_failed_attempt_does_not_establish_non_use_when_the_record_is_incomplete() {
        let expected = skill("rust-formatting");
        let loads = SkillLoads::new(
            vec![failed(&expected, LoadMethod::SkillTool, 4, 5)],
            Completeness::incomplete(EvidenceGap::TranscriptDamaged),
        );

        let assessment = assess(&loads, &expected);
        assert_eq!(assessment.finding, SkillLoadFinding::Unknown);
        assert_eq!(
            assessment.sources,
            [SkillUseSource::EvidenceGap(EvidenceGap::TranscriptDamaged)]
        );
    }

    #[test]
    fn an_attempt_without_an_attributable_result_is_unknown() {
        let expected = skill("rust-formatting");
        let loads = SkillLoads::new(
            vec![unresolved(&expected, LoadMethod::FileRead, 4)],
            Completeness::Complete {
                ending_line: line(8),
            },
        );

        let assessment = assess(&loads, &expected);
        assert_eq!(assessment.finding, SkillLoadFinding::Unknown);
        assert_eq!(
            assessment.sources,
            [SkillUseSource::Attempt(TranscriptSpan {
                call_line: line(4),
                result_line: None,
            })]
        );
    }

    #[test]
    fn assertions_are_decided_from_the_finding() {
        let used = skill("rust-formatting");
        let not_used = skill("other-skill");
        let expected = SkillExpectations::using(vec![used.clone()], vec![not_used.clone()]);
        let loads = SkillLoads::new(
            vec![succeeded(&used, LoadMethod::SkillTool, 4, 5)],
            Completeness::Complete {
                ending_line: line(8),
            },
        );

        let decisions = skill_use(&expected, &loads);
        let [used_decision, not_used_decision] = decisions.as_slice() else {
            panic!("expected the two skill-use decisions")
        };
        assert_eq!(used_decision.skill(), &used);
        assert_eq!(used_decision.assertion(), UseAssertion::Used);
        assert_eq!(
            used_decision.proof(),
            &expected_proof(
                SkillUseRule::SuccessfulLoadSatisfiesUse,
                FindingStatus::Satisfied,
                SkillLoadFinding::Loaded,
                FindingStatus::Satisfied,
                [SkillUseSource::Attempt(TranscriptSpan {
                    call_line: line(4),
                    result_line: Some(line(5)),
                })],
            )
        );
        assert_eq!(used_decision.status(), FindingStatus::Satisfied);

        assert_eq!(not_used_decision.skill(), &not_used);
        assert_eq!(not_used_decision.assertion(), UseAssertion::NotUsed);
        assert_eq!(
            not_used_decision.proof(),
            &expected_proof(
                SkillUseRule::NoSuccessfulLoadSatisfiesNonUse,
                FindingStatus::Satisfied,
                SkillLoadFinding::NotObserved,
                FindingStatus::Satisfied,
                [SkillUseSource::TranscriptEnd { line: line(8) }],
            )
        );
        assert_eq!(not_used_decision.status(), FindingStatus::Satisfied);
    }

    #[test]
    fn every_finding_has_an_explicit_rule_and_status_for_each_assertion() {
        let cases = [
            (
                SkillLoadFinding::Loaded,
                (
                    SkillUseRule::SuccessfulLoadSatisfiesUse,
                    FindingStatus::Satisfied,
                ),
                (
                    SkillUseRule::SuccessfulLoadContradictsNonUse,
                    FindingStatus::Contradicted,
                ),
            ),
            (
                SkillLoadFinding::Attempted,
                (
                    SkillUseRule::NoSuccessfulLoadContradictsUse,
                    FindingStatus::Contradicted,
                ),
                (
                    SkillUseRule::NoSuccessfulLoadSatisfiesNonUse,
                    FindingStatus::Satisfied,
                ),
            ),
            (
                SkillLoadFinding::NotObserved,
                (
                    SkillUseRule::NoSuccessfulLoadContradictsUse,
                    FindingStatus::Contradicted,
                ),
                (
                    SkillUseRule::NoSuccessfulLoadSatisfiesNonUse,
                    FindingStatus::Satisfied,
                ),
            ),
            (
                SkillLoadFinding::Unknown,
                (SkillUseRule::LoadNotSettled, FindingStatus::Unknown),
                (SkillUseRule::LoadNotSettled, FindingStatus::Unknown),
            ),
        ];

        for (finding, used, not_used) in cases {
            assert_eq!(UseAssertion::Used.decide(finding), used);
            assert_eq!(UseAssertion::NotUsed.decide(finding), not_used);
        }
    }

    #[test]
    fn a_contradicted_claim_keeps_the_established_fact_that_contradicts_it() {
        let unexpected = skill("rust-formatting");
        let expected = SkillExpectations::using(Vec::new(), vec![unexpected.clone()]);
        let loads = SkillLoads::new(
            vec![succeeded(&unexpected, LoadMethod::SkillTool, 4, 5)],
            Completeness::Complete {
                ending_line: line(8),
            },
        );

        let decisions = skill_use(&expected, &loads);
        let [decision] = decisions.as_slice() else {
            panic!("expected one skill-use decision")
        };

        assert_eq!(decision.status(), FindingStatus::Contradicted);
        assert_eq!(
            decision.proof(),
            &expected_proof(
                SkillUseRule::SuccessfulLoadContradictsNonUse,
                FindingStatus::Contradicted,
                SkillLoadFinding::Loaded,
                FindingStatus::Satisfied,
                [SkillUseSource::Attempt(TranscriptSpan {
                    call_line: line(4),
                    result_line: Some(line(5)),
                })],
            )
        );
    }

    #[test]
    fn an_evidence_gap_leaves_each_step_that_depends_on_it_unknown() {
        let expected_skill = skill("rust-formatting");
        let expected = SkillExpectations::using(vec![expected_skill], Vec::new());
        let loads = SkillLoads::new(
            Vec::new(),
            Completeness::incomplete(EvidenceGap::TranscriptDamaged),
        );

        let decisions = skill_use(&expected, &loads);
        let [decision] = decisions.as_slice() else {
            panic!("expected one skill-use decision")
        };

        assert_eq!(decision.status(), FindingStatus::Unknown);
        assert_eq!(
            decision.proof(),
            &expected_proof(
                SkillUseRule::LoadNotSettled,
                FindingStatus::Unknown,
                SkillLoadFinding::Unknown,
                FindingStatus::Unknown,
                [SkillUseSource::EvidenceGap(EvidenceGap::TranscriptDamaged)],
            )
        );
    }

    #[test]
    fn a_successful_attempt_is_decisive_after_an_earlier_failure() {
        let expected = skill("rust-formatting");
        let failed_source = TranscriptSpan {
            call_line: line(4),
            result_line: Some(line(5)),
        };
        let succeeded_source = TranscriptSpan {
            call_line: line(6),
            result_line: Some(line(7)),
        };
        let loads = SkillLoads::new(
            vec![
                failed(&expected, LoadMethod::SkillTool, 4, 5),
                succeeded(&expected, LoadMethod::FileRead, 6, 7),
            ],
            Completeness::incomplete(EvidenceGap::TranscriptDamaged),
        );
        let expectations = SkillExpectations::using(vec![expected], Vec::new());

        let decisions = skill_use(&expectations, &loads);
        let [decision] = decisions.as_slice() else {
            panic!("expected one skill-use decision");
        };
        assert_eq!(
            decision.proof(),
            &expected_proof(
                SkillUseRule::SuccessfulLoadSatisfiesUse,
                FindingStatus::Satisfied,
                SkillLoadFinding::Loaded,
                FindingStatus::Satisfied,
                [SkillUseSource::Attempt(succeeded_source)],
            )
        );
        assert_eq!(decision.status(), FindingStatus::Satisfied);
        assert_eq!(loads.attempts().len(), 2);
        assert_eq!(loads.attempts()[0].source(), failed_source);
    }
}
