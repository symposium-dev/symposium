//! Findings and the proof trees that explain them.
//!
//! A finding stores its claim separately from the derivation. Its status is always the
//! root proof node's status, so the compact answer and its explanation cannot disagree.
//! Proof nodes are derivation steps; retained evidence is a status-free leaf.

/// How the retained evidence settles a claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
pub(crate) enum FindingStatus {
    Satisfied,
    Contradicted,
    Unknown,
}

/// The interpretation rules that produced a finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
pub(crate) struct RulesetVersion(u32);

impl RulesetVersion {
    pub(crate) const fn new(version: u32) -> Self {
        assert!(version > 0, "a ruleset version starts at one");
        Self(version)
    }

    pub(crate) fn get(self) -> u32 {
        self.0
    }
}

/// A claim and the derivation that settles it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub(crate) struct Finding<C, S, E> {
    claim: C,
    ruleset: RulesetVersion,
    proof: Proof<S, E>,
}

impl<C, S, E> Finding<C, S, E> {
    pub(crate) fn new(claim: C, ruleset: RulesetVersion, proof: Proof<S, E>) -> Self {
        Self {
            claim,
            ruleset,
            proof,
        }
    }

    pub(crate) fn claim(&self) -> &C {
        &self.claim
    }

    pub(crate) fn status(&self) -> FindingStatus {
        self.proof.status()
    }

    pub(crate) fn ruleset(&self) -> RulesetVersion {
        self.ruleset
    }

    pub(crate) fn proof(&self) -> &Proof<S, E> {
        &self.proof
    }
}

/// One derivation step in a finding's proof tree.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub(crate) struct Proof<S, E> {
    step: S,
    status: FindingStatus,
    premises: Vec<Premise<S, E>>,
}

impl<S, E> Proof<S, E> {
    pub(crate) fn derived(step: S, status: FindingStatus, premises: Vec<Premise<S, E>>) -> Self {
        Self {
            step,
            status,
            premises,
        }
    }

    pub(crate) fn step(&self) -> &S {
        &self.step
    }

    pub(crate) fn status(&self) -> FindingStatus {
        self.status
    }

    pub(crate) fn premises(&self) -> &[Premise<S, E>] {
        &self.premises
    }
}

/// Either another derived step or a retained fact supporting one.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub(crate) enum Premise<S, E> {
    Derived(Proof<S, E>),
    Evidence(E),
}

impl<S, E> Premise<S, E> {
    pub(crate) fn derived(proof: Proof<S, E>) -> Self {
        Self::Derived(proof)
    }

    pub(crate) fn evidence(evidence: E) -> Self {
        Self::Evidence(evidence)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_findings_status_is_its_root_step() {
        let premise = Proof::derived(
            "premise",
            FindingStatus::Satisfied,
            vec![Premise::evidence("observation")],
        );
        let proof = Proof::derived(
            "rule",
            FindingStatus::Contradicted,
            vec![Premise::derived(premise)],
        );
        let finding = Finding::new("claim", RulesetVersion::new(3), proof);

        assert_eq!(finding.status(), FindingStatus::Contradicted);
        assert_eq!(finding.claim(), &"claim");
        assert_eq!(finding.ruleset().get(), 3);
        assert_eq!(finding.proof().premises().len(), 1);
    }

    #[test]
    fn evidence_is_a_status_free_leaf() {
        let proof = Proof::derived(
            "step",
            FindingStatus::Unknown,
            vec![Premise::evidence("known gap")],
        );

        assert_eq!(
            proof.premises(),
            [Premise::Evidence("known gap")].as_slice()
        );
    }
}
