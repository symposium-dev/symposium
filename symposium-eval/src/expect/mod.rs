//! Deciding a task's `[expected]` assertions from what a trial left (RFD reference,
//! "Expectations"). Evidence that cannot decide an assertion makes it
//! [`Verdict::Inconclusive`], never quietly a pass or a fail.

pub(crate) mod config;
pub(crate) mod crosscheck;
pub(crate) mod decide;
pub(crate) mod file;
pub(crate) mod hooks;
pub(crate) mod installed;
pub(crate) mod log;
pub(crate) mod ownership;
mod skill_use;
pub(crate) mod sync;
pub(crate) mod trace;
#[cfg(test)]
pub(crate) use skill_use::finding;
pub(crate) use skill_use::{SkillLoadFinding, SkillUse, SkillUseSource, UseAssertion, skill_use};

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
