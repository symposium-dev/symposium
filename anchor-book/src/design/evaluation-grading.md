# Grading an evaluation

The agent's submission is input to the grader. The grader builds its own project from the trusted batch snapshot, imports the allowed edits, and runs the task's code checks there. Neither a passing agent exit nor the agent's own tests can substitute for those checks.

> **`A-eval-grading-copy`** (accepted): **Grading imports only editable submission paths into a fresh trusted project**
> Property: The grading copy starts with the batch's starter and fixtures. Editable submission files and directories replace the starter's corresponding editable content, including deletions and file/directory changes. Protected Cargo manifests and lockfiles, Cargo configuration, toolchain files, build scripts, and rustfmt configuration remain trusted even if an editable pattern reaches them. Other edits are reported and excluded from grading. A link or special file at or under an editable root invalidates the submission; one outside editable content is reported without being followed.
> Authority: `D-evaluation-anchors`
> - Criterion `replacement` [test]: Modify and delete editable files and change a file into a directory. Observe exactly those changes in the grading copy.
> - Criterion `protected` [test]: Edit the manifest, fixture, or a protected file inside an editable directory. Observe trusted inputs preserved and outside edits reported.
> - Criterion `links` [test]: Put a link inside editable content and observe an invalid submission. Put one outside and observe an outside-edit report without following it.

> **`A-eval-owned-content`** (accepted): **Grading excludes installed Symposium content only when it matches a trusted provider**
> Property: Before grading, the runner identifies installed skills and native bundles against the task's trusted plugin sources, including skills without explicit expectations. Only exact copies with the expected generated metadata are excluded as Symposium's additions. Altered payloads or metadata, extra entries, and linked copies remain submission edits. A delivered bundle and its cache cannot authenticate each other.
> Authority: `D-evaluation-anchors`
> - Criterion `exact` [test]: Run a trial that installs a skill, including an unasserted sibling. Observe the genuine installed copies excluded from grading.
> - Criterion `altered` [test]: Change installed skill bytes or metadata. Observe those changes retained in the grading submission.
> - Criterion `independent` [test]: Make matching changes to a delivered bundle and its cache. Observe that neither is accepted as trusted content.

> **`A-eval-grading-sandbox`** (accepted): **Each code check gets fresh writable scratch space and read-only grading inputs, without network or credentials**
> Property: Submission checks run through the grading sandbox with the project, fixtures, and hidden checks readable but not writable. Writable build and temporary directories are reset between commands, so one check's scratch files cannot affect the next. The grading policy grants no network access, and its environment carries no API credential. Readable ancestor Cargo, workspace, or rustfmt configuration that could alter grading is rejected before checks run.
> Authority: `D-evaluation-anchors`
> - Criterion `policy` [test]: Inspect the grading policy and environment. Observe read-only sources, writable scratch directories, no network, and no credential.
> - Criterion `reset` [test]: Leave files and permission changes in a check's scratch tree. Observe fresh writable scratch space for the next command.
> - Criterion `ambient` [test]: Place readable Cargo, workspace, or rustfmt configuration above the grading copy. Observe rejection.

> **`A-eval-check-order`** (accepted): **Grading builds first; a successful build is followed by library tests, each hidden check, and optional formatting**
> Property: A failed build skips all later checks. After a successful build, grading runs `cargo test --lib`, each hidden test as its own target, and `cargo fmt --check` when requested. A library-test failure does not skip hidden checks. Every code check that runs must pass for code success; an unconfirmed hidden-test result also fails. A command timeout remains a failed check. An infrastructure failure stops grading while preserving any completed checks.
> Authority: `D-evaluation-anchors`
> - Criterion `build` [test]: Make the submission fail to build. Observe later checks marked skipped.
> - Criterion `later-checks` [test]: Make library tests fail and observe the hidden checks still run. Enable and disable the formatting option and observe the corresponding command list.
> - Criterion `timeout` [test]: Exceed a code check's deadline and observe a timeout rather than a passing check.
> - Criterion `partial` [test]: Break grading infrastructure after a completed check. Observe an infrastructure error retaining the completed checks.

> **`A-eval-hidden-check`** (accepted): **Each hidden-check file must declare and run exactly one test**
> Property: Task validation requires at least one hidden-check file, with exactly one plain, runnable, top-level test per file. It rejects declarations that hide or duplicate tests. Grading checks the compiled target's listing and requires its final output to confirm exactly one passed test, none ignored or filtered. A successful process exit without that confirmation is unconfirmed and does not pass.
> Authority: `D-evaluation-anchors`
> - Criterion `declaration` [test]: Accept one ordinary test. Reject empty or multiple-test files, duplicate test attributes, and constructs that hide tests.
> - Criterion `execution` [test]: Grade a correct hidden test and observe a pass. Exit before its final summary or supply a partial fake summary and observe an unconfirmed result.

> **`A-eval-containment`** (accepted): **The runner stops before reading, cleaning, or grading a tree whose writers may still be running**
> Property: After a client run, filesystem evidence collection and grading require certainty that its writers stopped. Uncertain client containment records a failed `uncontained_session`, with no code or expectations, and prevents artifact retention. During grading, uncertain containment stops before scratch cleanup or another command. A timeout with confirmed containment remains a failed check and can be followed by later checks.
> Authority: `D-evaluation-anchors`
> - Criterion `client` [test]: Simulate lost client supervision and a timeout with an open descendant pipe. Observe no evidence gathering, grading calls, or artifact retention.
> - Criterion `grading` [test]: Simulate a grading timeout with uncertain containment. Observe no scratch reset or next command. Confirm containment and observe later checks remain possible.

The [outcome anchor](evaluation-results.md#A-eval-outcome) governs how submission failures and infrastructure failures contribute to a trial's result.
