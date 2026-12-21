# Reference: evaluating agent tasks

This page holds the precise rules behind [the skill evaluation RFD](./README.md). Read the RFD's walkthroughs first; this page assumes them.

## Task format

```text
evals/
  plugins/<name>/        # a Symposium plugin, offered through the trial's registry
  fixtures/<name>/       # a crate a task depends on, copied in read-only
  tasks/<name>/
    task.toml
    starter/             # project copied into each trial
    checks/              # hidden tests, one file per test
    solution/            # optional; files copied over the starter
```

`task.toml` fields:

| Field | Default | Meaning |
|---|---|---|
| `kind` | required | `regression` or `capability`. |
| `plugins` | `[]` | Plugins from `evals/plugins/` placed in the trial's registry. |
| `fixtures` | `[]` | Crates from `evals/fixtures/` copied to `<run>/fixtures/`, read-only. |
| `editable` | `["src/**"]` | The only paths taken from the submission for grading. |
| `fmt_check` | `false` | Run `cargo fmt --check` on the grading copy. |
| `prompt` | required | Sent to the client unchanged. |
| `expected_output` | optional | A human-readable description of success; not graded. |
| `[expected] hooks` | `[]` | Plugin hooks that must leave a successful record. |
| `[expected.skills] installed` | `[]` | Skills that must be installed during the session. |
| `[expected.skills] not_installed` | `[]` | Skills that must not be installed. |
| `[expected.skills] used` | `installed` minus `not_used` | Skills the agent must successfully load. `[]` makes no claim. |
| `[expected.skills] not_used` | `[]` | Skills the agent must not load. |

`--check-tasks` rejects a task when:

- a skill appears in both `installed` and `not_installed`, or both `used` and `not_used`;
- a skill in `used` also appears in `not_installed`;
- a `checks/` file does not hold exactly one test, or a named plugin or fixture does not exist;
- a plugin holds a link or special file, which a trial cannot copy, or its `Symposium.toml` does not match the plugin schema;
- an expected hook is declared by none of the task's plugins or by more than one, runs on an event that is not one of Symposium's, or is limited to one agent by `agent` or `format`, since a task runs on every client;
- a skill in `installed` or `used` is provided by none of the task's plugins, or any named skill is provided by more than one, since sync would then install neither under its own name. A plugin provides the skills its `[[skills]] source.path` groups hold, or, without a `Symposium.toml`, the `SKILL.md` at its root; a skill is named by its frontmatter `name`, and must be one Symposium would load. A source must be a directory inside the plugin.

Fixture crates are not workspace members and have no `skills/` directory, so the only way their rule reaches the agent through Symposium is a registry plugin.

## Preparing a trial

All batches live under one evaluation root:

```text
<eval-root>/<batch>/
  inputs/                        # the batch's one copy of the task, fixtures, and plugins
  tools/
    common/                      # staged clients, readable by every trial
    symposium/                   # staged symposium, readable by Symposium trials only
  trial-1-with-symposium/        # <run>
    home/         # HOME for every process in the trial
    project/      # copy of the starter
    fixtures/     # read-only copies of the task's fixture crates
    bin/          # links to staged tools: the client, sh, and (Symposium only) symposium
    cargo-home/   # CARGO_HOME, empty at start
    tmp/          # TMPDIR
    evidence/     # EVAL_EVIDENCE_DIR and SYMPOSIUM_HOOK_TRACE, outside the project
    registry/     # the task's plugins (Symposium configuration only)
```

A batch copies its task, with the task's fixtures and plugins, into `inputs/` once, laid out as `evals/` is. Every trial and grading copy is made from it, and `content_hash` is its digest, so a change to `evals/` during a batch reaches no trial and the hash names what every trial ran. No trial can read `inputs/`, which holds the hidden checks.

`content_hash` is the SHA-256 of `inputs/` encoded as follows: the bytes `symposium-eval tree v1\n`, then each entry under `inputs/`, sorted by the bytes of its `/`-joined relative path, as one kind byte (`d` for a directory, `f` for a file), the path's length as a little-endian `u64` and its bytes, and, for a file, its length as a little-endian `u64` and its bytes. A link or special file makes the digest fail. The `symposium` `sha256` is of the staged binary's bytes alone.

The executables a trial runs are **staged** once per batch: the client into `tools/common/` (a single binary for native installs; for npm installs, the package directory and the Node.js runtime), and the `symposium` under evaluation into `tools/symposium/`. They are copied, not linked: on Linux, `srt` matches read rules by the name a path is opened under, so a link to a client under the developer's home would not launch. Staging also fixes the binaries for the whole batch, and their hashes go into each result.

