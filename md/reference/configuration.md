# Configuration

`symposium` uses a single user-wide configuration file at `~/.symposium/config.toml`. Created by `symposium init`.

If the file cannot be read or parsed, `symposium` prints a warning and runs with the defaults and `auto-update` off. Commands that would save the configuration, such as `init` or `use`, stop with an error instead of overwriting it, so fix or remove the file and run them again. `sync` stops too, rather than treating every agent as removed.

## Full example

```toml
auto-sync = true
agents-syncing = true
hook-scope = "global"
auto-update = "on"

[[agent]]
name = "claude"

[[agent]]
name = "antigravity"

[logging]
level = "info"

[defaults]
symposium-recommendations = true
symposium-audits = false
user-plugins = true

[[registry]]
name = "my-org"
git = "https://github.com/my-org/symposium-plugins"

[[registry]]
name = "local-dev"
path = "my-plugins"
```

## Top-level keys

| Key | Type | Default | Description |
|-----|------|---------|-------------|
| `auto-sync` | bool | `true` | Automatically run `symposium sync` during hook invocations. When enabled, skills are kept in sync with workspace dependencies without manual intervention. |
| `agents-syncing` | bool | `true` | Include each workspace plugin's `.agents/skills/` default skill group, so skills you author there install into every configured agent's skill directory (such as `.claude/skills/` or `.kiro/skills/`). Skills that symposium itself installed — identified by the `.symposium` marker file — are never treated as sources. See [Workspace skills](../workspace-skills.md) for the user-guide overview, or [Agents syncing](#agents-syncing-mirror-user-authored-skills) below for details. |
| `hook-scope` | string | `"global"` | Where agent hooks are installed. `"global"` writes to the user's home directory (e.g., `~/`). `"project"` writes to the project directory, keeping hooks local to the workspace. |
| `auto-update` | string | `"on"` | Controls automatic update behavior. `"off"` disables update checks entirely. `"warn"` checks the registry (at most once per 24 hours) and prints a message when a newer version is available. `"on"` automatically installs the update via `cargo install` and re-executes the command with the new binary. |

### Agents syncing: mirror user-authored skills

Agents such as Antigravity, Copilot, Codex, Goose, and OpenCode all read skills from the vendor-neutral `.agents/skills/` directory, but Claude Code and Kiro use their own paths (`.claude/skills/` and `.kiro/skills/`). When `agents-syncing` is enabled, every [workspace plugin](../workspace-skills.md) — the workspace root and each member directory — carries a second default skill group, gated by the `workspace-member()` predicate:

```toml
[[skills]]
predicates = ["workspace-member()"]
source.path = ".agents/skills"
```

Skills you author in `.agents/skills/` therefore flow through the same pipeline as every other skill and install into each configured agent's own skill directory, so a single authored copy is visible to every agent. The `workspace-member()` gate is what keeps these maintainer skills from installing for *dependents* of a published crate — they apply only while working in the workspace itself.

Two `.symposium`-marker rules keep sources and copies distinct (symposium never writes a marker into a source, only into directories it installs):

- Skill discovery skips marker-bearing directories, so copies symposium installed into `.agents/skills/` (for agents that read it natively) are never re-discovered as sources.
- For an agent that reads `.agents/skills/` (every agent but Claude Code and Kiro), a skill whose source already sits there is left in place: nothing is copied.

Installed copies receive the same marker and `*` `.gitignore` that plugin-installed skills get, which means: updates to the source are re-copied on each sync; removing the source removes the copies on the next sync (the normal stale-skill reap); disabling `agents-syncing = false` does the same; and a pre-existing user-managed directory in a target is never overwritten (the skill installs under a suffixed name instead).

Because these are real skills now, `SKILL.md` frontmatter must carry `name` and `description` like any other [skill definition](./skill-definition.md).

### Hook scope: control whether Symposium activates in all projects or only those you select

Registering hooks globally ensures that Symposium activates whenever you use the selected agent, which means that it will work in any Rust project automatically.

Registering hooks at the project level requires you to run `symposium sync` within each project at least once to create the hooks. After that, the `auto-sync` feature will keep you up-to-date.

Changing the scope moves the hooks rather than adding a second set, which would run Symposium twice on every agent event; when a file cannot be read or updated, its hooks stay and Symposium warns. `symposium init --hook-scope project` removes Symposium's hooks from your home directory, and `symposium sync` in each project registers them there; that sync also removes the MCP servers Symposium registered in your home directory, for every agent with a project-level MCP file, so each project keeps only the servers its own sync registers (the removal waits while a plugin source cannot be read). After `symposium init --hook-scope global`, the next sync in each project removes the hooks it held (the automatic one at the start of a session, unless `auto-sync` is off); a session already running may keep running them until it ends. A project's hook files are edited in place, so with `"global"` Symposium's entries also come out of one your team commits.

## `[[agent]]`

Each `[[agent]]` entry identifies an agent you use. You can configure multiple agents.

| Key | Type | Default | Description |
|-----|------|---------|-------------|
| `name` | string | *(required)* | Agent name: `antigravity`, `claude`, `codex`, `copilot`, `goose`, `kiro`, or `opencode`. |

## `[logging]`

| Key | Type | Default | Description |
|-----|------|---------|-------------|
| `level` | string | `"info"` | Minimum log level. One of: `trace`, `debug`, `info`, `warn`, `error`. |

## `[telemetry]`

Opt-in, per-user usage telemetry. Off by default. When enabled, Symposium
appends anonymous events as JSON lines to a local, per-day log under
`~/.symposium/telemetry/`. **Nothing is uploaded automatically** — you inspect
and share the data yourself with `symposium telemetry show`. The preference
is also collected during `symposium init`. See the
[telemetry design chapter](../design/telemetry.md) for the event format.

| Key | Type | Default | Description |
|-----|------|---------|-------------|
| `enabled` | bool | `false` | Record anonymous usage events (session starts, prompts, tool usage; counts and metadata only, no prompt or command content). Toggle with `symposium telemetry enable` / `disable`. |

```toml
[telemetry]
enabled = true
```

## `[defaults]`

Controls the built-in sources: two registries and the audits list. All are enabled by default except `symposium-audits`.

| Key | Type | Default | Description |
|-----|------|---------|-------------|
| `symposium-recommendations` | bool | `true` | Fetch plugins from the [symposium-dev/recommendations](https://github.com/symposium-dev/recommendations) repository. |
| `symposium-audits` | bool | `false` | Fetch the community [audits](./audits.md) list from the [symposium-dev/audits](https://github.com/symposium-dev/audits) repository: which dependency plugin payloads were audited, and which releases are revoked and never load. It is not a registry: nothing in it loads as a plugin. It is refreshed alongside the git registries, and a list that cannot be fetched only means every lookup answers "not audited"; it never holds back cleanup the way an unreachable registry does. Off until the community list exists; set it to `true` to turn it on. |
| `user-plugins` | bool | `true` | Scan `~/.symposium/plugins/` for user-defined plugins. |

## `[[registry]]`

Defines additional registries: directories or repositories offering plugins. Each entry must have exactly one of `git` or `path`.

| Key | Type | Default | Description |
|-----|------|---------|-------------|
| `name` | string | *(required)* | A unique name for this registry. Choose one distinct from other registries, package managers (including `cargo`) and the reserved workspace source `(workspace)`. |
| `git` | string | — | Repository URL. Fetched and cached under `~/.symposium/cache/plugin-sources/`, then read as a local directory. |
| `path` | string | — | Local directory containing plugins. Relative paths are resolved from `~/.symposium/`. |
| `auto-update` | bool | `true` | Check for updates on startup. Only applies to `git` registries. |

### Git registries

A `git` registry can be on GitHub, GitLab, or any other server your own `git` can reach. Symposium reads a `https://github.com/<owner>/<repo>` URL through GitHub's API. It reads any other URL with your `git`, so `git` must be installed, and your git setup provides the credentials. Such a URL starts with `https://`, `ssh://` or `file://`, or has the `user@host:path` form, and Symposium reads its default branch:

```toml
[[registry]]
name = "my-team"
git = "git@gitlab.example.com:team/symposium-plugins.git"
```

```toml
[[registry]]
name = "my-team"
git = "https://jane.doe@gitlab.example.com/team/symposium-plugins.git"
```

Do not put a password or a token in the URL: Symposium refuses a URL that carries a password, a query string or a fragment. Use an SSH key or a git credential helper instead. A private GitHub repository works through the SSH form, `git@github.com:<owner>/<repo>.git`.

Run `symposium plugin sync <registry_name>` after adding a registry. For a URL outside GitHub, `symposium plugin sync` and any command run with `--update fetch` fetch the repository like a `git clone`: in a terminal they may ask for a passphrase or a password, and they take as long as the download takes. Without a terminal, as in a script or CI, nothing can answer, so they need credentials that work without a prompt, and they give up after two minutes. `plugin sync <registry_name>` and `--update fetch` do so even with `auto-update` off.

While `auto-update` is on, Symposium also refreshes such a registry on its own when an agent session starts (for the agents it registers hooks with) and on any command run with `--update check`; other commands use the copy it has. This automatic refresh never waits for an answer: it needs credentials that work without a prompt, such as a key loaded in `ssh-agent`, a stored credential, and a host key you have already accepted. You can check this by running `git ls-remote <url>`: it must succeed without asking anything. It also gives up after a few seconds, and at session start the refresh of all registries together gets about 5 seconds, so when the host cannot be reached, or the repository takes longer to download, Symposium keeps using the copy it has until the next refresh. On Windows, a refresh whose credentials would need an answer waits for that time limit before giving up. Submodules and Git LFS files are not fetched, and on Windows a symbolic link may arrive as a plain file holding the link's target, depending on your git settings.

## `[[package-manager]]`

Adds a package manager for an ecosystem Symposium does not know natively. Each entry names a binary that speaks the [package-manager protocol](../design/module-structure.md#pmremoters--out-of-process-package-managers); Symposium spawns it on first use and talks to it over stdin/stdout.

```toml
[[package-manager]]
name = "npm"
command = "symposium-pm-npm"
```

The `cargo` package manager is built in and needs no entry. An entry named `cargo` **replaces** it rather than adding a second one, which is how you run the cargo package manager as a separate process:

```toml
[[package-manager]]
name = "cargo"
command = "symposium-pm-cargo"   # installed alongside `symposium`
```

Keep both binaries from the same installation. An older Cargo PM can discard a manifest containing a dependency like `npm:uuid` and load the crate's default skills without that condition.

| Key | Type | Default | Description |
|-----|------|---------|-------------|
| `name` | string | *(required)* | The ecosystem this package manager owns. The binary must report the same name when it starts, or it is refused: package ids are routed by this name, so a mismatch would send them to the wrong place. It must be letters, digits, `_` and `-`, and no other package manager or registry may have it, for the same reason; a config that breaks either rule is not used, like one that does not parse. `cargo` is allowed, and replaces the built-in cargo package manager. |
| `command` | string | *(required)* | The binary to run. A bare name is looked up on `PATH`. |
| `args` | array of strings | `[]` | Extra arguments passed before the protocol takes over. |

A package manager reports the plugins embedded in your dependencies, and those are **not** trusted: depending on a package does not let its author add anything to your agent. They go through the same consent as crate dependencies: see [`[plugins]`](#plugins). A package manager that fails to start, or misbehaves, contributes nothing and is logged; it never breaks a sync or a hook. If a PM fails, sync preserves previously installed skills unless their owner is explicitly disabled or revoked. Each package manager is given a cache directory of its own, `pm/<name>` under Symposium's cache directory, when it starts.

## `[plugins]`

Enablement: which plugins are allowed to run at all, as distinct from the [predicates](./predicates.md) that decide *when* an enabled plugin applies.

Symposium trusts two things without asking: the workspace you are in, and the [registries](#registry) it is configured with. A registry exists to curate plugins, so enabling one is the act of accepting its curation. Both built-in registries count here and are on by default — `user-plugins` is your own directory, while `symposium-recommendations` is a list curated by the Symposium project and trusted until you turn it off in [`[defaults]`](#defaults).

Your dependency list is deliberately not a trust root. Depending on a crate means compiling its code; it should not silently let the crate's author add instructions to your agent. So a plugin embedded in a dependency runs only once you say so, and a registry plugin that names no dependency anywhere is *dormant* — loaded and listed, but inactive — until you enable it by name.

Trust follows whoever supplies the *content*, not the package the content is about: a registry entry recommending a plugin for `serde` is the registry's own content and is trusted, while `serde`'s embedded plugin is not. One consequence is worth knowing: a trusted plugin may name a crate with a [`[[plugins]]` chained reference](./plugin-definition.md), and that crate's plugin content then loads without a `[plugins]` entry of its own — the registry is vouching for it.

| Key | Type | Default | Description |
|-----|------|---------|-------------|
| `auto-enable` | array of plugins | `[]` | Dependencies whose embedded plugins load without being asked about. `"*"` pre-consents to every dependency. |
| `use` | array of plugins | `[]` | Plugins enabled deliberately. Each entry is either an unscoped plugin (enabled in every workspace, and installed for you as a plugin directory on the agents that support it) or scoped to one workspace: `{ pm = "cargo", name = "...", repository = "/path/.git", path = "sub/dir" }` in a git repository (enabled in the workspace at `path` of every worktree of the repository whose shared git directory is `repository`; `path` is left out for the checkout root), or `{ pm = "cargo", name = "...", workspace = "/path" }` outside one (a workspace for which `git` finds no repository, which includes one mounted from another filesystem beneath a repository unless `GIT_DISCOVERY_ACROSS_FILESYSTEM` is set, and one cut off from the repository around it by a directory listed in `GIT_CEILING_DIRECTORIES`; enabled while working in that workspace root, and in the same workspace of its other worktrees once it is in a git repository). |
| `disable` | array of plugins | `[]` | Plugins that must never be enabled. Takes precedence over `auto-enable`, including over `"*"`, and over `use`. A crate that is also [revoked](./audits.md#revocations) counts as declined. |

Each entry names a plugin by the canonical name its package manager knows it by (a crate name for cargo, the plugin's own `name` for a registry), and may name that package manager too: `{ pm = "cargo", name = "serde" }`. Usually a name is enough, so `pm` can be left out: a bare string, or a table without `pm`, names whichever plugin of that name there is.

A bare name that could mean more than one plugin is resolved by what the list is for:

- In `use`, the nearest match answers: a registry plugin of that name, then a dependency of that name, then a package one of your [package managers](#package-manager) has: cargo's cache, and, when `symposium sync` runs, crates.io. Two matches at the nearest of these, say a crate and an npm package of the same name that the workspace both depends on, leave the entry ambiguous: it enables nothing, and `symposium sync` and `symposium status` say which package managers it could mean. A name no package manager has enables nothing, and `status` lists it.
- In `auto-enable`, a bare name is consent for the dependency of that name, and for nothing while dependencies from two package managers share it, so consent to one ecosystem's package never silently covers another's.
- In `disable`, a bare name turns off every plugin of that name, since turning off too much is the safe way to be wrong.

A PM-qualified `disable` entry must name an active package manager or registry
(`(workspace)` names workspace plugins). If that PM is unknown, sync reports an error
and plugins do not activate until the reference is corrected. This also catches
disable entries left behind when a registry is renamed.

Naming the package manager is how to say which one, and how to turn off one plugin from a registry while leaving a crate of the same name alone:

```toml
[plugins]
use = [{ name = "crate-a", workspace = "/home/me/my-project" }]
disable = [{ pm = "symposium-recommendations", name = "rtk" }]
```

A name is matched the way its package manager matches it: cargo treats `widget-lib` and `widget_lib` as the same crate, while a registry plugin's name is matched exactly.

```toml
[plugins]
auto-enable = ["widget-lib"]
disable = ["noisy-crate"]
use = ["standalone-plugin", { name = "team-tools", repository = "/home/me/work/service/.git" }]
```

`use` is what wakes a dormant plugin, and it also enables a plugin whether or not any dependency references it. `"*"` names every package of its package manager, or every plugin at all when bare. `auto-enable` is narrower: it is consent for what a dependency you already have carries with it.

You rarely edit this section by hand. [`symposium use`](./symposium-use.md) writes and removes `use` entries; the [consent prompt](./symposium-sync.md#consent-prompt) in an interactive `symposium sync` writes `auto-enable` and `disable`; and [`symposium status`](./symposium-status.md) reports what the section currently decides. Both write entries precisely, naming the package manager as well as the plugin; a bare name is for entries you write yourself.

## Directory resolution

User-wide data lives under `~/.symposium/` by default. Override with environment variables:

| | Config | Cache | Logs |
|---|---|---|---|
| `SYMPOSIUM_HOME` | `$SYMPOSIUM_HOME/` | `$SYMPOSIUM_HOME/cache/` | `$SYMPOSIUM_HOME/logs/` |
| XDG | `$XDG_CONFIG_HOME/symposium/` | `$XDG_CACHE_HOME/symposium/` | `$XDG_STATE_HOME/symposium/logs/` |
| Default | `~/.symposium/` | `~/.symposium/cache/` | `~/.symposium/logs/` |

`SYMPOSIUM_HOME` takes precedence over XDG variables. An empty variable counts as unset, and so does a relative `XDG_*` value. A relative `SYMPOSIUM_HOME` is resolved once, against the directory `symposium` started in.

## File locations

| Path | Purpose |
|------|---------|
| `~/.symposium/config.toml` | User configuration |
| `~/.symposium/state.toml` | Persistent state (binary version stamp, last update check) |
| `~/.symposium/telemetry/` | Telemetry event log, one JSONL file per day (created when `[telemetry] enabled = true` and events are recorded) |
| `~/.symposium/plugins/` | User-defined plugins |
| `~/.symposium/installed/` | Plugins enabled with `use --global`, compiled for the agents to install |
| `~/.symposium/cache/` | Cache directory (crate sources, plugin sources) |
| `~/.symposium/logs/` | Log files (one per invocation, timestamped) |
