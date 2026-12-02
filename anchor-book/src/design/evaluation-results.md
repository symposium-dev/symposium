# Evaluation outcomes and results

An expectation's verdict describes one observation. A trial's **outcome** combines session completion, code checks, and the expectations relevant to the task's kind. Exclusions identify trials the runner could not fairly decide; a failed agent session stays a failure.

> **`A-eval-outcome`** (accepted): **Session failure takes precedence over grading; completed regressions require code and expectations, while capabilities require code alone**
> Property: Apply these rules in order. Uncertain client containment fails the session. Otherwise, a trial that did not start is a setup failure; a mismatched transcript is an isolation exclusion; a timed-out, failed, unsupervised, or unreadable session fails regardless of its code or a grading error. For a completed session, invalid submission or any nonpassing code check fails first. Next, a failed regression expectation fails even when grading broke. Otherwise, a grading infrastructure error excludes the trial. With passing code, an inconclusive regression expectation makes the trial inconclusive; all other completed trials succeed. Capability expectations are reported without deciding the outcome.
> Authority: `D-evaluation-anchors`
> - Criterion `setup` [test]: Stop before client launch and observe a setup failure.
> - Criterion `isolation` [test]: Combine a mismatched transcript with passing code, failing code, or broken grading. Every case is an isolation exclusion.
> - Criterion `session` [test]: Combine timeout, client failure, lost supervision, or unreadable session evidence with passing code and broken grading. Every case remains a session failure.
> - Criterion `regression` [test]: Combine passing, failing, or invalid code with passing, failing, and inconclusive expectations. Observe the defined regression outcomes and code-failure priority.
> - Criterion `capability` [test]: Give a completed capability trial passing code and failed or inconclusive expectations. Observe success; failing or invalid code still fails.
> - Criterion `grading` [test]: Break grading after a completed session. A failed regression expectation keeps the trial failed; otherwise grading is an exclusion.

> **`A-eval-result`** (accepted): **A trial result records the phase reached and distinguishes work not reached from an unknown observation**
> Property: `result.json` identifies the task input digest, client, requested model, configuration, and evaluated Symposium build when applicable. It records the phase reached and outcome. Outputs not reached are null; an observation that was attempted but could not be known has an explicit unknown state. Baseline results have no Symposium expectations. A grading infrastructure error can retain explicitly partial code checks without presenting them as a completed grade.
> Authority: `D-evaluation-anchors`
> - Criterion `phases` [test]: Serialize a setup failure, a client that never launched, and a graded Symposium trial. Observe the corresponding phase and absent or present outputs.
> - Criterion `unknown` [test]: Serialize a completed baseline whose usage is unknown. Observe an explicit unknown usage state and no Symposium expectations.
> - Criterion `partial` [test]: Fail grading infrastructure after checks have completed. Observe an explicitly partial code report.

> **`A-eval-retention`** (accepted): **Publishing a trial preserves its evidence without replacing an earlier result**
> Property: Once a trial's writers are known to have stopped, retention publishes the result and available submission, grading logs, sandbox policy, transcript, response, and stderr. A Symposium trial additionally retains available hook evidence and Symposium logs. A trial that never launched has no session artifacts. Required artifacts must be readable before publication; failure leaves no partially published result directory. Existing results are never overwritten, and links in the trial tree are never followed to collect artifacts.
> Authority: `D-evaluation-anchors`
> - Criterion `artifacts` [test]: Retain a completed Symposium trial, a baseline, and a trial that never launched. Observe the artifacts appropriate to each.
> - Criterion `publication` [test]: Remove or make a required artifact unreadable. Observe no published result. Publish over an existing result and observe refusal with the original bytes preserved.
> - Criterion `links` [test]: Leave a link in the submission or a linked parent of a required artifact. Observe no reads through the link.

The current command prints each trial's outcome and retains individual results. Aggregate success rates, repeated trials, and `benchmark.json` remain outside this implemented contract.
