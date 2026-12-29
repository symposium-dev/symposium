# npm projects

Add the npm package manager to `~/.symposium/config.toml` and run
`symposium sync` from a project or one of its workspace packages.

```toml
[[package-manager]]
name = "npm"
command = "symposium-pm-npm"
```

A recommendation with `depends-on = ["npm:@types/react>=18"]` applies
when a workspace package directly depends on that version of `@types/react`.
Use `project(npm)` for general guidance, including in a project without
dependencies. A workspace package's own dependencies count, even when
npm hoists them into the root. Links between members do not count.

Symposium reads `package.json` and npm's [lockfile](https://docs.npmjs.com/cli/v11/configuring-npm/package-lock-json/)
(version 2 or 3). `npm-shrinkwrap.json` takes precedence over `package-lock.json`.
It includes direct runtime, development, optional and peer dependencies
that npm resolved. It uses the package's published name for an npm alias.
If the lock is missing or out of date, refresh it with npm.
Discovery works offline without `node_modules` and never runs project scripts.

Workspace entries can be directories or patterns such as `packages/*`.
Recursive globs, exclusions, Yarn and pnpm lockfiles are unsupported.

## Plugins in installed packages

Ship `Symposium.toml`, `skills/` or an Agent Plugins manifest at the root
of the published package. Check the contents with `npm pack --dry-run`.
Symposium looks in the locked `node_modules` directory and checks the
installed name and version against the lock. It skips linked directories.
When members depend on different versions, the highest locked version
is the one offered for consent and loaded by name. A chained reference
can request a specific version.

A dependency can offer a plugin without enabling it. Run
`symposium use @org/ui` to enable that package's plugin. A recommendation
can load it with `source.package = { pm = "npm", name = "@org/ui" }`.

## Fetching guidance

`symposium use` and `symposium sync --update check` can download a
plugin without running npm, installing dependencies or executing package
scripts. Plain `sync` uses local files and cached downloads.

For a direct dependency, Symposium uses the installation first. Otherwise
it can fetch the tarball pinned by the lockfile. During workspace sync it
doesn't look up a project package or declared dependency by name.
An explicit `symposium search` runs outside the workspace and sends the
query to configured registries, including npm.

For a separate companion package, a recommendation can specify a range.

```toml
[[plugins]]
source.package = { pm = "npm", name = "@org/ui-guide", version = "^2" }
```

Use an exact version or a Symposium semver range. Without a version,
Symposium prefers the registry's `latest` release. Tarballs must come
from the configured registry, carry SHA-512 integrity metadata and contain
the requested package name and version. The default is `https://registry.npmjs.org/`.
To use another HTTPS registry, set `args = ["--registry", "https://my.registry/"]`
on the npm PM. It doesn't read `.npmrc` or send registry credentials.
