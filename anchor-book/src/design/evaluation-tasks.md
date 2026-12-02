# Evaluation tasks

A task describes the work given to an agent and how its result will be checked. It is reusable: each [trial](evaluation-trials.md) is one attempt at that task. For example, the `formatting` task supplies a Rust project, asks for a function, offers a formatting skill and hook, and checks the resulting code and delivery evidence.

> **`A-eval-task`** (accepted): **A task defines an agent's starting project, prompt, and success checks**
> Property: A task is named by its directory under `evals/tasks/`. Its `task.toml` declares a `kind` of `regression` or `capability` and a nonempty `prompt`; `starter/` supplies the initial project and `checks/` supplies at least one hidden test. Optional fields select plugins, fixture crates, editable paths, formatting checks, and expectations about Symposium. The kind determines the [trial configurations](evaluation-trials.md#A-eval-plan) and which observations [decide success](evaluation-results.md#A-eval-outcome).
> Authority: `D-evaluation-anchors`
> - Criterion `minimal` [test]: Load a task with a kind, prompt, starter, and one hidden check. Observe its name, kind, prompt, discovered check, and defaults for omitted options.
> - Criterion `required` [test]: Omit the kind or prompt, supply an unknown kind or blank prompt, or remove the hidden checks. Observe rejection.

The parts of a task are:

| Part | What the author supplies | Anchor |
| --- | --- | --- |
| Prompt | The instructions sent to the agent. | [Prompt](#A-eval-task-prompt) |
| Starter | The initial project, including its lockfile. | [Starter](#A-eval-task-starter) |
| Plugins | Named extensions offered through the trial's registry. | [Resources](#A-eval-task-resources) |
| Fixtures | Named dependency crates copied beside the project. | [Resources](#A-eval-task-resources) |
| Editable paths | The submission paths grading may import. | [Allowed edits](#A-eval-task-editable) |
| Code checks | Hidden Rust tests and an optional formatting check. | [Hidden checks](evaluation-grading.md#A-eval-hidden-check) · [Check order](evaluation-grading.md#A-eval-check-order) |
| Expectations | Required or forbidden skill installation and use, and required plugin hooks. | [Skill providers](#A-eval-task-skills) · [Hook providers](#A-eval-task-hooks) · [Use defaults](#A-eval-expectation-default) |
| Expected output | An optional description of success for readers. | [Description](#A-eval-task-description) |
| Solution | Optional authored edits demonstrating that the code checks can pass. | [Task checking](#A-eval-task-check) |

> **`A-eval-task-prompt`** (accepted): **The agent receives the task's prompt unchanged**
> Property: `prompt` is required and cannot be blank. Leading or trailing whitespace is preserved rather than trimmed from the instructions. The client receives the string as its prompt, including when it begins with a hyphen.
> Authority: `D-evaluation-anchors`
> - Criterion `unchanged` [test]: Load a prompt containing surrounding whitespace and inspect the client invocation for a prompt beginning with a hyphen. Observe the original text preserved.
> - Criterion `blank` [test]: Supply a whitespace-only prompt. Observe a validation error.

> **`A-eval-task-description`** (accepted): **Expected output describes success for readers and does not decide the code grade**
> Property: The optional `expected_output` string is descriptive metadata. Automated grading uses the task's code checks, and the trial outcome also uses the expectations relevant to its kind. The description does not act as an additional assertion.
> Authority: `D-evaluation-anchors`
> - Criterion `descriptive` [test]: Give a passing authored solution a description claiming it should fail. Observe that the code checks still pass.

> **`A-eval-task-starter`** (accepted): **Every task supplies a starter directory containing Cargo.lock**
> Property: `starter/` is the initial project tree copied into every trial. It must be a real directory and contain a regular `Cargo.lock`, since grading runs Cargo with `--locked`. The starter cannot occupy a hidden check's `tests/<name>.rs` path, which grading reserves for that check.
> Authority: `D-evaluation-anchors`
> - Criterion `starter` [test]: Remove the starter directory or its lockfile. Observe the corresponding validation error.
> - Criterion `reserved` [test]: Put a starter test at the same path as a hidden check. Observe rejection rather than replacement.

> **`A-eval-task-resources`** (accepted): **A task names its plugins and fixture crates from the evaluation repository**
> Property: Each `plugins` entry names a directory under `evals/plugins/`; each `fixtures` entry names one under `evals/fixtures/`. These names must be single portable path components, and the named directories must exist. The lists default to empty. A Symposium trial copies the plugins into its registry; fixtures are copied beside the project and remain read-only to the agent.
> Authority: `D-evaluation-anchors`
> - Criterion `lookup` [test]: Name a missing plugin or a fixture that is a file. Observe validation errors. Reject names that leave their directory or are not portable.
> - Criterion `delivery` [test]: Prepare a Symposium trial with a plugin and fixture. Observe the registry and fixture copies, and a policy that denies writes to both.

> **`A-eval-task-editable`** (accepted): **A task selects which submitted paths grading imports; by default it selects the src tree**
> Property: `editable` is a list of relative glob patterns. Each begins with a literal path component; empty components, `.` and `..`, absolute paths, and backslashes are rejected. `*` does not cross a directory separator. Omitting the list selects `["src/**"]`; an explicit list replaces that default. A pattern matching a protected starter file is rejected. The [grading-copy anchor](evaluation-grading.md#A-eval-grading-copy) governs what happens to submitted edits.
> Authority: `D-evaluation-anchors`
> - Criterion `default` [test]: Omit editable paths and observe `src/**`. Supply a different list or an explicit empty list and observe exactly that selection.
> - Criterion `patterns` [test]: Accept rooted relative patterns. Reject paths escaping the project, patterns without a literal first component, and malformed globs. Observe that `src/*.rs` excludes nested files.
> - Criterion `protected` [test]: Select a pattern reaching a protected starter manifest, Cargo configuration, or build script. Observe rejection.

> **`A-eval-task-skills`** (accepted): **Installed and used skill assertions require exactly one provider; negative assertions permit no provider**
> Property: The task's plugins supply the skill providers. A skill in `installed` or `used` must have exactly one source. A skill named only by `not_installed` or `not_used` may have no source, but more than one source for any named skill is ambiguous and rejects the task. Names come from `SKILL.md` frontmatter. Reaching the same file through multiple groups counts as one provider. Task skill sources must be directories inside the plugin; external and escaping sources are rejected.
> Authority: `D-evaluation-anchors`
> - Criterion `positive` [test]: Name an installed skill supplied by one plugin and observe its frontmatter name resolve to that source. Name a used skill without a provider and observe rejection.
> - Criterion `negative` [test]: Name absent skills only in negative assertions. Observe that they need no provider.
> - Criterion `ambiguous` [test]: Supply two distinct sources for a named skill, including one named only by `not_installed`. Observe ambiguity. Reach one file through two groups and observe one provider.
> - Criterion `local` [test]: Use an external skill source, a path leaving the plugin, or a missing source directory. Observe rejection.

> **`A-eval-task-hooks`** (accepted): **Each expected hook must have exactly one declaration usable across agents**
> Property: An entry in `[expected] hooks` names a hook declared by exactly one of the task's plugins. Its event comes from that declaration and must be a valid Symposium event. An `agent` restriction or a format other than Symposium's portable format rejects the expectation, even though the current command runs only Claude trials.
> Authority: `D-evaluation-anchors`
> - Criterion `declared` [test]: Resolve a named hook to its declaration and event. Name an undeclared hook or one declared twice and observe rejection.
> - Criterion `portable` [test]: Reject an agent restriction, a native-only format, and an invalid event spelling. Accept an explicitly portable hook.

> **`A-eval-task-fields`** (accepted): **Unknown fields in a task or its expectations are errors**
> Property: The task, `[expected]`, and `[expected.skills]` schemas all reject unknown keys. A misspelled expectation cannot silently disappear from the task.
> Authority: `D-evaluation-anchors`
> - Criterion `unknown` [test]: Add an unknown top-level key or misspell a field in each expectation table. Observe parse errors.

> **`A-eval-task-lists`** (accepted): **A task cannot repeat a plugin, fixture, editable pattern, hook, or skill within one list**
> Property: Each named list rejects duplicate entries. Validation reports each repeated value once, even if it appears three or more times.
> Authority: `D-evaluation-anchors`
> - Criterion `duplicates` [test]: Repeat plugin, fixture, editable, hook, and skill entries, including a value occurring three times. Observe one duplicate diagnostic per repeated value.

> **`A-eval-expectation-default`** (accepted): **Omitting used requires every installed skill except those marked not_used; an explicit empty list requires no skill use**
> Property: In `[expected.skills]`, an absent `used` list is derived from `installed` minus `not_used`. An explicit `used = []` stays empty. Contradictory installation or use assertions are task errors.
> Authority: `D-evaluation-anchors`
> - Criterion `default` [test]: Omit `used` while naming installed and not-used skills. Observe exactly the remaining installed skills in `used`.
> - Criterion `explicit` [test]: Supply `used = []` beside installed skills and observe no use assertion.
> - Criterion `contradictions` [test]: Put skills in contradictory expectation lists. Observe all the contradictions reported as validation errors.

> **`A-eval-task-check`** (accepted): **Checking tasks runs no agent and rejects a supplied solution that fails grading**
> Property: `cargo xtask agent-eval --check-tasks` validates every task entry and grades each supplied solution using the task's allowed edits and code checks. An invalid entry or failing solution makes the command fail. A missing or empty tasks directory is an error. A task without a solution can pass validation, which does not establish that its hidden checks can pass.
> Authority: `D-evaluation-anchors`
> - Criterion `no-agent` [test]: Accept `--check-tasks` without a client or model, and reject combining it with a task run.
> - Criterion `solutions` [test]: Accept a task without a solution and a passing editable solution. Reject a solution that fails to build or changes files outside the allowed edits.
> - Criterion `empty` [test]: Check a missing and an empty tasks directory. Both must fail.

The [Task format subchapter](evaluation-task-format.md) documents the directory layout, TOML fields, defaults, and examples. [Trials](evaluation-trials.md) describe how a task becomes an agent session.
