# When a change needs a design document

## Summary

A PR that changes an anchor or a decision explains why in a design document. Implementation refinements amend the document for the design being implemented, even across PRs. A new design change gets a new document. Everything that leaves anchors and decisions intact is a bug fix. This document records the [decision that establishes that rule](../authority.md#D-design-documents).

## Motivation

A reviewer can read an anchor to learn which rule Symposium follows. Months later, someone considering a different rule also needs to know what prompted the choice and which alternatives were considered. A design document keeps those answers in the book after the review conversation ends.

A design PR can merge before implementation starts. Implementing it can reveal an unsettled case: for example, version requirements on plugin references might leave interactions with transitive dependencies or reference order unspecified. Those refinements belong with the original proposal's reasoning so a reader can follow the completed design in one place.

## Design

Create one document for a new design change and revise it as the proposal and its implementation evolve. If an implementation PR resolves an unsettled detail or refines that same design, it amends the existing document alongside the affected anchors and decisions. This applies even after the design PR has merged; the amendment and changed rules still receive review.

An unrelated design change, or a later revision to a completed design, gets a new document. Link the earlier document when it supplies context.

A document's **Summary** names the choice, **Motivation** gives the concrete case, **Design** links the decisions and affected anchors, and **FAQ** preserves the alternatives and rationale. Each affected decision links back to the document.

This change establishes a contributor decision. It changes how we review Symposium and leaves all runtime anchors as they were.

## FAQ

**What if a bug fix turns out to need a different rule?** Fixing the implementation to satisfy an existing anchor is a bug fix, even if it takes substantial work. Once the proposed fix requires editing the anchor or a decision, explain the rationale in a design document and review the changed rule. Amend the existing document when refining its ongoing implementation; otherwise create a new one.

**What if the design PR merged before we discovered a missing case?** Amend its document in the implementation PR. The document follows the design through implementation. Review the amendment together with the changed anchors.

**Why not require a new document for every implementing PR?** That scatters one design's rationale across documents whenever implementation resolves a detail. Keeping its refinements together lets a reader understand the completed choice.

**Does every anchor need its own document?** A single choice may change several anchors across chapters. Reviewing them together lets the reader see what that choice means throughout the system.

**Why keep the document after the PR merges?** Someone following a decision can find the motivation and alternatives directly from the book. A PR or discussion thread can supply further detail.
