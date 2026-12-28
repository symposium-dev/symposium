# Dependency predicates (`depends-on`)

A `depends-on` predicate matches a direct dependency of any workspace member.
Use a [package manager](./configuration.md#package-manager) prefix to restrict
the match to one ecosystem. For example, `uuid` matches a dependency from any
PM and `cargo:uuid` matches only the Rust crate. A match gates activation. It
doesn't select a plugin or grant consent.

The `depends-on` field is accepted on the plugin itself, on `[[skills]]` groups, `[[mcp_servers]]` entries, `[[plugins]]` edges, and `[subcommand.<name>]` tables (see [Plugin definitions](./plugin-definition.md)), and in [SKILL.md frontmatter](./skill-definition.md). `[[hooks]]` and `[[predicate]]` entries have no `depends-on` field; gate a hook on a dependency with `predicates = ["depends-on(serde)"]`.

The `depends-on` field is shorthand: `depends-on = ["serde", "tokio"]` lowers to a single `any(depends-on(serde), depends-on(tokio))` predicate and is merged into the same list as the [`predicates`](./predicates.md) field (ANDed together). Everything below describes the dependency-atom syntax `depends-on` accepts; the equivalent `depends-on(<atom>)` predicate is also usable directly in `predicates`.

## Predicate syntax

Write `[<pm>:]<name>[<req>]` without spaces. A name on its own matches
any version. `*` matches every workspace, even one with no dependencies.

Keep the scope in a scoped package name. `@types/react` matches that
package from any PM. `npm:@types/react>=18` requires the PM named `npm`
and a matching version. Quote a value starting with `@` in YAML, e.g.
`depends-on: "@types/react"`.

The PM that reported the dependency determines how to compare it. An
unqualified atom uses each candidate's rules in turn.

- **Cargo and the default for other PMs** use exact names and semver
  (`>=`, `<=`, `>`, `<`, `^`, `~`). Write the published name `serde_json`
  even though Cargo plugin lookup also accepts `serde-json`. In any
  position in a range, `=1.0` means `^1.0` (compatible with 1.0).
  Write `serde==1.0.219` for an exact version.
- **PMs that report Python dependencies** ignore case and treat runs of
  `-`, `_` and `.` as a single dash. With such a PM configured as `pypi`,
  `pypi:My_Package~=1.4` matches `my-package` at `1.4.post1`. Versions use
  [PEP 440](https://peps.python.org/pep-0440/) specifiers.

A requirement must be valid in at least one supported format. It only
matches a dependency if it's valid in that dependency's format. For
example, `!=1.0` can exclude a Python release and never matches a crate.

All constraints in a range must hold for the **same** dependency.
`pypi:pydantic>=2,<3` matches Pydantic 2.x. A comma before a new name
starts another alternative in skill frontmatter.

## Usage in different contexts

### Plugin manifests (TOML)

The `depends-on` field accepts a single atom string or an array of them:

- `depends-on = ["serde"]`
- `depends-on = ["pypi:pydantic>=2,<3"]`
- `depends-on = ["serde", "tokio>=1.40"]`
- `depends-on = ["*"]` (wildcard — always active)

### Skill frontmatter (YAML)

The `depends-on` field uses comma-separated values:

- `depends-on: serde`
- `depends-on: serde, tokio>=1.40`
- `depends-on: pypi:pydantic>=2,<3, pypi:fastapi`

## Matching behavior

A `depends-on` list matches if *at least one* atom in the list matches the workspace. The wildcard `*` always matches — even a workspace with zero dependencies.

If there are multiple `depends-on` declarations in scope, all of them must match (AND composition). For example with skills, `depends-on` predicates can appear at three distinct levels:

* If a [plugin](./plugin-definition.md) defines `depends-on` at the top-level, it must match before any other plugin contents will be considered.
* If a skill-group within a plugin defines `depends-on`, that predicate must match before the skills themselves will be fetched.
* If the skills define `depends-on` in their front-matter, those dependencies must match before the skills will be added to the project.

`depends-on` is purely a gate — it decides *whether* an item activates, not which crate to fetch. To load a crate's own skills, name that crate explicitly in a [`[[plugins]]` chained reference](./plugin-definition.md#chained-plugins) (`source.cargo = "..."`), gating the edge with `depends-on` as usual.

The `crates` field (in manifests and in SKILL.md frontmatter) and the `crate(...)` predicate are rejected; use `depends-on`.
