# Codex CLI

Config name: `codex`

## Skills

| Scope | Path |
|-------|------|
| Project | `.agents/skills/<name>/SKILL.md` |

A skill symposium copies in while a session runs, for example after the agent adds a dependency whose plugin you enabled, is listed from the next turn only when the project's `.agents/skills/` existed when the session started; otherwise it may need a new session (`/new`). Symposium does not record whether that directory existed when the session started, so for every skill it copies in or updates during a session it tells the agent which skills it added and to suggest a new session, even when Codex would list them on the next turn.

## Plugins

A plugin enabled with `symposium use --global` is installed for you as a Codex plugin:

| What | Where |
|------|-------|
| Marketplace | `[marketplaces.symposium]` in `~/.codex/config.toml`, pointing at `~/.symposium/installed/` |
| Enablement | `[plugins."<plugin>@symposium"]` in the same file |
| Plugin files | `~/.codex/plugins/cache/symposium/<plugin>/<version>/` |

All three follow `$CODEX_HOME` when it is set. `<version>` is the [version the plugin was installed under](../symposium-sync.md#plugins-enabled-for-every-workspace): a crate's own version, or `0.0.0` for a plugin that has none. Codex lists the plugin in `/plugins` and loads it in every project. Turning it off there writes `enabled = false`, which symposium leaves alone; `codex plugin remove` is undone by the next sync, so remove it with `symposium use --remove --global <plugin>`. A plugin installed while a session runs appears in the next session.

## Hooks

Symposium merges hook entries into Codex's `hooks.json`.

| Scope | File |
|-------|------|
| Project | `.codex/hooks.json` |
| Global | `~/.codex/hooks.json` (`$CODEX_HOME/hooks.json` when set) |

Events registered: `PreToolUse`, `PostToolUse`, `UserPromptSubmit`, `SessionStart`, `Stop` (PascalCase).

Output format: JSON. For `PreToolUse`, exit code 2 blocks the tool call. For `Stop`, exit code 2 makes Codex continue, using stderr as the continuation prompt.

**Caveat:** Codex runs a hook only after you trust it. Until then it skips the hook, warning at startup; open `/hooks` in Codex to review and trust symposium's entries. A changed entry needs trusting again. Project hooks also require the project itself to be trusted.

## MCP servers

| Scope | File | Key |
|-------|------|-----|
| Global | `~/.codex/config.toml` (`$CODEX_HOME/config.toml` when set) | `[mcp_servers.<name>]` |

Codex reads no project-level MCP file, so a project-scoped registration goes to the global file.
