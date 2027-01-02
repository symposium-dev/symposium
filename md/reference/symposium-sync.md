# `symposium sync`

Synchronize skills with workspace dependencies.

## Usage

```bash
symposium sync
```

With the global `-v` flag, sync additionally shows each plugin, skill group, and skill that was evaluated and why each was included or skipped. With `--json`, stdout receives a JSON array of structured event objects (see [global options](./symposium.md#global-options)).

## Behavior

Must be run from within a workspace: a project some package manager finds from the current directory, such as a Cargo workspace. While the [configuration file](./configuration.md) cannot be read, sync stops with an error and changes nothing. Performs the following steps:

1. **Find the workspace**: asks each package manager for the project it finds: its root, its members, and the files whose change means a re-sync. For cargo, that is the Cargo workspace (via `cargo metadata`), its members, and `Cargo.lock`. If a package manager cannot describe the project and no other finds one, sync stops and shows its error (for cargo, cargo's own).

2. **Scan dependencies**: asks each package manager for the workspace's dependencies.

3. **Discover applicable skills**: loads plugin sources (from user config) and matches skill predicates against workspace dependencies. A `SKILL.md` that fails to load, such as one whose frontmatter is invalid or whose `name` is not a plain directory name, is skipped with a warning naming the file.

4. **Install skills**: for each configured agent, copies applicable `SKILL.md` files into the agent's expected skill directory (e.g., `.agents/skills/` for Antigravity/Copilot/Codex, `.kiro/skills/` for Kiro), except the skills the agent receives inside a plugin directory (see below). A `.gitignore` containing `*` is written into every new skill directory, and an empty `.symposium` marker file is dropped into each installed skill directory.

5. **Mirror workspace skills**: if `agents-syncing` is enabled (default), user-authored skills in `<workspace>/.agents/skills/` are propagated into the skill directories of any configured agent that doesn't natively use `.agents/skills/` (e.g., `.kiro/skills/`; Claude Code receives them in the workspace plugin, see below). See [Workspace skills](../workspace-skills.md).

6. **Clean up stale skills**: scans every agent's skills parent directory and removes any subdirectory containing the `.symposium` marker that wasn't installed (or propagated) this sync. Directories without the marker (user-managed) are left untouched. This step runs even when no agent is configured, so it also removes what was installed for agents since removed. If a registry cannot be read (a `path` that is missing, unreadable or itself a plugin, or a `git` registry that has not been fetched yet), sync warns, naming the registry, and skips this step, keeping the plugins installed for you as well: nothing is removed until it can be read again.

7. **Register hooks**: ensures hooks and MCP servers are registered for all configured agents, at the scope set by `hook-scope`: the user's home directory for `"global"` (the default), the project for `"project"` (MCP servers fall back to the user level for agents without a project-level file). Once they are registered, removes Symposium's hooks from the other scope (this project's files at `"global"`, the user's home directory at `"project"`), so once that removal succeeds only the scope `hook-scope` selects keeps them; when a file cannot be read or updated, both scopes keep them and sync warns. At `"project"`, the MCP servers Symposium registered in an agent's user-level file come out too once the project-level file is written, for agents that have one, unless a plugin source cannot be read; another project registers its own at its next sync. Unregisters hooks for agents no longer in the config, from the user's home directory and this project, and removes the MCP servers symposium registered for them from the user-level file and this workspace's files. A server symposium registered in this workspace's project-level file and no longer offers, for example after `symposium use --remove`, is removed too; one in a user-level file stays, since another workspace may still offer it, unless [`symposium use --remove`](./symposium-use.md#--remove) just disabled the plugin that declared it, or [`symposium plugin try --remove`](./symposium-plugin.md#symposium-plugin-try) just discarded it, and no enabled plugin still declares it. An MCP server symposium did not write is never removed, even when it shares a name with a plugin's server. An agent config file symposium cannot parse is left untouched: sync names it in a warning and carries on with the skills and the other agents, as it does when Symposium's hooks or MCP servers cannot be removed from a file. `symposium init` stops with that error when it registers hooks in the file at global scope, and only warns when it removes them, after a switch to project scope or for an agent no longer configured. A server that cannot be removed stays recorded, and a later sync removes it once the file can be written, except one withdrawn by `symposium use --remove` or `symposium plugin try --remove`: the warning names that server and the file, for you to remove it by hand.

8. **Install what hooks run**: for every hook of the plugins that apply to the workspace, acquires the [`source`](./plugin-definition.md#installation-sources) of its `command` installation and of its `requirements` when it is not installed yet (a `global = true` cargo source on every run, since only `cargo` can tell whether the version it declares is the one on your `$PATH`): a `cargo` source is installed with `cargo binstall`, or built with `cargo install`, and a `github` source is downloaded. A hook has only a few seconds to prepare its command, while this step has no time limit, so a tool that has to be built from source is installed here. Each install is announced before it starts and reported when it ends. A tool that had to be built from source is reported with the reason: `cargo-binstall` is not installed (after `cargo install cargo-binstall`, plugins that publish prebuilt binaries install in seconds rather than the minutes a build can take), `cargo binstall` found no prebuilt binary for your platform, or `cargo binstall` failed, for example offline. One that fails is reported and does not fail the sync, and the next `symposium sync` tries it again, including one whose source installed but whose [`install_commands`](./plugin-definition.md#installations) failed. Those commands run again too when the tool was reinstalled or updated since they last succeeded, and hooks do not run them on every event once they have. A `global = true` installation, which keeps no record of them, runs them on every sync. What is already installed is left alone, so a second sync installs nothing. Installations without a `source` are not installed by this step.

## Plugins enabled for every workspace

A plugin you enabled with [`symposium use --global`](./symposium-use.md) is installed for you, not copied into each project, whatever [`hook-scope`](./configuration.md) says. Sync compiles it into one plugin directory, `~/.symposium/installed/<plugin>/`, carrying all of its skills: its conditions count as met, since the plugin serves every workspace. Each configured agent that can install a plugin for you receives that directory:

| Agent | Where the plugin goes |
|-------|-----------------------|
| Claude Code | `~/.claude/skills/<plugin>/` (or `$CLAUDE_CONFIG_DIR/skills/<plugin>/`) |
| Codex CLI | `~/.codex/plugins/cache/symposium/<plugin>/<version>/` (or under `$CODEX_HOME`), registered and enabled in `config.toml` |
| GitHub Copilot | registered in `~/.copilot/settings.json` (or `$COPILOT_HOME/settings.json`) and loaded from `~/.symposium/installed/<plugin>/` |
| Antigravity CLI | `~/.gemini/config/plugins/<plugin>/` |
| Goose | `~/.agents/plugins/<plugin>/` (or `$GOOSE_PATH_ROOT/.agents/plugins/<plugin>/`) |

The directory's `plugin.json` carries the version the plugin is installed under, here and for the [plugins of a project](#plugins-for-this-project): the `version` its manifest declares when that is a semantic version; otherwise, for a package such as a crate, the version it resolved to (`0.1.1` for the crate `widget` 0.1.1); otherwise `0.0.0`, which is what a registry or workspace plugin that declares no version gets.

Such an agent gets no per-project copy of the plugin's skills, and copies an earlier sync left are cleaned up; every other agent keeps per-project copies. `symposium use --global` installs the plugin this way at once, whether or not it runs inside a workspace; outside one it leaves the per-project copies to the next sync in a workspace, and the MCP servers too when `hook-scope` is `"project"`. Agents load plugins when a session starts, so a plugin installed or updated by the automatic sync at session start, or by the one that follows a dependency change during a session, appears in the next session; that sync also tells the agent which plugins changed and how to load them now (in Claude Code, `/reload-plugins`; in Antigravity CLI, `/skills reload`; in Codex CLI, a new session; in GitHub Copilot, `/restart`). Goose picks such a plugin up with the next message. Dropping the `--global` entry, or removing the agent with `symposium init --remove-agent`, removes what symposium installed.

## Plugins for this project

Everything else that applies to the project, whether a registry plugin active by its own `depends-on`, a workspace member, an enabled dependency, or a plugin you enabled with `symposium use` for this workspace, is compiled into `.symposium/plugins/<plugin>/` at the workspace root. A `.symposium/.gitignore` containing `*` keeps that directory out of git.

| Agent | Where the plugin goes |
|-------|-----------------------|
| Claude Code | `.claude/skills/<plugin>/` at the workspace root, loaded as the plugin `<plugin>` in that project only |
| Every other agent | its skills, in the project, as above |

Claude Code then gets no per-skill copies of those skills, and the copies an earlier sync left are cleaned up. A plugin whose `.claude/skills/<plugin>/` is a directory of yours is left alone, and its skills arrive as per-skill copies instead. It loads project plugins only in a folder you trust, and only when started at the workspace root; see [Claude Code](./agents/claude.md#plugins). Dropping the `use` entry, or the dependency or gate that made the plugin apply, removes it from the project on the next sync, and so does removing the agent.

## Consent prompt

Before syncing, an interactive `symposium sync` asks about each dependency
whose source embeds an agent plugin that you have not decided about yet.
Depending on a crate means compiling its code, not letting its author inject
agent context, so these stay off until you say otherwise. Three answers:

- **Ask me later** (the default) — records nothing; you are asked again next time.
- **Enable** — recorded in `[plugins] auto-enable`, and installed by this same sync.
- **No — don't ask again** — recorded in `[plugins] disable`.

Only explicit answers are recorded, so hitting Enter through the prompt never
permanently declines anything. Escape leaves the remaining questions undecided.

To change an answer later, [`symposium use <crate> --remove`](./symposium-use.md#--remove)
drops it, and unless another entry still covers the crate, the next
interactive sync asks again.

Each question also says what the [audits list](./audits.md) says about the
plugin: audited by the `symposium-audits` list, or not audited. When the list
audits the crate but this release's payload cannot be checked against an
audit, it says why in a few words. When no list was read (it is off, the
default, or has never been fetched), the question has no audit part at all,
since nothing was checked:

```text
Dependency `tidy-crate` provides 1 skill group — audited by the `symposium-audits` list. Enable it?
Dependency `widget-lib` provides 1 skill group, 1 hook — not audited. Enable it?
Dependency `remote-skills` provides 1 skill group — not audited: its payload cannot be checked against an audit because it fetches skills with `source.git`. Enable it?
Dependency `widget-lib` provides 1 skill group, 1 hook. Enable it?   # no list read
```

An audit is information for your decision, not a decision: an audited plugin
is asked about like any other, and the answers record the same thing. A
[revoked](./audits.md#revocations) plugin is never asked about.

Without a terminal (piped output, CI, or an agent's shell tool), `symposium
sync` asks nothing and records nothing. After syncing it names the candidates
still awaiting consent, each with what it provides and its audit answer, and
how you decide. It speaks of "the user" so an agent that ran it leaves the
decision to you:

```text
dependency plugins awaiting the user's consent: `widget-lib` (1 skill group, 1 hook; not audited). They stay off until the user runs `symposium sync` in a terminal, which asks about each one, or `symposium use <name>`.
```

The prompt only runs in a real terminal session. The automatic sync below —
and anything else an agent triggers — never prompts. Instead, your agent is told
so it can point you here: pending candidates are named when a session starts,
each with the same audit answer (or none, when no list was read), and when your dependencies change mid-session the agent hears that there may be
new ones. [`symposium status`](./symposium-status.md) lists them as
`candidate`.

## Automatic sync

By default (`auto-sync = true`), `symposium sync` runs automatically during hook invocations. This keeps skills in sync with workspace dependencies without manual intervention. Set `auto-sync = false` in the user config to disable this and sync manually.

The automatic sync skips step 8, and installs, updates or sets up no [custom predicate](./plugin-definition.md#how-custom-predicates-work) tool either: it runs inside a hook, which cannot wait for a build, so it uses the tool as it already is and runs none of its `install_commands`. A predicate whose tool is not installed yet, or whose `install_commands` have not completed, evaluates as false there, so what it gates stays off until you run `symposium sync`, and a predicate's tool is updated only by `symposium sync --update check`. A hook whose tool is not installed yet installs it when it first fires, if that fits in the hook's [time limit](./plugin-definition.md#hook-semantics); otherwise run `symposium sync` yourself. When a tool could not be installed that way, your agent is told at the start of the next session which plugins have hooks that are not running, so it can point you here.

## Example

```bash
# One-time setup
symposium init --add-agent claude

# Sync skills for the current workspace
symposium sync
```
