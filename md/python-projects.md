# Python projects

To use Python recommendations and dependency plugins, add this to
`~/.symposium/config.toml` and run `symposium sync` from your project
or a uv workspace member.

```toml
[[package-manager]]
name = "pypi"
command = "symposium-pm-pypi"
```

Symposium ships this PM alongside `symposium`. It matches registry
recommendations against your project's direct dependencies locally. It
also looks for plugins in those dependencies. It can download guidance
without installing a package, updating a lock or building an extension.
Workspace skills follow the [usual rules](./workspace-skills.md).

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
  the selected environment or uv export. For a uv directory dependency
  without an exported version, the PM reads `project.version` from its
  `pyproject.toml`. It never evaluates `setup.py`.

## Plugins in dependencies

Run `symposium status` to see which dependencies offer plugins. A dependency
needs [consent](./reference/configuration.md#plugins) before its plugin can
run, even when you installed it in editable mode. For example, to enable
the plugin from `demo-name`, add this to your Symposium config.

```toml
[plugins]
auto-enable = ["demo-name"]
```

A wheel can ship a skill at
`demo_name-2.1.dist-info/symposium/skills/example/SKILL.md`. Put an optional
`Symposium.toml` next to `skills/`. Relative paths in the manifest start
in `.dist-info/symposium/`. The shared `site-packages` directory is never
the plugin root.

For a uv directory dependency or a named dependency installed editable
with pip, put `skills/` and `Symposium.toml` next to the dependency's
`pyproject.toml`. You can also use `[tool.symposium]` in that file.
`Symposium.toml` takes precedence when both set the same scalar field.

For uv index packages, the installed distribution must match the locked
name and version. A direct install from a path or URL cannot supply an
index package's plugin. If the matching package isn't installed, Symposium
can read the artifact selected from `uv.lock`. Registry recommendations
work even when no package content is available.

## Fetching a plugin

Use `symposium use demo-name` to enable a package, or
`symposium sync --update check` to fetch missing content for plugins you
already enabled. Plain `symposium sync` and `--update none` use local files
and the PM cache. Discovery looks for plugins offline. If a registry check
fails, Symposium can still load a cached plugin that satisfies the request.
Use `symposium sync --update fetch` to replace a damaged cache entry.

A plugin can also load a companion package by name and version range.

```toml
[[plugins]]
source.package = { pm = "pypi", name = "demo-guidance", version = ">=1,<2" }
```

The project's direct dependencies take precedence. An installed package
without guidance, an unavailable locked artifact or a version mismatch
never triggers a search for a replacement on PyPI.

For other names, the PM uses the PyPI JSON API. `symposium search` looks up
an exact distribution name. The PM skips yanked files. To include
prereleases, specify one explicitly, e.g. `>=2.0rc1`. Use `--registry` in
the PM's `args` to set the base URL of a compatible registry.

The PM prefers a portable wheel (`*-none-any.whl`), then a `.tar.gz` or
`.zip` source distribution. Source distributions use the same plugin layout
as a source checkout. The PM checks the SHA-256 digest and the embedded
package name and version before caching the content. Local wheelhouse
files without a lock digest are keyed by their contents. A native wheel
can still supply a plugin once installed.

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
