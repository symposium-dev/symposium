# Contribution guide

Symposium gives coding agents guidance and tools tailored to the project they are working in. This book is the starting point for changing Symposium, whether you write the code yourself or work with an AI agent.

We use the book to agree on how Symposium should work and to check that its implementation follows those agreements. It describes the design, records why we chose it, and gives concrete ways to try its rules. You should be able to understand and review a proposed change by reading the relevant parts of the book.

For setup and day-to-day use, see the [user guide](../index.html). To publish skills or hooks for your own library, start with [Supporting your crate](../crate-authors/supporting-your-crate.html).

## What is an anchor?

An **anchor** is a small, precise statement about Symposium’s design that contributors can rely on. It might say who owns a package ID, which handler runs for an event, or which files a command can remove. For example, one anchor says:

> **Sync removes stale skills it owns and preserves user-managed skill directories.**

A skill gives an agent instructions for a task. Suppose you wrote a skill and put it in your agent’s skills directory. Running `symposium sync` should preserve it. A skill that Symposium installed and is no longer needed can be removed. A reviewer can try both cases and check whether the implementation follows the rule. [Read the sync anchor](design/installation.md#A-installation-sync).

Each anchor starts with a main sentence like that one. Expand its details to read the precise **property**, the requirements or decisions behind it, and its **verification criteria**. The criteria describe concrete cases to check. Tests linked to those criteria let us check the implementation. An identifier such as `A-installation-sync` gives the rule a stable name in diagrams, tests, and discussions.

The first anchors were reconstructed from the existing code and Niko Matsakis’s understanding of it. They record implemented behavior, including choices we may want to revisit. The [bootstrap document](design-documents/bootstrap.md) explains that starting point.

The anchors and decisions in this book state the current design. Write them directly, in the present tense, and revise them through design review when a rule changes. Verification criteria and their results show which claims have executable evidence.

## Find the part you want to change

Start with [packages, plugins, and their names](design/names.md) if the vocabulary is new. Then follow [a session starting in a Rust workspace](design/session-start.md). Its sequence diagram links each step to the anchors that explain it. You can follow an event through the system before looking at the code.

A **decision** records a choice governing the design. A **design document** explains what prompted a change, the alternatives considered, and the decisions and anchors it affects. Together, they let a future contributor find both the current rule and the reasoning behind it. See [Design basis](authority.md) and [Design documents](design-documents.md).

## How we review changes

We primarily review **anchors and decisions**. Lead your PR with the rules you want to change and what those changes mean for someone using Symposium. Give the main sentences care. Someone scanning them should be able to predict what happens in their workspace. The [anchor style guide](anchor-style.md) uses examples from this book to show how to write a rule clearly and choose a case that tests it.

If your PR adds, changes, or removes an anchor or a decision, **explain why in a design document**. For a new design change, create a document using the [template](design-documents/template.md), list it under **Design documents** in `SUMMARY.md`, and link each affected decision back to it. One document can cover several related changes.

When implementation reveals an unsettled detail or refines the design being implemented, **amend the existing design document**, including when the original design PR has already merged. Revise the document and anchors together and bring the choices back for review. A document can span the design PR and its implementation PRs.

An unrelated design change, or a later change to a completed design, gets a new document. Once you implement a change, use its criteria to check it.

Work that leaves the anchors and decisions intact follows the bug-fix path. For example, if sync deletes a user-managed skill, the existing rule already says what should happen. Point reviewers to that anchor and show how they can observe the fix. The [process document](design-documents/process.md) explains the boundary, and the [review guide](review.md) shows how to run an anchor’s verification.

## Build and test

From the repository root, run:

```sh
cargo check
cargo test
cargo run -- crate-info tokio
```

The last command runs the CLI locally to inspect crate-specific guidance. Before changing code, check [Common issues](implementation/common-issues.md) for recurring bug patterns. For the test harness and agent scenarios, see [Running tests](implementation/running-tests.md) and [Writing tests](implementation/testing-guidelines.md).

To browse both documentation books together, run:

```sh
cargo task serve -p 3002
```

This prepares the pinned book tools, builds the user guide at `http://localhost:3002/` and the anchorbook at `http://localhost:3002/anchorbook/`, then serves them using Python 3. It uses matching tools already on `PATH` and installs the remaining tools under `target/book-tools/`. The port defaults to 3002 when `-p` is omitted. After editing, run `cargo task build` and refresh the page. The [review guide](review.md) explains anchor verification.

Tests use snapshot assertions through `expect-test`. When the expected behavior changes, inspect the snapshot changes after running:

```sh
UPDATE_EXPECT=1 cargo test
```

## Debug a run

Symposium uses `tracing` for structured logging. Each invocation writes a timestamped log file to `~/.symposium/logs/` when that directory is writable. An unwritable directory leaves the invocation without a log file.

The default log level is `info`. To get more detail, set the level in `~/.symposium/config.toml`:

```toml
[logging]
level = "debug" # or "trace" for maximum detail
```

Log files are named `symposium-YYYYMMDD-HHMMSS.log`. When debugging an issue, start with the log file from that invocation. The [configuration storage anchor](design/configuration.md#A-config-location) describes how directory overrides affect the log location.

If you are adding status messages to a command, see [Writing command output](implementation/report-layer.md) for how messages reach the user and the logs.

## Coordinate the work

Use [Tickets and the project board](implementation/contributing-tickets.md) to track work and link its design document. [Governance](implementation/governance.md) describes the maintainers, contribution disclosure, PR review and merge policies, and sync meeting. [Key repositories](implementation/repositories.md) describes the repositories involved.
