# Python projects

To use Python recommendations, add this to `~/.symposium/config.toml` and
run `symposium sync` from your project or a uv workspace member.

```toml
[[package-manager]]
name = "pypi"
command = "symposium-pm-pypi"
```

Symposium ships this PM alongside `symposium`. It matches registry
recommendations against your project's direct dependencies locally. It
does not install dependencies, update locks, build extensions or load
plugins from Python distributions. Workspace skills follow the [usual rules](./workspace-skills.md).

## Where versions come from

- **uv projects** use the existing `uv.lock`. The PM runs `uv export`
  offline with `--locked` using uv 0.10 or later. Run `uv lock` yourself
  if the lock is missing or stale. A failed export never switches to
  installed versions.
- **pip and uv pip projects** use installed distribution metadata from
  the selected Python environment. Install the declared dependencies first.
  Unrelated installed packages and transitive dependencies do not count.

By default the PM chooses uv if the root has `uv.lock`, `uv.toml` or
`[tool.uv]`, unless `tool.uv.managed = false`. Use `--backend uv` or
`--backend environment` (`pip` is an alias) to override this.

The PM runs Python to evaluate markers. By default this can run the
project's own `.venv` interpreter, including during hooks. Only use it
in trusted projects or specify a trusted interpreter with `args` in the
same configuration entry.

```toml
args = ["--backend", "pip", "--python", "/path/to/venv/bin/python"]
```

The selection order is `--python`, `SYMPOSIUM_PYTHON`, the project
environment (`UV_PROJECT_ENVIRONMENT` or `.venv`), then `VIRTUAL_ENV` or
`CONDA_PREFIX`. On Windows, a venv's interpreter is `Scripts/python.exe`.
For a uv project without an environment the PM asks uv to find an existing
interpreter offline. Projects without dependencies need no interpreter.

## Selecting dependencies

Symposium looks up the directory tree for `pyproject.toml` or
`requirements.txt`. In a uv workspace it combines the direct dependencies
of the selected members and excludes the members themselves. A dependency
on a member such as `server[web]` also selects that member's `web` extra.
Member paths and globs such as `packages/*` must stay inside the workspace.
Recursive `**` patterns are unsupported. Cargo and Python can share a root,
as in a PyO3 project.

- Declare static dependencies in `[project]`. Add `--extra web` for an
  optional extra or `--group test` for a root dependency group. Both flags
  can be repeated. uv's default groups are included unless you pass
  `--no-default-groups`.
- Without a `[project]` table the PM reads `requirements.txt` when present.
  Use `--requirements FILE` to select files explicitly. Paths must be relative
  to the project root. Named requirements, nested `-r` files and `-c`
  constraints are supported. Constraints alone never activate recommendations.
  The pip reader does not support `-e` or direct URL requirements.
- Dependencies must have a static declaration and an exact version in
  the selected environment or uv export. The PM does not evaluate `setup.py`.

## Trying a recommendation

Put a `Symposium.toml` in `~/.symposium/plugins/python-example/` alongside
`skills/example/SKILL.md`. This example activates for a direct dependency on
Pydantic 2.x.

```toml
name = "python-example"
depends-on = ["pypi:pydantic>=2,<3"]

[[skills]]
source.path = "skills"
```

Run `symposium status` to see whether the plugin is active. For general
Python guidance, replace `depends-on` with `predicates = ["project(pypi)"]`.
This also matches a Python project with no dependencies.
