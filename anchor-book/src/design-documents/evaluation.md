# Making evaluation rules reviewable as anchors

## Summary

Include the implemented evaluation process in Symposium's design anchors. The new [evaluation chapter](../design/evaluation.md) follows a task through trial setup, the agent session, grading, evidence checks, and retained results. This documents existing behavior without implementing the remaining evaluation RFD plans.

## Motivation

The test audit treated most evaluation tests as tooling support. That was useful for separating tests of Symposium's runtime from tests of its evaluator, but it left the evaluator's own design decisions outside the anchorbook's review surface.

A contributor could change a timeout from failure to exclusion, accept an edited manifest during grading, or treat a damaged transcript as proof that a skill was unused without changing an existing anchor. Each change alters what an evaluation means. A reviewer needs to see these rules and their evidence without reconstructing the runner from code.

The task definition also needs anchors. A glossary entry alone leaves its required inputs, default editable paths, and the meaning of expected skills and hooks outside the design contract.

## Design

The draft [evaluation decision](../authority.md#D-evaluation-anchors) brings observable evaluation behavior into the book. The anchors are reconstructed from the runner and its tests at `328bc29c`, alongside the [evaluation RFD](../rfds/skill-evaluation/README.md). Current implementation wins where the RFD describes work still to come.

The [Task format subchapter](../design/evaluation-task-format.md) provides the current directory layout, TOML syntax, defaults, and authoring examples, with links back to the anchors governing each field.

| Anchors | Rules made explicit |
| --- | --- |
| [Evaluation flow](../design/evaluation.md#A-flow-evaluation) | Prepare, run, inspect, grade, decide, and retain, stopping at the actual phase reached. |
| [Task definition](../design/evaluation-tasks.md#A-eval-task), [prompt](../design/evaluation-tasks.md#A-eval-task-prompt), [description](../design/evaluation-tasks.md#A-eval-task-description), [starter](../design/evaluation-tasks.md#A-eval-task-starter) | A task declares a starting point, instructions, and success checks; descriptive metadata does not grade the code. |
| [Resources](../design/evaluation-tasks.md#A-eval-task-resources), [allowed edits](../design/evaluation-tasks.md#A-eval-task-editable), [skill providers](../design/evaluation-tasks.md#A-eval-task-skills), [hook providers](../design/evaluation-tasks.md#A-eval-task-hooks) | Task inputs have defined locations and scopes; positive, negative, and ambiguous provider cases have explicit rules. |
| [Fields](../design/evaluation-tasks.md#A-eval-task-fields), [lists](../design/evaluation-tasks.md#A-eval-task-lists), [task checking](../design/evaluation-tasks.md#A-eval-task-check), [expectation defaults](../design/evaluation-tasks.md#A-eval-expectation-default), [trial plan](../design/evaluation-trials.md#A-eval-plan) | Misspelled fields and duplicate entries fail; validation runs no agent; omitted use assertions have a defined meaning; regression and capability select different configurations. |
| [Batch inputs](../design/evaluation-trials.md#A-eval-inputs), [preflight](../design/evaluation-trials.md#A-eval-preflight), [fresh trials](../design/evaluation-trials.md#A-eval-fresh) | Inputs stay fixed, known setup failures precede model spending, and trials do not inherit a developer's working state. |
| [First session](../design/evaluation-trials.md#A-eval-session-start), [baseline](../design/evaluation-trials.md#A-eval-baseline), [sandbox](../design/evaluation-trials.md#A-eval-isolation), [credentials](../design/evaluation-trials.md#A-eval-credentials) | Trial setup preserves the behavior under test and declares its access boundary. |
| [Grading copy](../design/evaluation-grading.md#A-eval-grading-copy), [owned content](../design/evaluation-grading.md#A-eval-owned-content), [grading sandbox](../design/evaluation-grading.md#A-eval-grading-sandbox) | Trusted files govern grading, and only authenticated Symposium additions are excluded from the submission. |
| [Check order](../design/evaluation-grading.md#A-eval-check-order), [hidden checks](../design/evaluation-grading.md#A-eval-hidden-check), [containment](../design/evaluation-grading.md#A-eval-containment) | Checks have an explicit order and cardinality; uncertain process cleanup prevents later filesystem work. |
| [Session completion](../design/evaluation-evidence.md#A-eval-completion), [installation](../design/evaluation-evidence.md#A-eval-installation), [loads](../design/evaluation-evidence.md#A-eval-load), [use verdicts](../design/evaluation-evidence.md#A-eval-use-verdict) | Completion, installation, loading, and following a skill are distinct observations. |
| [Sync evidence](../design/evaluation-evidence.md#A-eval-sync-evidence), [hook records](../design/evaluation-evidence.md#A-eval-hook-record), [concerns](../design/evaluation-evidence.md#A-eval-concerns) | Evidence has a defined scope and uncertainty is preserved. |
| [Outcome precedence](../design/evaluation-results.md#A-eval-outcome), [result phases](../design/evaluation-results.md#A-eval-result), [retention](../design/evaluation-results.md#A-eval-retention) | Failures cannot disappear into exclusions, and results remain inspectable. |

Extend verification discovery to `symposium-eval/src` and link model-free tests to the new criteria. These include replayed transcripts, scripted client sessions, real local grading, generated sandbox policies, and filesystem comparisons. Their scopes are stated in the criteria. Actual sandbox enforcement remains a separate set of ignored, model-free experiments requiring installed sandbox tools.

## FAQ

**Why anchor the evaluator if it is internal tooling?** Its rules determine the conclusions we draw about Symposium. Whether failed sessions count, which files are graded, and what qualifies as a skill load are design choices worth reviewing.

**Why keep outcome precedence in one anchor?** Independent statements that failures count and infrastructure errors exclude would leave their overlap unspecified. One ordered rule explains why an already failed session or regression expectation remains failed when grading also breaks.

**Why not adopt the entire RFD as the contract?** The command currently supports enforced Linux trials using Claude, one regression trial or a baseline/Symposium pair. Codex, repeated rounds, alternating order, exploratory CLI runs, and aggregate benchmarks are unfinished. Their future anchors should accompany their implementation and design review.

**Does a passing evidence check prove the agent could not forge it?** No. Artifact comparisons and transcript cross-checks establish the observations named by their criteria. Hook evidence is writable inside the trial, and those checks cannot establish an independent, tamper-proof record.

**Must every evaluator helper get an anchor?** Anchors pin decisions about observable behavior. Parser layouts, private types, and fixture helpers can change while those rules continue to hold.
