# Design basis

These requirements name the responsibilities behind the anchors. The original source paths are relative to Symposium revision `ab351035`; later additions identify their own baseline.

> **`R-ecosystems`** (accepted): **Let ecosystems describe their packages**
> Statement: A manager supplies workspace and package facts in its own naming system. Symposium owns manager selection, validation and activation.
> Source: PM interface RFD and `symposium-sdk/src/pm/mod.rs`.

> **`R-plugins`** (accepted): **Distribute capabilities together**
> Statement: A publisher can distribute several agent capabilities as one plugin and refer to another published package. Users control dependency enablement.
> Source: Registry-centric plugin distribution RFD and `src/discovery.rs`.

> **`R-conditions`** (accepted): **Let authors state applicability**
> Statement: Plugin authors can gate contributions on workspace facts and extend the conditions available during sync.
> Source: `src/predicate.rs` and the predicate caching RFD.

> **`R-events`** (accepted): **Dispatch plugin hooks through Symposium**
> Statement: One agent event can reach several plugins. The host must receive the decisions and context that result within its event budget.
> Source: `md/design/hook-flow.md` and `src/hook.rs`.

> **`R-adapters`** (accepted): **Integrate each agent on its own terms**
> Statement: Each agent receives extensions through the formats, scopes and capabilities its adapter implements.
> Source: `md/design/agents.md` and `src/agents/`.

> **`R-storage`** (accepted): **Keep user choices and installation records across invocations**
> Statement: Symposium must recover the user’s configured choices and remember which entries it wrote into other applications.
> Source: `md/design/configuration-loading.md` and `md/design/state.md`.

> **`R-installation`** (accepted): **Install and withdraw owned content**
> Statement: Plugins can bring executable tools and skills. Synchronizing or withdrawing them must respect the ownership of files and user choices.
> Source: `src/installation.rs`, `src/sync.rs` and `md/design/sync-agent-flow.md`.

## Evaluation

> **`R-evaluation`** (accepted): **Measure agent outcomes using isolated trials, trusted checks, and inspectable evidence**
> Statement: Evaluation results distinguish code correctness, observed Symposium behavior, and evidence that cannot decide a claim. Trial isolation and grading preserve the meaning of comparisons.
> Source: The skill evaluation RFD and `symposium-eval/src/` at `328bc29c`.

> **`D-evaluation-anchors`** (accepted): **Evaluation rules belong in the design anchors**
> Choice: Pin implemented task definitions, trial setup, grading, evidence interpretation, outcome precedence, and result retention as reviewable design rules. Keep unimplemented RFD plans outside the current anchors.
> Requirements: `R-evaluation`
> Rationale: Changing the evaluator can change a conclusion about Symposium even when no runtime behavior changes.
> Alternatives:
> - Keeping these rules only in the RFD and implementation guide leaves them outside the anchor review and verification process.
> Reconsider when: A new evaluation mode or client needs a different contract.

Design document: [Making evaluation rules reviewable as anchors](design-documents/evaluation.md).

## Contributor decisions

> **`D-design-documents`** (accepted): **Changing an anchor or a decision requires a design document**
> Choice: A PR that adds, revises, or removes an anchor or a decision explains why in a design document. Amend the existing document when implementation refines that design, even if its design PR has merged. Create a new document for an unrelated change or a later revision to a completed design. Treat changes that leave anchors and decisions intact as bug fixes.
> Requirements: none
> Rationale: A reader can trace a change to the reason for it and the alternatives considered.
> Alternatives:
> - Recording the rationale only in the PR makes the reader reconstruct the decision from the review conversation.
> - Requiring a new document for every implementation PR scatters the rationale for one design across documents.
> Reconsider when: Contributors find a change to a design rule that the anchor-or-decision boundary fails to capture.

Design document: [When a change needs a design document](design-documents/process.md).
