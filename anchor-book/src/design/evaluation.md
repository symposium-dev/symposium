# Agent evaluation

An evaluation asks whether Symposium reaches an agent and whether it helps the agent complete a task. The runner gives the agent a small project, lets it work, then checks its submission and the evidence of what happened. For example, `formatting` checks skill and hook delivery; `store-durability` compares code produced with and without a crate-specific skill.

| Term | Meaning |
| --- | --- |
| [Task](evaluation-tasks.md#A-eval-task) | A starter project, prompt, allowed edits, hidden code checks, and expectations about Symposium. |
| Trial | One attempt at a task in one configuration, with its own agent session and working directories. |
| Configuration | Either **with Symposium**, which registers Symposium's hooks, or **baseline**, which makes Symposium unavailable to the agent. |
| Batch | One invocation's trials, using the same copied task inputs and staged tools. |
| Submission | The project as the agent left it. |
| Grading copy | A fresh project assembled from trusted inputs and the allowed parts of the submission. This is where code checks run. |
| Expectation | A task author's assertion about skill installation, skill use, or hook execution. Its verdict can be pass, fail, or inconclusive. |

Today, `cargo xtask agent-eval <task> --client claude --model <model>` runs enforced trials on Linux. A regression task runs once with Symposium. A capability task runs one baseline followed by one Symposium trial. Codex sessions, repeated rounds, alternating order, exploratory runs from the CLI, and `benchmark.json` are plans in the [earlier RFD](../rfds/skill-evaluation/README.md), rather than promises of the current command.

> **`A-flow-evaluation`** (accepted): **An evaluation prepares a fresh trial, runs its agent, grades the stopped session's submission, and retains its result**
> Property: The runner prepares fixed batch inputs and checks the task before launching any agent. For each planned configuration it creates a fresh trial, performs setup and pre-launch checks, then runs the client. Once its writers are known to have stopped, it reads the evidence and grades a separate copy of the submission. It records the phase reached and the outcome, then retains the available artifacts. An earlier stop records that phase instead of inventing later results. Uncertain process containment prevents filesystem evidence collection, grading, and retention.
> Authority: `D-evaluation-anchors`
> - Criterion `completed` [test]: Play an agent that solves the task. Run the trial driver and observe a completed session, graded code, and a successful result.
> - Criterion `setup` [test]: Make Symposium initialization fail. Observe a setup failure with no session or grading result.
> - Criterion `uncontained` [test]: Lose supervision of the client. Observe a failed session with no filesystem evidence or grading, and refusal to retain its artifacts.

<figure class="chapter-diagram" data-anchor="A-flow-evaluation">

```mermaid
sequenceDiagram
    participant R as Evaluation runner
    participant T as Trial
    participant A as Agent client
    participant G as Grader
    participant O as Results
    R->>R: [Read the task's starting point and checks](evaluation-tasks.html#A-eval-task)
    R->>R: [Freeze task inputs and tools](evaluation-trials.html#A-eval-inputs)
    R->>R: [Check task and publication before launch](evaluation-trials.html#A-eval-preflight)
    R->>T: [Create a fresh project and environment](evaluation-trials.html#A-eval-fresh)
    alt With Symposium
        R->>T: [Register hooks without syncing](evaluation-trials.html#A-eval-session-start)
    else Baseline
        R->>T: [Check that Symposium is unavailable](evaluation-trials.html#A-eval-baseline)
    end
    R->>A: [Run the client under the trial policy](evaluation-trials.html#A-eval-isolation)
    A-->>R: [Return session and transcript evidence](evaluation-evidence.html#A-eval-completion)
    alt All writers are known to have stopped
        opt Client session started
            R->>T: [Read evidence and check concerns](evaluation-evidence.html#A-eval-concerns)
            R->>G: [Grade a trusted copy of allowed edits](evaluation-grading.html#A-eval-grading-copy)
            G-->>R: [Return checks in their defined order](evaluation-grading.html#A-eval-check-order)
        end
    else Containment is uncertain
        R->>R: [Stop before reading or grading the tree](evaluation-grading.html#A-eval-containment)
    end
    R->>O: [Decide the outcome by precedence](evaluation-results.html#A-eval-outcome)
    opt Filesystem inspection is safe
        R->>O: [Publish artifacts without replacing earlier results](evaluation-results.html#A-eval-retention)
    end
```

<figcaption><a href="evaluation-results.html#A-eval-outcome">How a trial's observations decide its outcome</a></figcaption>
</figure>

Start with [tasks](evaluation-tasks.md) and [trials](evaluation-trials.md), then follow [grading](evaluation-grading.md), [evidence](evaluation-evidence.md), and [outcomes and results](evaluation-results.md). The [design document](../design-documents/evaluation.md) explains the scope of these anchors. The [contributor guide to running evaluations](../implementation/agent-eval.md) supplies operational details.
