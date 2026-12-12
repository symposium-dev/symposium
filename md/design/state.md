# State

Documents the kind of state maintained by the Symposium agent.

## `state.toml`

`state.toml` in the config directory (`~/.symposium/`) holds what Symposium needs to remember between runs, as opposed to what the user configures. It records the version of the binary that last wrote it, the last update check, the MCP server ledger, and the trial enablement and trial MCP servers below. A file that cannot be parsed loads as the defaults.

## MCP server ledger

Every MCP server entry Symposium writes into an agent's config is recorded as one `[[mcp-server]]` table:

```toml
[[mcp-server]]
agent = "claude"
file = "/Users/me/.claude.json"
name = "demo"
```

`file` is the path `Agent::mcp_config_path` returned when the entry was written. Removing MCP servers goes through this ledger only: an entry comes out of the file it was written to, and leaves the ledger once that succeeds (a failure is named in a warning and keeps it: a later sync retries an entry that is still stale, such as one left at the other hook scope or for an agent no longer configured, but not one withdrawn by `use --remove` or `plugin try --remove`, since the next sync no longer knows its name was withdrawn; the warning names that server and file for the user to remove).

The ledger exists because a server name is not proof of ownership. A user, or their team in a committed project file, may have their own server named like a plugin's, in an agent Symposium does not manage. Removing by name deleted those. Nothing can be marked inside the agent files instead: several agents reject unknown keys, and JSON has no comments.

The ledger is per machine. An entry Symposium did not write on this machine, including one written by an earlier version that had no ledger, is never removed automatically.

## Trial enablement

`symposium plugin try` enables a dormant plugin with a global `use` entry. When it adds that entry, it records the plugin's name in `trial-use`:

```toml
trial-use = ["dormant-kit"]
```

`--remove` drops the entry only when the name is listed there. `symposium use --global --remove` clears the name too when it removes that entry, so an entry the user writes again afterwards is theirs. The user may have written the same entry before trying the plugin, and it must survive the trial; and the manifest may have gained a gate since, so whether the plugin is dormant now says nothing about who added the entry.

## Trial MCP servers

`symposium plugin try` also records the names of the MCP servers the tried plugin declares, under the plugin's name:

```toml
[trial-mcp-servers]
served-kit = ["served-kit-server"]
```

`--remove` takes these names out of `state.toml` and unregisters them along with the ones the plugin declares when read through its link. That read fails once the plugin's directory is deleted or no longer loads, and without the record its servers would stay in the user-level files, which no project cleanup reaches. Trying the same directory again adds the names its manifest declares by then. Removal still goes through the [ledger](#mcp-server-ledger) only, and keeps a name an active plugin still declares.

## Agent choices

`detected-agents` records the last confirmed detection snapshot. `explicit-agents`
records agents selected with `--add-agent` or by checking an initially unchecked
box. These remain selected even when their config directory disappears. Accepting
an automatically checked box does not make it explicit. Deselecting or removing an
agent clears its explicit status; removing a currently detected agent also records
it in detection history so the next prompt does not immediately re-add it.

An absent `explicit-agents` field means the state predates choice tracking: the
configured agents migrate as explicit choices. An empty array means migration has
already happened and all selections are detection-managed. Updates preserve the
MCP ledger and update-check timestamp.