Claude Code (`~/.claude`), Codex (`~/.codex`), and Symposium (`~/.symposium`) keep their configuration and state under the home directory, so pointing `HOME` (and `USERPROFILE` on Windows) at `<run>/home` gives each trial fresh state.

The client starts with a cleared environment holding only `HOME`, `PATH`, `TMPDIR`, `CARGO_HOME`, `EVAL_EVIDENCE_DIR`, `SYMPOSIUM_HOOK_TRACE`, and the model API key's variable, which inside the sandbox holds a sentinel rather than the key (see below). `PATH` is, in order:

1. `<run>/bin`;
2. the active toolchain's own `bin/` directory (the directory of `rustup which cargo`), which holds only Rust tools;
3. the system directories (`/usr/bin`, `/bin`), which hold the linker and the tools the client needs.

The developer's `~/.cargo/bin` is never on `PATH`, since it can hold their own `symposium`.

In the Symposium configuration, the runner copies the task's plugins into `<run>/registry`, writes this config, and runs `symposium init --add-agent <client>`:

```toml
auto-sync = true
hook-scope = "global"
auto-update = "off"

[defaults]
symposium-recommendations = false
user-plugins = false

[[registry]]
name = "eval"
path = "<run>/registry"
```

`init` registers hooks without syncing. Global scope matters: project-scoped hooks only exist after a sync, which would install skills before the behavior under test. The prompt never mentions Symposium, and telemetry stays at its default (off).

Before launch, the runner checks that the skill directory is empty and that the client's machine-wide managed-settings locations are empty. For a baseline, it also checks that `symposium` resolves nowhere on `PATH` and that there is no `~/.symposium` and no Symposium entry in the client's hook or MCP configuration. A failed check is a setup failure.

The starter has no git history, so one trial cannot read another's work through it. Each trial starts a new conversation. The real API key never enters the sandbox: `srt` masks it (`credentials.envVars` with `mode: "mask"`), so the client and every tool the agent starts see a sentinel, and `srt`'s proxy, outside the sandbox, substitutes the key only into requests to the model API host over TLS it terminates and re-encrypts to a verified upstream. The key is never retained. The runner refuses clients older than a pinned minimum version, since hook and transcript formats change between versions.

## Isolation

### What "without Symposium" means

`symposium` stays installed on the developer's machine throughout. "Without Symposium" means no process in the trial can reach it. Nothing is installed or uninstalled between configurations.

|                                     | Without Symposium | With Symposium                    |
| ----------------------------------- | ----------------- | --------------------------------- |
| `<run>/bin/symposium`            | absent            | link to the staged binary         |
| Staged binary in `tools/symposium/` | unreadable        | readable                          |
| Hooks in `<run>/home`               | none              | registered by `symposium init` |
| Developer's installed copies        | unreadable        | unreadable                        |

Symposium registers its hooks as `symposium hook <agent> <event>`, a bare name the client resolves on `PATH`. The trial's `PATH` holds no developer directories, and `srt` makes the developer's home unreadable, so an installed copy cannot be reached by any path.

### Enforced: `srt`

