# Agent evaluation tasks

Data for `cargo xtask agent-eval`. Nothing here is Rust workspace code: the root `Cargo.toml` excludes this directory, because starters and fixture crates are copied into trials and built there.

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

Adding an evaluation means adding a directory here. The [Task format](../anchor-book/src/design/evaluation-task-format.md) documents the syntax and layout; the [task anchors](../anchor-book/src/design/evaluation-tasks.md) define its rules.
Validate every task with `cargo xtask agent-eval --check-tasks`. When a task has a `solution/`, it is graded too.
