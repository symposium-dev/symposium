//! Completeness shared by records extracted from one client transcript.

use std::num::NonZeroUsize;

/// Whether a transcript record can justify that an observation was absent.
#[must_use = "completeness is required before interpreting absence"]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Completeness<G> {
    Complete { ending_line: NonZeroUsize },
    Incomplete { first: G, additional: Vec<G> },
}

impl<G> Completeness<G> {
    pub(crate) fn incomplete(first: G) -> Self {
        Self::Incomplete {
            first,
            additional: Vec::new(),
        }
    }

    pub(crate) fn from_gaps(gaps: Vec<G>) -> Self {
        let mut gaps = gaps.into_iter();
        let first = gaps
            .next()
            .expect("an incomplete record has at least one evidence gap");
        Self::Incomplete {
            first,
            additional: gaps.collect(),
        }
    }
}

impl<G: Copy> Completeness<G> {
    pub(crate) fn gaps(&self) -> impl Iterator<Item = G> + '_ {
        let (first, additional) = match self {
            Self::Complete { .. } => (None, &[][..]),
            Self::Incomplete { first, additional } => (Some(*first), additional.as_slice()),
        };
        first.into_iter().chain(additional.iter().copied())
    }
}
