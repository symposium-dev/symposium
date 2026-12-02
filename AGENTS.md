# Project

## Introduction

@md/introduction.md

## Documentation

User documentation is tracked in the main mdbook:

@md/SUMMARY.md

Contributor guidance and design anchors are in the anchorbook:

@anchor-book/src/SUMMARY.md

For work on Symposium, follow its contribution guide:

@anchor-book/src/contributing.md

Start with the terminology and execution flows to understand the design:

@anchor-book/src/design/names.md

@anchor-book/src/design/flows.md

## Instructions

Agent MUST follow the following guidance:

* **Check common issues first**: Before starting a coding task, review `anchor-book/src/implementation/common-issues.md` for recurring bug patterns that may apply to your work.
* **Update design documentation**: Keep the relevant anchors and design documents current when the design changes. Update the contributor guides when development practices change.
* **Check that everything builds and don't forget tests**: After making changes, remember to check that the typescript + swift + Rust code builds and to run tests.
* **Co-authorship**: Include "Co-authored-by" with your agent identifier (e.g., "Claude <claude@anthropic.com>") to indicate AI collaboration.
