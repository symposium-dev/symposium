# Task format

Use this page to write an [evaluation task](evaluation-tasks.md#A-eval-task). A task is a directory containing `task.toml`, a starter project, and hidden checks. Its name comes from the directory; there is no `name` field in `task.toml`.

## Directory layout

```text
evals/
  plugins/<plugin-name>/          # plugins a task can select
  fixtures/<fixture-name>/        # dependency crates a task can select
  tasks/<task-name>/
    task.toml
    starter/
      Cargo.toml
      Cargo.lock
      src/...
    checks/
      <check-name>.rs
    solution/                    # optional authored solution
      src/...
```

The [starter](evaluation-tasks.md#A-eval-task-starter) is copied into each trial as its project. Its lockfile is required. Selected [fixture crates](evaluation-tasks.md#A-eval-task-resources) are copied beside that project, under `fixtures/<fixture-name>/`, so a starter's path dependency can refer to `../fixtures/<fixture-name>`.

`checks/` contains at least one regular `.rs` file. Each file defines exactly one plain, top-level test. The test must be synchronous, take no parameters, have no generics, and cannot be ignored or nested in a module. The filename before `.rs` starts with an ASCII letter or underscore and continues with ASCII letters, digits, underscores, or hyphens. It becomes the Cargo test target, and grading places it at `tests/<check-name>.rs`; that path must not already exist in the starter. See the [hidden-check anchor](evaluation-grading.md#A-eval-hidden-check) for declaration and execution requirements.

An optional `solution/` contains authored files to copy over the starter. Those edits must stay within `editable`. [Checking tasks](evaluation-tasks.md#A-eval-task-check) grades this solution without running an agent.

## Example

This is the repository's `formatting` task:

```toml
kind = "regression"
plugins = ["format-on-stop"]
fmt_check = true
prompt = """
Use the rust-formatting skill. Add `pub fn double(x: i32) -> i32` to src/lib.rs.
"""
expected_output = "double returns twice its argument, and the crate is formatted."

[expected]
hooks = ["format-on-stop"]

[expected.skills]
installed = ["rust-formatting"]
```

It offers `evals/plugins/format-on-stop/` through the trial's registry. Omitting `editable` selects `src/**`. Omitting `used` requires the agent to load `rust-formatting`, since that skill is listed in `installed` and is not listed in `not_used`.

## Top-level fields

All fields below belong before the `[expected]` tables.

| Field | Type | When omitted | Meaning |
| --- | --- | --- | --- |
| `kind` | String | Required | `regression` checks code and Symposium expectations; `capability` compares code outcomes with and without Symposium. See [trial planning](evaluation-trials.md#A-eval-plan) and [outcomes](evaluation-results.md#A-eval-outcome). |
| `prompt` | String | Required | Nonblank instructions sent to the agent [unchanged](evaluation-tasks.md#A-eval-task-prompt) after TOML parsing. |
| `expected_output` | String | No description | A description of success for readers; it [does not decide the code grade](evaluation-tasks.md#A-eval-task-description). |
| `plugins` | Array of strings | `[]` | Directory names under `evals/plugins/`, supplying the trial's plugin registry. |
| `fixtures` | Array of strings | `[]` | Directory names under `evals/fixtures/`, supplying read-only dependency crates. |
| `editable` | Array of strings | `["src/**"]` | Relative glob patterns selecting the submission paths [imported for grading](evaluation-tasks.md#A-eval-task-editable). An explicit list replaces the default; `[]` imports no submission paths. |
| `fmt_check` | Boolean | `false` | Whether to run `cargo fmt --check` after the other [code checks](evaluation-grading.md#A-eval-check-order). |

Task, plugin, fixture, and skill names are single portable path components. Plugin and fixture names refer to directories, while a skill's name comes from its `SKILL.md` frontmatter. The named resources must exist; see [resource lookup](evaluation-tasks.md#A-eval-task-resources) and [skill providers](evaluation-tasks.md#A-eval-task-skills).

Each editable pattern starts with a literal file or directory component. For example, `src/*.rs` matches files directly inside `src`, while `src/**` also reaches nested content. Absolute paths, `.` or `..` components, backslashes, and patterns such as `**` without a literal prefix are rejected. A pattern cannot select protected starter files such as `Cargo.toml`, `Cargo.lock`, Cargo configuration, toolchain files, build scripts, or rustfmt configuration. These are the [allowed-edit rules](evaluation-tasks.md#A-eval-task-editable).

## Hook expectations

`[expected]` is optional. Its `hooks` field is an array of hook names and defaults to `[]`:

```toml
[expected]
hooks = ["format-on-stop"]
```

Each name must resolve to exactly one portable hook declaration in the selected plugins. The declaration supplies its event; the task does not repeat it. A hook restricted to one agent is rejected. See [hook providers](evaluation-tasks.md#A-eval-task-hooks) and how [hook records](evaluation-evidence.md#A-eval-hook-record) decide the expectation.

## Skill expectations

`[expected.skills]` is optional. Each field is an array of skill names:

| Field | When omitted | Assertion |
| --- | --- | --- |
| `installed` | `[]` | Symposium must install a marked copy matching the trusted source. |
| `not_installed` | `[]` | The skill must be absent. |
| `used` | `installed` minus `not_used` | The agent must successfully load the skill. Explicit `[]` makes no use assertion. |
| `not_used` | `[]` | The agent must not successfully load the skill; a failed attempt is permitted. |

For example, to check installation without requiring use:

```toml
[expected.skills]
installed = ["rust-formatting"]
used = []
```

An installed or used skill needs exactly one provider among the selected plugins. Negative assertions can name a skill with no provider; any named skill with multiple providers rejects the task. A skill cannot appear in both `installed` and `not_installed`, both `used` and `not_used`, or both `used` and `not_installed`. See [provider rules](evaluation-tasks.md#A-eval-task-skills) and [use defaults and contradictions](evaluation-tasks.md#A-eval-expectation-default).

Installation and use are checked separately. The [installation anchor](evaluation-evidence.md#A-eval-installation) defines a matching copy, and the [use-verdict anchor](evaluation-evidence.md#A-eval-use-verdict) defines what loaded, attempted, not observed, and unknown mean for these assertions.

## Validate a task

From the repository root, run:

```sh
cargo xtask agent-eval --check-tasks
```

This checks every task and grades any supplied solutions without a model or API key. A task without a solution can pass validation without demonstrating that its hidden checks can pass.

[Unknown fields](evaluation-tasks.md#A-eval-task-fields) are errors at every level of `task.toml`. Each [named list](evaluation-tasks.md#A-eval-task-lists) rejects duplicate entries. Resolve validation errors before spending a model session on the task.
