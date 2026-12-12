# Project

## Introduction

@md/introduction.md

## Documentation

Design documentation is tracked in the mdbook:

@md/SUMMARY.md

The module structure and important flows chapters are particularly useful for understanding the codebase:

@md/design/module-structure.md

@md/design/important-flows.md

## Instructions

Agent MUST follow the following guidance:

* **Check common issues first**: Before starting a coding task, review `md/design/common-issues.md` for recurring bug patterns that may apply to your work.
* **Update design documentation**: Update the mdbook chapters in `md/design` as appropriate so that they are kept current. This will help both you and future agents to remember how things work.
* **Check that everything builds and don't forget tests**: After making changes, remember to check that the typescript + swift + Rust code builds and to run tests.
* **Co-authorship**: Include "Co-authored-by" with your agent identifier (e.g., "Claude <claude@anthropic.com>") to indicate AI collaboration.
* **Keep `llms.txt` current**: `md/crate-authors/llms.txt` restates facts from `md/crate-authors/` and `md/reference/` for agents writing plugins. When your change touches those pages, or behavior they describe, read `llms.txt` and fix every statement the change makes wrong in the same PR.