[`srt`](https://github.com/anthropics/sandbox-runtime) is the open-source sandbox runtime Claude Code's own sandbox is built on, packaged as a command that wraps a program and every process it starts. It uses Seatbelt on macOS and bubblewrap on Linux. The runner pins an `srt` version, records it in each result, and launches each client as `srt --settings <run>/srt.json <client> ...`.

`srt` reads are deny-then-allow: everything is readable unless a `denyRead` region covers it, and `allowRead` reopens paths inside a denied region. Writes and network are denied unless allowed. The runner generates this policy per trial and keeps it with the results:

```json
{
  "filesystem": {
    "denyRead": ["<user data roots>", "<eval-root>", "<symposium checkout>"],
    "allowRead": ["<run>", "<batch>/tools/common", "<toolchain>"],
    "allowWrite": ["<run>/project", "<run>/home", "<run>/cargo-home", "<run>/tmp", "<run>/evidence"]
  },
  "network": {
    "allowedDomains": ["<the client's model API host>"]
  }
}
```

The denied regions are:

- **user data roots**: every user's home and the usual mount points (`/home`, `/root`, `/mnt`, `/media` on Linux; `/Users` and `/Volumes` on macOS);
- **the evaluation root**, so other trials and earlier batches are unreadable;
- **the Symposium checkout**, which holds `evals/`, so hidden tests, solutions, and other tasks' plugins are unreadable.

A Symposium trial's policy also lists `<batch>/tools/symposium` in `allowRead`; a baseline's never does. Everything else stays readable, notably the system directories and shared temporary directories outside the evaluation root. A machine with user data elsewhere needs those paths added to `denyRead`, which the runner accepts as configuration.

Because `srt` is the boundary, each client's own sandbox is off inside it and the client runs without permission prompts: Claude Code with `--permission-mode bypassPermissions`, Codex with `--sandbox danger-full-access`. Both clients document those modes for environments that are already isolated. Inside `srt`, prompts would only duplicate the boundary, and in non-interactive mode they would stop the agent from running `cargo test`.

Enforced mode is the default on macOS and Linux and requires `srt` and its dependencies (`ripgrep`, plus `bubblewrap` and `socat` on Linux). Only enforced trials are compared.

### Exploratory: without `srt`

When `srt` is unavailable, or on Windows until its support leaves alpha, `--exploratory` runs trials inside each client's own sandbox, as restrictive as it allows:

- **Claude Code**: through `--settings`, `sandbox.enabled`, `failIfUnavailable`, `allowUnsandboxedCommands: false`, `filesystem.denyRead` for the developer's home with `allowRead` for the trial and toolchain, `allowWrite` for `<run>/cargo-home`, and `permissions.blockReadsOutsideWorkingDirectories`, with `--permission-mode acceptEdits`.
- **Codex**: `--sandbox workspace-write`, with `<run>/cargo-home`, `<run>/home`, and `<run>/evidence` as `sandbox_workspace_write.writable_roots`. Codex documents no way to restrict reads.

An escape audit scans each transcript for paths outside the trial and for any `symposium` call in a baseline. It parses command text, so it can be evaded and an empty audit proves nothing; that is why exploratory results are labeled and never compared. In enforced mode, the same audit runs as a secondary check.

## Running the client

Both adapters run, in enforced mode:

```sh
srt --settings "$RUN/srt.json" claude -p "$PROMPT" --output-format stream-json --verbose \
  --model "$MODEL" --permission-mode bypassPermissions
srt --settings "$RUN/srt.json" codex exec --json --model "$MODEL" \
  --sandbox danger-full-access --skip-git-repo-check --dangerously-bypass-hook-trust "$PROMPT"
```

Codex runs a hook only after it is trusted. The trial's fresh home contains no hooks except Symposium's, so `--dangerously-bypass-hook-trust` applies to exactly those, for that one invocation. Codex requires a git repository unless told otherwise, hence `--skip-git-repo-check`.

A missing completion event or a client-reported error is a client error, even when the process exits 0. When the agent's deadline expires, the runner kills the process tree, including any hooks, and keeps whatever evidence exists.

## Grading the code

The runner first keeps the submission as the agent left it, then builds a **grading copy**: a fresh copy of the starter and fixtures from `evals/`, with only the `editable` paths taken from the submission.

- Within `editable`, the submission replaces the starter exactly: the starter's editable files are removed first, so a file the agent deleted stays deleted.
- Only regular files and directories are accepted. A symlink or special file under an editable path invalidates the submission, which is a failed trial. Every destination is checked to resolve inside the grading copy before it is written.
- Edits outside `editable` are listed in the result and never graded.

Grading runs under `srt` with its own fresh writable paths, read-only fixtures, no network, and no credentials. The project, fixtures, and hidden checks are read-only to the submission, and every step starts from an empty build and temporary directory, so code the agent wrote cannot change a later check. Within one check it runs in the check's own process, so it could in principle forge that check's output; the agent never sees the hidden checks. Then, in order:

1. `cargo build`. If it fails, the trial fails and the remaining checks are skipped.
2. `cargo test --lib`, however many tests the agent wrote.
3. Each hidden test, as an explicit target (`cargo test --test <name>`). It must pass, and exactly one test must have run, with none ignored or filtered out.
4. `cargo fmt --check`, when `fmt_check` is set.

Every step has a deadline. A failure is either the submission's or the runner's:

- **Submission failure**: the code does not build, a test fails or crashes, or a test exceeds its deadline. The trial fails.
- **Grading infrastructure error**: the sandbox could not launch, a fixture was unavailable, or the runner could not collect results. The trial is excluded and reported, and its kept submission can be graded again.

## Expectations

An expectation is the task author's assertion, in `[expected]`. Claim findings call the three answers `satisfied`, `contradicted`, and `unknown`; the outcome boundary maps them directly to `pass`, `fail`, and `inconclusive`. Inconclusive means the evidence cannot decide, and it is never silently turned into a pass or a fail. Expectations apply to the Symposium configuration only.

### Skills installed

The evaluator observes the client skill namespace once and reuses that observation for every expected skill. It retains every marked copy that can belong to each skill, whether it matched the trusted plugin source, and whether the candidate namespace was completely observed. Candidate paths are relative to the retained `submission/`. A linked or non-directory path component, unreadable entry, unidentified hashed copy, unrepresentable name, or observation bound becomes a named completeness gap rather than being treated as absence.

`installed` passes when any observed copy matches the plugin source in `evals/`. It fails after a complete observation when the copy differs or no copy exists, and is inconclusive when a gap could have hidden a match or the required source was unavailable. Trusted-source availability is separate from destination completeness: an unreadable or over-limit source cannot make a readable candidate namespace incomplete. The source is prepared once within entry and content bounds, and all candidate comparisons share their own entry and content budgets. Preparation omits the git cache's top-level `.symposium-cache-meta.json`, which production sync treats as bookkeeping rather than skill content; the same file in an installed candidate remains an extra entry. `not_installed` passes only after a complete observation finds no copy; any identified candidate fails it. Positive evidence settles either assertion even when another candidate has a gap. The result retains all observations and gaps, not only those that settled the finding.

Grading reuses that bounded namespace to discover loose copies when deciding which copies are wholly Symposium's; compiled bundle roots have their own bounded enumeration. Its stricter check shares one entry and content budget across both forms. A copy that cannot be verified within the budget is left among the agent's edits rather than trusted or excluded from grading.

### Skills used

The adapter retains attributable load attempts and whether its transcript record is complete. From those observations, the evaluator derives one finding per expected skill:

- `loaded`: a successful `Skill` tool call naming it, or a successful read of its installed `SKILL.md`;
- `attempted`: such a call that failed or was denied;
- `not_observed`: neither appears in a transcript the adapter fully interpreted;
- `unknown`: a relevant call has no attributable result, or the observation record is incomplete. The result names the attempt or evidence gap that prevented a conclusion.

| Assertion  | pass                          | fail                        | inconclusive |
| ---------- | ----------------------------- | --------------------------- | ------------ |
| `used`     | `loaded`                      | `attempted`, `not_observed` | `unknown`    |
| `not_used` | `not_observed`, `attempted`   | `loaded`                    | `unknown`    |

A failed or denied attempt never delivered the skill's content, so it satisfies `not_used`; it is still reported. `not_observed` is permitted only when the adapter reached a terminal event and nothing could have hidden a relevant call. A client could supply a skill in a way its adapter does not see, so each adapter documents what it detects.

### Synchronization and hooks

Every Symposium trial also requires:

- the skill directory was empty before launch;
- a `SessionStart` hook trace with a successful exit;
- Symposium recorded a successful sync for the project (it records one only after a sync succeeds).

A missing `SessionStart` invocation fails. Evidence too incomplete to tell whether a sync completed is inconclusive. Auto-sync failures do not fail the agent's session, so a successful client exit is not evidence that a sync happened.

Each hook in `[expected] hooks` must leave at least one successful record. `Stop` can fire more than once, so its first record is the one checked.

### What the evidence can and cannot show

Hook records, hook traces, and installed skills are written by processes inside the trial: Symposium's hooks, which the client starts. The same boundary that lets them write lets the agent write there too, so the agent could, in principle, alter a record, edit an installed skill, or change the hook configuration. They are supporting evidence, cross-checked from outside the trial:

- installed skill contents are compared with the plugin in `evals/`, which the trial cannot read or write;
- the client's hook and Symposium configuration are snapshotted after `init` and compared after the trial, and any change is recorded;
- the transcript, captured from the client's output stream rather than from a file, is the primary record of what the agent did: the file edits and shell commands it asked for through the client's tools. Not every effect of a command shows in its text (a variable, a glob, a script), so the transcript can show a write to `evidence/` or `home/`, but not prove there was none.

A hook record contradicted by the transcript, including more records than the transcript shows runs of the hook's event, a tool call that wrote to the evidence or a command that names it, or a changed configuration, makes the affected expectations inconclusive. These checks do not catch an agent that, through a script, both writes a record and stops the hook's own record from being written. Independently verified hook execution would need a recording channel outside the agent's writable paths; that is follow-up work if tampering is ever observed.

## Outcomes and counting

A trial can succeed only if its client session completed. A timeout or client error is a failure even when the code it left would pass, and so is a session the runner lost hold of or whose ending its transcript cannot show, since it did not complete either. Its code is still graded and reported when process containment is certain, and a grading infrastructure error during it does not move the trial out of the count. When the runner cannot prove every writer stopped, it records an `uncontained_session` failure without inspecting configuration, collecting filesystem evidence, or grading the submission; `code` and `expectations` are then `null`. For a completed trial:

| Kind       | Succeeds when                                  | Inconclusive when                                               |
| ---------- | ---------------------------------------------- | --------------------------------------------------------------- |
| Regression | Every code check and every expectation passes. | An expectation is inconclusive and nothing failed.              |
| Capability | Every code check passes.                       | Never. Expectations are reported but do not decide the outcome. |

A missing hook or skill is a Symposium failure, not a point in the baseline's favor.

Each planned trial ends in exactly one place:

| Count                           | Meaning                                                                                |
| ------------------------------- | -------------------------------------------------------------------------------------- |
| setup failures                  | the trial never launched its client                                                    |
| cancelled                       | the batch stopped before the trial ran                                                 |
| isolation exclusions            | the client launched, but the trial violated isolation                                  |
| grading exclusions              | the trial completed, but grading needed to decide it hit an infrastructure error       |
| succeeded, failed, inconclusive | everything else, by outcome                                                            |

```text
planned  = setup failures + cancelled + started
eligible = started - isolation exclusions - grading exclusions
         = succeeded + failed + inconclusive
```

For each configuration, `benchmark.json` reports:

- **success rate**: succeeded divided by eligible, or `null` with no eligible trials, never 0 or 1. For regression tasks, the succeeded, failed, and inconclusive counts are reported alongside;
- **setup failures, cancellations, and exclusions**, by cause;
- **pass_all**: whether every eligible trial succeeded, or `null` with none;
- **observed loads**, per skill;
- **cost**: mean tokens (input, output, and cache) and mean agent time, over eligible trials and over succeeded trials, each with its own count of contributing trials, since a client may report time but not tokens. Agent time excludes setup and grading. Usage a client does not report is `null` and left out of the means;
- **delta**: the Symposium configuration minus the baseline, for each rate and mean.

The order of configurations alternates between rounds (baseline first, then Symposium first, and so on). Failed trials are never retried or discarded; a rerun is a new batch.

## Retained results

```text
results/store-durability/claude/<batch>/
  benchmark.json
  trial-1-without-symposium/
    result.json
    srt.json
    submission/          # the project as the agent left it
    grading/             # the grading copy's output
    transcript.jsonl
    response.txt
    stderr.log
  trial-1-with-symposium/
    ...                  # as above, plus:
    hook-trace.jsonl
    evidence/
    sync-records/       # bounded raw state.json files used by sync_recorded
    symposium.log
```

The two hook JSONL files are retained with the same 64 MiB bound used by their
observers. An unsafe, unreadable, or over-bound optional log is omitted and named in
`retention-skipped.txt`; retention never follows it through a link. This keeps the raw
bytes needed to explain malformed-line gaps without letting agent-written evidence
make result collection unbounded.

A trial's `result.json`. `schema_version` changes only when a field is removed or changes meaning; new fields are added without it, so a reader ignores fields it does not know. What a trial always has is always present. A phase's output (`session`, `code`, `expectations`) is `null` exactly when the trial stopped before it, and `reached` says where it stopped and, before launch, why (`{"phase": "prelaunch", "error": "..."}`). A value a phase reached but could not know has its own variant, such as `"usage": {"status": "unknown"}`, never `null`. A concern's `reason` is a stable code; its `detail` is for people. `order` arrives with repeated trials and `audit_findings` with the escape audit, each an added field.

```json
{
  "schema_version": 2,
  "task": { "name": "store-durability", "kind": "capability", "content_hash": "<sha256 of the batch's inputs/, encoded as in Preparing a trial>" },
  "client": { "name": "claude", "version": "<version>" },
  "model": { "name": "<model as requested>", "settings": {}, "reported": "<model the client says it ran>" },
  "mode": "with-symposium",
  "trial": 3,
  "order": 2,
  "symposium": { "version": "<symposium --version>", "sha256": "<binary hash>", "revision": "<git sha or null>" },
  "os": "<os and arch>",
  "toolchain": "<rustc version>",
  "deadlines_secs": { "setup": 120, "agent": 600, "grading": 300 },
  "isolation": { "mode": "enforced", "srt_version": "<version>", "audit_findings": [], "config_changes": [] },
  "reached": { "phase": "graded" },
  "outcome": { "result": "succeeded" },
  "session": {
    "ended": { "status": "completed", "error": null },
    "elapsed_secs": 94.2,
    "usage": { "status": "reported", "input_tokens": 30100, "output_tokens": 4100, "cache_read_tokens": 7000, "cache_write_tokens": 0 },
    "skill_loads": {
      "completeness": { "status": "complete", "ending_line": 22 },
      "attempts": [
        {
          "skill": "fixture-store",
          "method": "skill_tool",
          "result": "succeeded",
          "source": { "call_line": 17, "result_line": 18 }
        }
      ]
    },
    "hooks": {
      "status": "reported",
      "observed_events": ["SessionStart", "Stop"],
      "completeness": { "status": "complete", "ending_line": 22 },
      "runs": [
        {
          "event": "SessionStart",
          "result": { "status": "succeeded", "exit_code": 0 },
          "source": { "started_line": 1, "response_line": 2 }
        },
        {
          "event": "Stop",
          "result": { "status": "succeeded", "exit_code": 0 },
          "source": { "started_line": 20, "response_line": 21 }
        }
      ]
    },
    "tool_activity": {
      "completeness": { "status": "complete", "ending_line": 22 },
      "observations": [
        {
          "kind": "file_mutation",
          "path": {
            "status": "readable",
            "reported": "src/lib.rs",
            "resolved": "/trial/project/src/lib.rs"
          },
          "result": "succeeded",
          "source": { "call_line": 19, "result_line": 20 }
        }
      ]
    }
  },
  "code": {
    "status": "graded",
    "build": "pass",
    "cargo_test_lib": "pass",
    "hidden": { "settings_persist": "pass" },
    "cargo_fmt_check": null,
    "edits_outside_editable": []
  },
  "expectations": {
    "skills": {
      "fixture-store": {
        "installed": {
          "status": "satisfied",
          "ruleset_version": 1,
          "proof": {
            "status": "satisfied",
            "kind": "rule",
            "rule": "matching_copy_satisfies_installed",
            "premises": [
              {
                "status": "satisfied",
                "kind": "namespace_finding",
                "finding": "matching",
                "premises": [
                  {
                    "kind": "evidence",
                    "source": {
                      "kind": "observation",
                      "source": "submission/.claude/skills/fixture-store/skills/fixture-store"
                    }
                  }
                ]
              }
            ]
          },
          "comparison_basis": { "status": "available" },
          "observations": [
            {
              "source": "submission/.claude/skills/fixture-store/skills/fixture-store",
              "comparison": "matching"
            }
          ],
          "completeness": {
            "status": "complete",
            "source": "submission/.claude/skills"
          }
        },
        "used": {
          "status": "satisfied",
          "ruleset_version": 1,
          "proof": {
            "status": "satisfied",
            "kind": "rule",
            "rule": "successful_load_satisfies_use",
            "premises": [
              {
                "status": "satisfied",
                "kind": "load_finding",
                "finding": "loaded",
                "premises": [
                  {
                    "kind": "evidence",
                    "source": {
                      "kind": "attempt",
                      "call_line": 17,
                      "result_line": 18
                    }
                  }
                ]
              }
            ]
          }
        }
      }
    },
    "hooks": {
      "observations": [],
      "completeness": {
        "status": "complete",
        "source": "evidence/hook-records.jsonl"
      },
      "expectations": {}
    },
    "sync": {
      "hook_trace": {
        "observations": [
          {
            "source": "hook-trace.jsonl",
            "line": 1,
            "event": "SessionStart",
            "agent": "claude",
            "exit_code": 0
          }
        ],
        "completeness": {
          "status": "complete",
          "source": "hook-trace.jsonl"
        }
      },
      "session_start": {
        "status": "satisfied",
        "ruleset_version": 1,
        "proof": {
          "status": "satisfied",
          "kind": "rule",
          "rule": "successful_call_satisfies_hook",
          "premises": [
            {
              "status": "satisfied",
              "kind": "log_finding",
              "finding": "succeeded",
              "premises": [
                {
                  "kind": "evidence",
                  "source": {
                    "kind": "observation",
                    "source": "hook-trace.jsonl",
                    "line": 1
                  }
                }
              ]
            }
          ]
        }
      },
      "sync_recorded": {
        "status": "satisfied",
        "ruleset_version": 1,
        "proof": {
          "status": "satisfied",
          "kind": "rule",
          "rule": "matching_record_satisfies_sync",
          "premises": [
            {
              "status": "satisfied",
              "kind": "cache_finding",
              "finding": "recorded",
              "premises": [
                {
                  "kind": "evidence",
                  "source": {
                    "kind": "record",
                    "source": "sync-records/store-durability-a/state.json"
                  }
                }
              ]
            }
          ]
        },
        "observations": [
          {
            "kind": "successful",
            "source": "sync-records/store-durability-a/state.json",
            "root": "/trial/project"
          }
        ],
        "completeness": { "status": "complete", "source": "sync-records" }
      }
    }
  }
}
```

`session.skill_loads` is the adapter's observation before an expectation interprets it. A complete record names the terminal line that closes the search. An incomplete record instead contains `gaps`, each with a stable reason such as `transcript_damaged`, `session_end_missing`, `unattributed_attempt`, `unreadable_attempt`, `opaque_tool`, or `unrecognized_tool`, plus a line when one is known. Attempts and gaps remain in the session record even when another attempt settles the finding.

`session.hooks` is the client-owned record of hook dispatch. A client that cannot report hooks records `unsupported`. A reporting client names the events for which it promises complete coverage, retains each run's start and response lines, and records ordered gaps instead of collapsing damaged or unfinished output into a boolean. Stable gap reasons distinguish unavailable or damaged input, a provenance mismatch, a missing session end, an unattributed, unpaired, or unreadable run, and the observation limit. The evaluator derives one finding per event from this record; filesystem hook traces, sync records, and plugin records consume that finding as a cross-check. Unknown event names and outcomes are retained for diagnosis within a fixed bound.

A claim proof retains the deciding rule, its domain finding, and the exact observations or gaps behind that finding. Only derivation steps have statuses; evidence is a known, status-free leaf, even when it explains why a step's result is unknown. An `attempted` skill finding cites both the failed attempt and terminal line, because the latter proves no later successful load was hidden. Hook and installation proofs likewise retain the exact observation, complete scan, or ordered gaps, followed by any outside integrity checks. Claim identity is retained inside the finding, and report keys are derived from it rather than parallel metadata, so a proof cannot be relabelled after derivation.

`session.tool_activity` is the corresponding ordered record of file-mutation and shell-command calls used to cross-check agent-writable evidence. Each observation retains its call and result lines. File paths keep both the reported spelling and a lexical resolution against the call's working directory; shell commands keep a bounded prefix and their original byte length. Completeness is a terminal line or ordered gaps for unavailable or damaged input, a missing session end, an unattributed call, an unreadable command, an opaque or unrecognized tool, or the observation limit. The cross-check rules consume this record without decoding the transcript again, and `result.json` retains it before those rules interpret it.

`hooks` and `sync.hook_trace` are the corresponding observations from the task plugins' record log and Symposium's hook trace. Each readable JSONL line retains its source and line number. Their completeness becomes incomplete, with ordered gaps, when a line or file cannot be read reliably or the structured-entry bound is reached. Hook expectations and `sync.session_start` then name the exact observations, complete scan, or gaps from which their findings were derived. The same parsed plugin record log supplies every hook expectation and the record count used by the transcript cross-check.

`sync.sync_recorded` likewise keeps the cache observations separate from the claim derived from them. Its proof retains the rule, the inferred cache finding, and the record, complete scan, or evidence gaps supporting that finding. If an outside observation contradicts or weakens the agent-writable cache evidence, the same proof retains an `evidence_integrity` step and leaves the claim `unknown`; the step names the derived reason, and its status-free leaf keeps the hook record, tool activity, or config change from which that reason was inferred. There is no second concern-based verdict beside the proof. Source paths are relative to the retained trial result. Readable `state.json` files used by the finding are copied under `sync-records/`; gaps name either the attempted path there or that collection's root when no exact entry can be represented.

Each `installed` or `not_installed` record likewise retains all candidate copies before the assertion interprets them. `comparison_basis.status` says whether comparing against a trusted task source was available, unavailable, or not required; an unavailable basis also records whether no source was provided, it was unreadable, or its entry or content limit was reached. Each observation names its path under retained `submission/` and whether its content matched, differed, or was not compared. Completeness describes only the destination: either the fully scanned skill namespace or ordered gaps for linked, unreadable, unidentified, entry-limit, content-limit, or unrepresentable entries. The proof retains the assertion rule and the namespace finding, whose status-free leaves name the matching or present copies, the complete scan that established absence, or the source or destination gaps that made the finding unknown. An outside observation that contests the agent-writable namespace becomes an `evidence_integrity` derivation in the same proof and leaves the root `unknown`; there is no second concern-based verdict.

The batch's `benchmark.json`:

```json
{
  "task": "store-durability",
  "client": "claude",
  "isolation": "enforced",
  "configurations": {
    "without-symposium": {
      "planned": 5, "setup_failures": 0, "cancelled": 0, "started": 5,
      "excluded": { "isolation": 0, "grading": 0 },
      "eligible": 5, "succeeded": 2, "failed": 3, "inconclusive": 0,
      "success_rate": 0.4, "pass_all": false,
      "cost": {
        "eligible": { "tokens": { "mean": 38900, "trials": 5 }, "agent_secs": { "mean": 81, "trials": 5 } },
        "succeeded": { "tokens": { "mean": 44100, "trials": 2 }, "agent_secs": { "mean": 92, "trials": 2 } }
      }
    },
    "with-symposium": {
      "planned": 5, "setup_failures": 0, "cancelled": 0, "started": 5,
      "excluded": { "isolation": 0, "grading": 0 },
      "eligible": 5, "succeeded": 4, "failed": 1, "inconclusive": 0,
      "success_rate": 0.8, "pass_all": false,
      "observed_load": { "fixture-store": { "loaded": 4, "attempted": 0, "not_observed": 1, "unknown": 0 } },
      "cost": {
        "eligible": { "tokens": { "mean": 35100, "trials": 5 }, "agent_secs": { "mean": 70, "trials": 5 } },
        "succeeded": { "tokens": { "mean": 36000, "trials": 4 }, "agent_secs": { "mean": 72, "trials": 4 } }
      }
    }
  },
  "delta": { "success_rate": 0.4 }
}
```

## The runner in code

The runner lives in `xtask` and is synchronous: trials run one after another and only spawn subprocesses, so async would add a runtime without adding concurrency. It reuses `symposium-testlib`'s fixture preparation and hook trace types, but adds its own two setup modes instead of routing through `with_fixture`, whose unconditional `init` and `sync` are exactly what this evaluation must avoid. Each trial's environment is set on the client's `Command`, never on the runner's own process.

`Err` means the runner itself broke, such as a full disk. Everything that can go wrong in a trial is an outcome. A trial allocates its result directory first and finalizes a result on every path, so no failure loses evidence:

```rust
fn run_trial(
    task: &Task,
    client: &impl ClientRunner,
    plan: &TrialPlan,
) -> anyhow::Result<TrialResult> {
    let mut result = TrialResult::started(task, plan, ResultDir::create(plan)?);

    let run = match RunDir::prepare(task, plan, plan.setup_deadline) {
        Ok(run) => run,
        Err(err) => return result.finalize_setup_error(err),
    };
    result.execution = client.run(run.env(), task.prompt(), plan.agent_deadline);
    result.grading = grade(task, &run, plan.grading_deadline);

    // `run` is still alive here, so its evidence is copied before the directory is removed.
    result.finalize(run)
}
```

`grade` returns a value, not a `Result`: a submission that fails or hangs produces failed checks, and only an infrastructure problem becomes `Grading::InfrastructureError`.

A client adapter only builds its command line. Isolation lives in `RunEnv`, whose `command` clears the environment, sets the trial's `HOME`, `PATH`, and working directory, and wraps the program in `srt`, so adding a client means adding one small adapter:

```rust
pub trait ClientRunner {
    fn run(&self, env: &RunEnv, prompt: &str, deadline: Duration) -> Execution;
}
```

Everything except the model call is testable without a client or API key. For example, the guarantee behind "without Symposium":

```rust
#[test]
fn baseline_cannot_reach_cargo_agents() -> anyhow::Result<()> {
    let opts = RunOpts::for_test();
    let task = Task::load(&opts.evals_root, "store-durability")?;
    let run = RunDir::prepare(&task, &opts.plan(Mode::WithoutSymposium), opts.setup_deadline)?;

    let status = run
        .env()
        .command("sh")
        .args(["-c", "command -v symposium || cat \"$DEVELOPER_CARGO_BIN/symposium\""])
        .env("DEVELOPER_CARGO_BIN", opts.developer_cargo_bin())
        .status()?;
    assert!(!status.success());
    Ok(())
}
```

The second half of that command reads the developer's copy by absolute path, which `srt` must refuse.
