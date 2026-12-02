# Evaluation trials

A trial is one attempt at an [evaluation task](evaluation-tasks.md#A-eval-task) in one configuration, with a fresh project, home, and agent session.

> **`A-eval-plan`** (accepted): **Regression tasks run with Symposium; capability tasks run a baseline followed by Symposium**
> Property: The current command plans one with-Symposium trial for a regression task. For a capability task it plans one round with the baseline first and Symposium second. It does not retry a failed trial or run additional rounds.
> Authority: `D-evaluation-anchors`
> - Criterion `regression` [test]: Plan a regression task and observe exactly one with-Symposium trial in round one.
> - Criterion `capability` [test]: Plan a capability task and observe exactly two trials in round one, baseline then Symposium.

> **`A-eval-inputs`** (accepted): **Every trial in a batch uses the batch's copied task inputs and staged tools**
> Property: A batch copies its task, fixtures, and plugins once. Trials and grading use that copy, whose digest identifies the task content in results. The client and Symposium executables are also copied into batch storage before trials run; their recorded digests describe those copies. Later changes to the original inputs or executables do not change the batch's copies.
> Authority: `D-evaluation-anchors`
> - Criterion `task` [test]: Change the starter after snapshotting and create a trial. Observe the unchanged batch copy and its digest, and observe that the task's skill sources refer to the batch snapshot.
> - Criterion `tools` [test]: Stage an executable, then change its source. Observe that the staged executable and its digest still describe the original bytes.

> **`A-eval-preflight`** (accepted): **Task grading and result publication are checked before any agent launches**
> Property: Before launching a client, the command checks the task's grading inputs and required tools under the grading backend and probes publication in a fresh batch results directory. A task preflight failure or publication failure prevents launch.
> Authority: `D-evaluation-anchors`
> - Criterion `all-tasks` [test]: Make a task preflight fail. Observe that every distinct task is checked before launch and the client launch callback is never reached after failure.
> - Criterion `grading` [test]: Remove a required formatter or introduce an ambient Cargo configuration that would affect grading. Observe failure before launch.
> - Criterion `publication` [test]: Make publication fail or try to reuse the results directory. Observe failure before a client launches.

> **`A-eval-fresh`** (accepted): **Each trial gets a fresh project and home and an environment built for that trial**
> Property: A trial copies the starter and fixture crates into a newly allocated directory. Its home, Cargo home, temporary directory, and evidence directory belong to that trial. The client receives an explicitly constructed environment rather than the developer's inherited environment. Its `PATH` starts with the trial tools, then the Rust toolchain, then system tools. Existing batch and trial directories are never reused.
> Authority: `D-evaluation-anchors`
> - Criterion `environment` [test]: Inspect the trial's environment and `PATH`. Observe only its declared variables and its own directories, with no developer tools directory on `PATH`.
> - Criterion `fresh` [test]: Create a trial from the starter, then try creating the same trial and batch again. Observe refusal to reuse either.

> **`A-eval-session-start`** (accepted): **A Symposium trial registers global hooks without syncing before the agent starts**
> Property: Setup selects the trial's registry, enables auto-sync, disables updates and default plugin sources, and runs `init --add-agent` with global hook scope. It does not run sync. Before launch, the runner requires empty skill directories and no prior sync record, hook trace, or plugin-hook record. This leaves first-session delivery to the real SessionStart path.
> Authority: `D-evaluation-anchors`
> - Criterion `setup` [test]: Inspect setup's configuration and command. Observe only the trial registry and the staged Symposium initialization command, with no sync command.
> - Criterion `clean-start` [test]: Plant a skill, sync record, hook trace, or plugin-hook record before launch. Each must prevent the client from starting.

> **`A-eval-baseline`** (accepted): **A baseline has no Symposium registry, configuration, hooks, or reachable Symposium executable**
> Property: Baseline trials skip Symposium setup and have no trial registry. Their tools omit Symposium, and their sandbox policy denies the staged Symposium tools. Pre-launch checks reject a Symposium executable on `PATH`, a Symposium home configuration, or a Symposium entry in the client's hook or MCP configuration.
> Authority: `D-evaluation-anchors`
> - Criterion `absent` [test]: Prepare a baseline and observe no registry or Symposium tools. Observe that its policy denies the staged Symposium executable while a Symposium trial's permits it.
> - Criterion `contamination` [test]: Make Symposium reachable on a baseline's `PATH`, add its home configuration, or add a client configuration entry that runs it. Each must fail the pre-launch check.

> **`A-eval-isolation`** (accepted): **An enforced trial's sandbox hides trusted inputs and other trials and permits writes only in its working directories**
> Property: The generated `srt` policy denies reads of user data roots, the checkout, and the evaluation root. It reopens the trial's own working content and the tools it needs, leaving hidden checks, batch inputs, and other trials unreadable. Only the project's, home's, Cargo home's, temporary, and evidence directories are writable; fixtures, plugins, and staged tools remain read-only. Network access is limited to the configured model API host. Other system paths remain readable unless a denied root covers them.
> Authority: `D-evaluation-anchors`
> - Criterion `reads` [test]: Inspect the generated policy for hidden checks, the checkout, a home, and a second trial. Observe denied reads while the current trial and its required tools remain readable.
> - Criterion `writes` [test]: Inspect allowed writes. Observe access only to the trial's five working directories, with fixtures, registry content, tools, and policy files excluded.
> - Criterion `network` [test]: Serialize the policy and observe exactly the configured model API host in its network allowlist.

> **`A-eval-credentials`** (accepted): **The sandbox policy masks the API credential, and command descriptions redact its value**
> Property: The runner passes the credential to `srt` under a masking rule so the sandbox receives a sentinel rather than the real value. Credential-bearing command descriptions redact the secret. The policy's model API restriction governs where the proxy can supply it. The linked examples check the masking configuration and redaction; live proxy enforcement needs a sandbox experiment.
> Authority: `D-evaluation-anchors`
> - Criterion `mask` [test]: Serialize the policy and observe the credential's variable name with masking enabled.
> - Criterion `redact` [test]: Format the key and an invocation carrying it. Observe the variable name without the secret value.

The [Task format subchapter](evaluation-task-format.md) gives the file syntax. The policy tests inspect generated rules. To exercise the boundary under real `srt`, the repository also supplies the ignored, model-free `each_trial_reaches_only_its_own_files` and `the_api_key_never_enters_the_sandbox` experiments. They require the sandbox tools described in [Running evaluations](../implementation/agent-eval.md).
