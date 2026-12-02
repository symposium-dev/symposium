# Bootstrapping the design anchors

## Summary

The first Symposium anchors were bootstrapped from the existing code and Niko Matsakis’s understanding of how Symposium worked. They were meant to describe behavior as implemented. Whether that behavior was intended, or was the right design to keep, remained open.

## Motivation

Niko wanted to review the design without having to read the code. That required a starting point that a reader could challenge by running Symposium and observing what happened.

## Design

We took revision `ab351035` as the baseline. Niko identified the concepts and interactions worth pinning down. The implementation and its tests supplied the concrete behavior for the [initial anchors](../design.md). The [test audit](../review/test-audit.md) records places where the tests exercised more than those anchors said.

The anchors and their design basis form the current design baseline. They use the engine’s `accepted` record status and state their rules directly. Reconsidering a rule follows the contribution guide’s design review process. Verification results separately record the executable evidence for each criterion.

Use **package manager** for the instance that answers workspace and package queries, matching the configuration, protocol, and code. The [terminology](../design/names.md) introduces the term before the [manager queries](../design/plugin-managers.md).

Criteria must distinguish the branches an anchor claims. The [session-start anchor](../design/session-start.md#A-flow-session) includes continuing after auto-sync fails. Its failure criterion forces sync to return an error, confirms that the invocation logged it, and checks that the agent still receives both the built-in notice and plugin context.

## FAQ

**Does a bootstrap anchor mean we would choose that behavior again?** No. It tells us what we understood the implementation to do at the baseline. If an anchor captured an accident or misunderstood the code, a later design document can identify it and explain the correction.

**Does a passing verification cover everything in an anchor?** It establishes the linked criteria. A rule reconstructed from code can include a branch that the existing tests never exercised. For session start, the initial criterion checked successful sync with fresh inputs, while the property also described continuing after an error. Reviewing each claimed branch against its criteria exposed the missing failure case.
