# `symposium plugin`

Manage plugin sources.

## Usage

```bash
symposium plugin <SUBCOMMAND>
```

## Subcommands

### `symposium plugin sync`

```bash
symposium plugin sync [PROVIDER]
```

Fetch or update git-based plugin sources. If a provider name is given, syncs only that provider (ignoring `auto-update` settings), and warns when no git source has that name. If omitted, syncs all providers that have `auto-update = true`. The [audits list](./audits.md#where-audits-come-from), when it is on, is synced with them, or alone as `symposium-audits`. A source that cannot be fetched is reported with the error, after the others are synced, and the command exits with a non-zero status. With `--json`, each source is reported as a `registry_synced` or `registry_sync_failed` event.

A registry outside GitHub is fetched with your own `git`, which may ask for a passphrase or a password here, as `git clone` would (see [Git registries](./configuration.md#git-registries)). Run without a terminal, it asks nothing and gives up after two minutes. A registry, or the audits list, that another Symposium process, such as an agent session's hook, is still reading after 30 seconds is reported as not fetched too: it keeps its cached copy, since a source is only replaced while nothing reads it. Stopping the command with Ctrl-C or SIGTERM stops git and leaves each source as it was.

### `symposium plugin list`

```bash
symposium plugin list
```

List all configured plugin sources and the plugins they provide.

### `symposium plugin show`

```bash
symposium plugin show <PLUGIN>
```

Show a plugin: its id and its effective configuration as TOML, after validation has filled in defaults and promoted inline installations.

### `symposium plugin digest`

```bash
symposium plugin digest <TARGET>
```

Print the [payload digest](./audits.md#payload-digest) of a crate: the value an [audits file](./audits.md) matches the crate on. `<TARGET>` is a crate's source directory when it names an existing directory (relative to the working directory). A target that looks like a path (it starts with `.` or contains a path separator) or names something that is not a directory is an error. Anything else is a crate name, resolved the way [`symposium crate-info`](./symposium-crate-info.md) resolves it (a workspace member's own directory, or the source cargo fetches). Write `name@version` (for example `serde@1.0.200`) to digest one exact release: the workspace's own copy when the workspace resolved that release, otherwise the source cargo fetches for `=<version>`.

On success the command prints the digest and nothing else (`sha256:` followed by 64 hex characters), so it can be used in a script. It skips the startup [auto-update](./configuration.md) check, so no update notice reaches its output and the binary is never replaced under a script mid-run. When the payload has no digest it prints the reason on stderr, leaving stdout empty, and exits non-zero. With `--json` it emits a `payload_digest` event carrying `target`, `digest` or `ineligible`, and, for a crate name, `krate` (the crate and the version it resolved to).

Use it to check a crate before adding it to an audits file, or from tooling that maintains one, so that the tooling hashes exactly as Symposium does. The digest it prints is computed by the same code the lookup uses.

### `symposium plugin validate`

```bash
symposium plugin validate <PATH> [--no-check-crates] [--require-qualified-dependencies]
```

Validate plugins without installing anything. Useful when authoring plugins. Each item is reported with its kind: `plugin`, `agent plugin` or `skill`. `<PATH>` is one of:

- A crate: a directory whose `Cargo.toml` has a `[package]` table, or that `Cargo.toml` or the crate's `Symposium.toml`. The crate is validated as its users get it: `[package.metadata.symposium]` and `Symposium.toml` merged, named after the crate, with the default `skills/` group. A malformed `[package.metadata.symposium]` or `Symposium.toml`, which loading skips with only a log entry, is an error here, and so is a crate with no plugin content.
- A plugin or skill directory, or an [Agent Plugins package](./agent-plugins.md) directory or its `plugin.json`, validated as that one entry.
- A [plugin source](./plugin-source.md) directory, such as a checkout of the recommendations repository: every entry in it.
- Any other `.toml` file, validated as a registry plugin manifest.

Each skill is listed once, even when several skill groups reach it (a crate whose `Symposium.toml` declares `source.path = "skills"` on top of the default `skills/` group), since it is installed once. A `source.git` group is not fetched: it is listed with a warning that its skills are not checked.

| Flag | Description |
|------|-------------|
| `<PATH>` | Path to a directory or a manifest file |
| `--no-check-crates` | Skip checking that crate names in predicates exist on crates.io |
| `--require-qualified-dependencies` | Require a PM prefix such as `cargo:uuid` on named dependencies in registry manifests and local skills. Includes nested predicates. Wildcards and plugins validated as crates are exempt. |

Besides errors, it warns about a plugin that loads but does not work the same on every agent:

- a plugin name containing `.`, which Antigravity rejects;
- an Agent Plugins package with no `version`, which agents that cache plugins by version, such as Codex, may not refresh;
- a hook event handled only by agent-format hooks, which fire on that agent alone (see [Agent-specific hooks](../crate-authors/authoring-a-plugin.md#agent-specific-hooks));
- a skill file or folder that is not installed: a link that resolves outside its package, a broken link, or a link back into the skill.

### `symposium plugin import`

```bash
symposium plugin import <PATH> [--out <DIR>]
```

Turn a Claude Code plugin into an [Agent Plugins package](./agent-plugins.md) that Symposium loads, written to `<DIR>/<name>/`. The command refuses to overwrite an existing folder, and validates the result as [`plugin validate`](#symposium-plugin-validate) does.

| Flag | Description |
|------|-------------|
| `<PATH>` | The Claude Code plugin folder, the one holding `.claude-plugin/plugin.json` |
| `--out <DIR>` | Where to write the package. Defaults to the current directory |

What each part of the Claude Code plugin becomes:

| Claude Code | Package |
|-------------|---------|
| `.claude-plugin/plugin.json` | `plugin.json`, keeping `name`, `version`, `description`, `author`, `homepage`, `repository`, `license` and `keywords`. The name is rewritten to follow the [name rule](./agent-plugins.md#names). Without the file, the folder name is used. |
| `skills/` | Copied unchanged |
| `commands/*.md` | A skill each, `skills/<command>/SKILL.md`, named after the command. A command with no `description`, or whose name an existing skill already has, is left out. |
| `hooks/hooks.json` | `[[hooks]]` entries with `format = "claude"` in a `Symposium.toml`, each running its original command through `sh -c` |
| `.mcp.json` | `[[mcp_servers]]` entries in the same `Symposium.toml` |
| Other files | Copied unchanged, so the scripts a hook runs come along |

A `Symposium.toml` is written only when there are hooks or MCP servers. It then also declares `[[skills]] source.path = "skills"`, since a `Symposium.toml` beside `plugin.json` gets no default skill group.

Symposium runs a `format = "claude"` hook only in Claude Code, with `CLAUDE_PLUGIN_ROOT` set to the package folder, so the hook works as it did in the plugin. To run a hook in the other agents, add a [`format = "symposium"`](./plugin-definition.md#agent-specific-hooks) hook next to it.

Everything that is not imported is reported, one line each:

- `agents/`, `.lsp.json`, and `plugin.json` fields outside the list above, such as `userConfig`. The package format has no place for them.
- Hooks for an event Symposium does not handle, hooks whose `type` is not `command`, and hooks using a field other than `command` and `timeout`, such as `if` or `async`. `timeout` itself is dropped.
- `SessionStart` hooks whose `matcher` leaves out `startup`, such as `compact`: Symposium runs `SessionStart` hooks on every session start. The matcher of the others is dropped, with a warning.
- MCP servers that use `${CLAUDE_PLUGIN_ROOT}`, which agents do not expand outside a Claude Code plugin.

A skill that mentions `${CLAUDE_PLUGIN_ROOT}` is copied, with a warning: Claude Code only fills that in for the skills of its own plugins.

The imported plugin names no crate, so in a plugin source it stays dormant until enabled with [`symposium use`](./symposium-use.md).

### `symposium plugin try`

```bash
symposium plugin try <PATH>
symposium plugin try --remove <PATH or NAME>
```

Install a plugin you are writing in your agents, the way a user would have it, so you can open an agent and use it. `<PATH>` is a plugin directory (with a `Symposium.toml`), an [Agent Plugins package](./agent-plugins.md) directory (with a `plugin.json`) or a skill directory (with a `SKILL.md`).

The plugin is linked into `~/.symposium/plugins/` under its name, then the current workspace is synced. A plugin that names no dependency is also enabled in every workspace, as [`symposium use --global`](./symposium-use.md) would. Outside a workspace, such a plugin is installed for you right away, as `use --global` does there, its MCP servers included when `hook-scope` is `"global"`; Kiro and OpenCode, which read skills from a project only, get it at the next sync in a workspace. Symposium reads your directory in place, so an edit reaches your agents on the next sync: `symposium sync`, or the automatic one when an agent starts a session. Most agents then need a new session (Claude Code also takes `/reload-plugins`, Copilot CLI `/restart`).

A plugin with its own `depends-on` or predicates is left to them, as it is for its users: it is active only in workspaces where they hold. `try` names the dependency. When the sync installs none of the plugin's skills in the current workspace, it warns and skips the check below.

After syncing, `try` asks each configured agent what it loaded, using the agent's own listing command (none of them calls a model), and reports the plugin's installed skills it does not list:

| Agent | Command |
|-------|---------|
| Codex CLI | `codex debug prompt-input hi` |
| GitHub Copilot | `copilot skill list --json` |
| Goose | `goose skills list` |
| OpenCode | `opencode debug skill` |

Claude Code, Antigravity CLI and Kiro have no such command: start a new session in the project and run `/skills`. An agent whose command is not on `PATH` is skipped. Either way `try` says which agents it did not check, and why, under `-q` too. With `--json`, an agent that lists them all is an `agent_listed` event carrying `agent` and `skills`, the plugin's installed skills that agent confirmed (one it does not list is a warning instead), and an agent it did not check is an `agent_not_checked` event carrying `agent` and the `reason`.

`--remove` discards the trial: it removes the link and the enablement `try` added, and syncs, which removes everything installed for the plugin for you and in the current workspace, its MCP servers included, or only what was installed for you when it runs outside a workspace. Other workspaces are cleaned on their next sync. A directory in `~/.symposium/plugins/` that `try` did not link is left alone.

| Flag | Description |
|------|-------------|
| `<PATH>` | Path to the plugin or skill directory; with `--remove`, its path or the plugin name |
| `--remove` | Discard the trial |
