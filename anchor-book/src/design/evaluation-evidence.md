# Evaluation evidence

Code checks answer whether the submitted code passes the task. Expectations answer separate questions: did Symposium sync, did it install the skill, did the agent load it, and did the requested hook run? A skill being present alone cannot answer all of them.

> **`A-eval-completion`** (accepted): **A client session completes only with a matching completion event and a successful process exit**
> Property: The adapter binds the transcript to the requested session and client version. A foreign transcript is an isolation mismatch. A timeout, a reported client error, an unreadable transcript, or losing supervision cannot establish completion. Exit zero without a completion event is a client error; a failed exit remains an error even after a completion event. A process that never introduced the requested session can be reported as not launched.
> Authority: `D-evaluation-anchors`
> - Criterion `completion` [test]: Compare a completed session with exit zero, exit zero without a completion event, and a failed exit after a completion event. Only the first completes.
> - Criterion `identity` [test]: Supply another session's transcript or another client version. Observe an isolation mismatch.
> - Criterion `not-started` [test]: Let the wrapper exit without a session introduction. Observe a not-launched session rather than a completed trial.

> **`A-eval-installation`** (accepted): **An installed-skill expectation requires a Symposium-marked copy matching the trusted source**
> Property: An `installed` assertion passes on a matching loose copy or native-bundle payload bearing Symposium's marker. `not_installed` passes when no copy is present. An unmarked or changed copy does not satisfy `installed`. If no matching copy is found and a possible copy cannot be inspected, the assertion is inconclusive, including `not_installed`.
> Authority: `D-evaluation-anchors`
> - Criterion `matching` [test]: Inspect matching marked loose and native-bundle copies, then unmarked and changed copies. Only matching marked content satisfies installation.
> - Criterion `uncertain` [test]: Make a possible copy unreadable or unidentifiable. Observe inconclusive absence unless a known matching copy settles installation.

> **`A-eval-load`** (accepted): **A successful Claude Skill call or Read of the installed skill establishes a load; otherwise incomplete evidence remains unknown**
> Property: The adapter pairs calls with their results, including subagent calls. Apply these rules per skill in order: a successful `Skill` call naming it or a `Read` of its bound installed `SKILL.md` establishes loaded, even beside later transcript damage; otherwise incomplete or unresolved evidence means unknown; otherwise a failed or denied matching call means attempted; otherwise the skill is not observed. Reads from unrelated copies do not count, and shell commands such as `cat SKILL.md` are outside this detector.
> Authority: `D-evaluation-anchors`
> - Criterion `loaded` [test]: Replay successful Skill and installed-file Read calls, including a subagent call. Observe a load for the named skill.
> - Criterion `path` [test]: Read an unrelated bundle or a loose decoy for a skill bound to a native bundle. Observe that it does not load the genuine skill.
> - Criterion `uncertainty` [test]: Compare a failed call, a complete session without a load, and a truncated session without a result. Observe attempted, not observed, and unknown respectively. Missing results or ambiguous call IDs cannot establish a load.
> - Criterion `known-load` [test]: Observe a successful load and then damage the transcript. The load remains known.

> **`A-eval-use-verdict`** (accepted): **Used requires a successful load; not_used permits a failed attempt; unknown use is inconclusive for both**
> Property: For `used`, loaded passes, attempted or not observed fails, and unknown is inconclusive. For `not_used`, loaded fails, attempted or not observed passes, and unknown is inconclusive. The result retains the observed load state separately from the assertion verdict.
> Authority: `D-evaluation-anchors`
> - Criterion `used` [test]: Decide `used` against all four load states and observe the stated verdicts.
> - Criterion `not-used` [test]: Decide `not_used` against all four load states and observe the stated verdicts.

> **`A-eval-sync-evidence`** (accepted): **A Symposium trial checks SessionStart success and the project's sync record separately**
> Property: A successful SessionStart trace must name the trial's client, and a sync record must identify the trial's project. For each check, a known matching success settles its evidence; otherwise an unreadable possible record makes it inconclusive; otherwise missing or failed evidence fails. A successful hook exit alone does not establish that auto-sync succeeded. These checks apply to Symposium trials; baseline trials have no Symposium expectations. Artifact concerns can still make a reported verdict inconclusive.
> Authority: `D-evaluation-anchors`
> - Criterion `session-start` [test]: Read successful and failing SessionStart traces for the correct client. Ignore another client's trace.
> - Criterion `sync` [test]: Compare a record for the project, another project's record, absent records, and unreadable records. Observe recorded, not recorded, not recorded, and unknown. A known project record settles the evidence beside an unreadable record.
> - Criterion `separate` [test]: Inspect the gathered verdicts and observe distinct SessionStart and sync expectations. Observe no Symposium expectations for a baseline.

> **`A-eval-hook-record`** (accepted): **A Stop-hook expectation uses its first record; other expected hooks can be satisfied by a later successful record**
> Property: Only records naming the expected plugin hook count. For Stop, the first matching record decides, so a later success cannot erase its first failure. For other events, any successful matching record settles success. Without a decisive record, missing or failed execution fails, while unreadable evidence is inconclusive. An unreadable line before the first Stop record could be that first record.
> Authority: `D-evaluation-anchors`
> - Criterion `first` [test]: Supply a failed Stop record followed by a successful one. Observe that the first record decides. Place an unreadable line before it and observe uncertainty.
> - Criterion `other-hooks` [test]: Supply records for another hook and a later successful record for the expected hook. Observe that only the named hook counts and the later success settles its ordinary event.

> **`A-eval-concerns`** (accepted): **Contradicted or possibly altered artifact evidence makes its expectation inconclusive while preserving the original evidence**
> Property: The runner cross-checks hook records, sync records, and installed files against transcript activity and configuration snapshots. A concern records a contradiction or possible alteration. A concern makes the affected artifact expectation inconclusive even if its evidence alone passed or failed. For events the adapter observes, a successful SessionStart trace must agree with the client's event result; a failed or missing trace stands unless the client reports success. A successful sync or plugin-hook record is contradicted by a complete report that its event never ran, rather than by an event failure alone. Possible artifact writes or incomplete activity also raise concerns. Changes to watched client-hook or Symposium configuration affect every artifact expectation. Skill-use assertions are decided from the transcript itself. These checks do not prove the agent could not forge writable evidence.
> Authority: `D-evaluation-anchors`
> - Criterion `verdict` [test]: Give passing or failing artifact evidence a concern. Observe an inconclusive reported verdict with the evidence and its own verdict preserved.
> - Criterion `scope` [test]: Write one artifact and observe concerns only on expectations it could alter. Change watched configuration and observe concerns on every artifact expectation.
> - Criterion `hooks` [test]: Provide more plugin-hook records than the complete transcript's event runs. Observe an inconclusive hook expectation.
> - Criterion `event-scope` [test]: Cross-check successful and failed SessionStart traces against the client's event result. Compare successful sync and plugin-hook records with absent and failed events: absence contradicts them, while event failure alone does not.

The [grading ownership anchor](evaluation-grading.md#A-eval-owned-content) answers a different question from installation: which files can be excluded from the agent's submission as genuine Symposium additions?
