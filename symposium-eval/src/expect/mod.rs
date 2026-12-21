//! Deciding a task's `[expected]` assertions from what a trial left (RFD reference,
//! "Expectations"). Migrated claims retain a [`Finding`] and proof; the outcome
//! boundary maps their status to [`Verdict`]. Evidence that cannot decide an assertion
//! is never quietly turned into a pass or a fail.

pub(crate) mod config;
pub(crate) mod crosscheck;
pub(crate) mod decide;
pub(crate) mod file;
mod finding;
pub(crate) mod hooks;
pub(crate) mod installed;
pub(crate) mod log;
pub(crate) mod ownership;
mod skill_use;
pub(crate) mod sync;
pub(crate) mod trace;
pub(crate) use finding::{Finding, FindingStatus, Premise, Proof, RulesetVersion};
#[cfg(test)]
pub(crate) use skill_use::finding;
pub(crate) use skill_use::{
    SkillLoadFinding, SkillUse, SkillUseRule, SkillUseSource, SkillUseStep, UseAssertion, skill_use,
};

#[cfg(test)]
mod test_support;

/// How the evidence decides one assertion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
pub(crate) enum Verdict {
    Pass,
    Fail,
    Inconclusive,
}

impl From<FindingStatus> for Verdict {
    fn from(status: FindingStatus) -> Self {
        match status {
            FindingStatus::Satisfied => Self::Pass,
            FindingStatus::Contradicted => Self::Fail,
            FindingStatus::Unknown => Self::Inconclusive,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finding_statuses_map_to_their_compatibility_verdicts() {
        let cases = [
            (FindingStatus::Satisfied, Verdict::Pass),
            (FindingStatus::Contradicted, Verdict::Fail),
            (FindingStatus::Unknown, Verdict::Inconclusive),
        ];

        for (status, verdict) in cases {
            assert_eq!(Verdict::from(status), verdict);
        }
    }
}
