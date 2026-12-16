//! Findings derived from observed skill-load attempts.

use std::num::NonZeroUsize;

use crate::observe::skill::{AttemptResult, Completeness, EvidenceGap, SkillLoads, TranscriptSpan};
use crate::task::{SkillExpectations, SkillName};

use super::Verdict;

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

/// One skill-use assertion, derived from retained observations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SkillUse {
    pub(crate) skill: SkillName,
    pub(crate) assertion: UseAssertion,
    pub(crate) finding: SkillLoadFinding,
    pub(crate) sources: Vec<SkillUseSource>,
    pub(crate) verdict: Verdict,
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
    fn decide(self, finding: SkillLoadFinding) -> Verdict {
        match (self, finding) {
            (_, SkillLoadFinding::Unknown) => Verdict::Inconclusive,
            (Self::Used, SkillLoadFinding::Loaded)
            | (Self::NotUsed, SkillLoadFinding::Attempted | SkillLoadFinding::NotObserved) => {
                Verdict::Pass
            }
            (Self::Used, SkillLoadFinding::Attempted | SkillLoadFinding::NotObserved)
            | (Self::NotUsed, SkillLoadFinding::Loaded) => Verdict::Fail,
        }
    }
}

/// Decides the task's `used` and `not_used` claims from retained load observations.
pub(crate) fn skill_use(expected: &SkillExpectations, loads: &SkillLoads) -> Vec<SkillUse> {
    let named = |assertion, skills: &[SkillName]| {
        skills
            .iter()
            .map(|skill| {
                let assessment = assess(loads, skill);
                SkillUse {
                    skill: skill.clone(),
                    assertion,
                    finding: assessment.finding,
                    sources: assessment.sources,
                    verdict: assertion.decide(assessment.finding),
                }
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
        Completeness::Complete { .. } if !failed.is_empty() => Assessment {
            finding: SkillLoadFinding::Attempted,
            sources: failed,
        },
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
        let loads = SkillLoads::new(
            vec![failed(&expected, LoadMethod::SkillTool, 4, 5)],
            Completeness::Complete {
                ending_line: line(8),
            },
        );

        assert_eq!(finding(&loads, &expected), SkillLoadFinding::Attempted);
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

        assert_eq!(
            skill_use(&expected, &loads),
            [
                SkillUse {
                    skill: used,
                    assertion: UseAssertion::Used,
                    finding: SkillLoadFinding::Loaded,
                    sources: vec![SkillUseSource::Attempt(TranscriptSpan {
                        call_line: line(4),
                        result_line: Some(line(5)),
                    })],
                    verdict: Verdict::Pass,
                },
                SkillUse {
                    skill: not_used,
                    assertion: UseAssertion::NotUsed,
                    finding: SkillLoadFinding::NotObserved,
                    sources: vec![SkillUseSource::TranscriptEnd { line: line(8) }],
                    verdict: Verdict::Pass,
                },
            ]
        );
    }

    #[test]
    fn every_finding_has_an_explicit_verdict_for_each_assertion() {
        let cases = [
            (SkillLoadFinding::Loaded, Verdict::Pass, Verdict::Fail),
            (SkillLoadFinding::Attempted, Verdict::Fail, Verdict::Pass),
            (SkillLoadFinding::NotObserved, Verdict::Fail, Verdict::Pass),
            (
                SkillLoadFinding::Unknown,
                Verdict::Inconclusive,
                Verdict::Inconclusive,
            ),
        ];

        for (finding, used, not_used) in cases {
            assert_eq!(UseAssertion::Used.decide(finding), used);
            assert_eq!(UseAssertion::NotUsed.decide(finding), not_used);
        }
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
        assert_eq!(decision.finding, SkillLoadFinding::Loaded);
        assert_eq!(
            decision.sources,
            [SkillUseSource::Attempt(succeeded_source)]
        );
        assert_eq!(decision.verdict, Verdict::Pass);
        assert_eq!(loads.attempts().len(), 2);
        assert_eq!(loads.attempts()[0].source(), failed_source);
    }
}
