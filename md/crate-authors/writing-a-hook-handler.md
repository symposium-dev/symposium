# Writing a hook handler

This guide walks through writing a symposium hook handler in Rust using the `symposium-sdk` crate. The same binary runs as a plugin hook that Symposium installs and dispatches, and directly under each agent that runs hooks, with no Symposium installed.

## Step 1. Create a new binary crate

Create your new crate. A separate crate next to your library (for example `my-crate-hooks`) keeps the SDK out of your library's dependencies:

```bash
cargo new my-crate-hooks
cd my-crate-hooks
```

And then add symposium-sdk to your dependencies, along with `anyhow`, which the handler methods return:

```bash
cargo add symposium-sdk anyhow
```

## Step 2. Write the handler

A hook handler is a program that reads a JSON event on stdin and writes a JSON response to stdout. The `symposium-sdk` crate provides a `HookHandler` trait and a `hook_main()` harness that handles the plumbing.

Implement `HookHandler` and override the methods for the events you care about:

```rust
// src/main.rs
use std::process::ExitCode;
use symposium_sdk::hook::{HookHandler, PreToolUseInput, PreToolUseOutput, hook_main};

// The shell tool's name in Claude Code and Codex, Copilot, Antigravity, and Kiro.
const SHELL_TOOLS: &[&str] = &["Bash", "bash", "run_command", "execute_bash"];

struct MyHook;

impl HookHandler for MyHook {
    async fn pre_tool_use(&self, event: &PreToolUseInput) -> anyhow::Result<PreToolUseOutput> {
        if SHELL_TOOLS.contains(&event.tool_name.as_str()) {
            Ok(PreToolUseOutput::context("Remember: prefer non-destructive commands"))
        } else {
            Ok(PreToolUseOutput::default())
        }
    }
}

fn main() -> ExitCode {
    hook_main(MyHook)
}
```

The `hook_main()` function:

1. Reads one event from stdin: Symposium's canonical JSON, as Symposium sends it, or the calling agent's own JSON (see [Run it without Symposium](#run-it-without-symposium)).
2. Converts it into an `Input` event.
3. Calls `handler.handle_event()` once, which dispatches to the appropriate method.
4. Answers in the format it read. An agent always gets its own answer, a neutral one when the handler returns the default (no-op) output; in Symposium's format only the default output writes nothing. A `Decision::Deny` is written even without a reason.

The older `run()` harness reads canonical JSON only, so it works as a plugin hook but not directly under an agent.

You only need to override the methods you care about — unimplemented methods return the default (empty) output for their event type.

`tool_name` arrives exactly as the agent sent it, and `tool_input` keeps the agent's own argument names, so check every name you want to handle (Antigravity's shell, for example, takes `CommandLine` rather than `command`); see [Matcher](../reference/hook-events.md#matcher).

## Step 3. Register it in your plugin manifest

Publish the handler to crates.io, then reference it as a hook command in your plugin's `Symposium.toml`:

```toml
[[hooks]]
name = "check-usage"
event = "PreToolUse"
matcher = "^(Bash|bash|run_command|execute_bash)$"
command = { source = "cargo", crate = "my-crate-hooks", executable = "my-crate-hooks" }
```

Symposium installs the binary (with `cargo binstall` or `cargo install`) the first time the hook runs. A manifest shipped in your crate needs nothing else; a recommendations-repository entry also sets `name` and `depends-on` (see [Authoring a plugin](./authoring-a-plugin.md)).

The same manifest bundles the hook with the rest of your plugin: skills in a `skills/` directory next to it, and helper tools the agent runs as `[subcommand.<name>]` entries pointing at an installation. Users get all of it together through `symposium use` or when Symposium discovers your crate among their dependencies; see [Authoring a plugin](./authoring-a-plugin.md#step-2-add-skills-hooks-andor-mcp-servers).

## Run it without Symposium

A binary built on `hook_main()` also runs when an agent invokes it directly, so you can register it in the agent's own hook configuration. Symposium is not involved: the user installs the binary (`cargo install my-crate-hooks`) and the command must be on their `PATH`.

Pass the agent, and for agents whose input does not name the event, the event too:

| Agent | Command to register |
|-------|---------------------|
| Claude Code | `my-crate-hooks --agent claude` |
| Codex CLI | `my-crate-hooks --agent codex` |
| GitHub Copilot CLI | `my-crate-hooks --agent copilot --event <event>`, one entry per event |
| Kiro | `my-crate-hooks --agent kiro` |
| Antigravity CLI | `my-crate-hooks --agent antigravity --event <event>`, one entry per event |

`<event>` is `pre-tool-use`, `post-tool-use`, `user-prompt-submit`, `session-start` or `stop` (Copilot and Kiro run no `stop` hook). Each agent's page under [Supported agents](../reference/supported-agents.md) says where its hook file lives. For Claude Code, in `.claude/settings.json`:

```json
{
  "hooks": {
    "PreToolUse": [
      { "hooks": [{ "type": "command", "command": "my-crate-hooks --agent claude" }] }
    ]
  }
}
```

For the Copilot CLI, in `.github/hooks/my-crate-hooks.json`:

```json
{
  "version": 1,
  "hooks": {
    "preToolUse": [
      { "type": "command", "bash": "my-crate-hooks --agent copilot --event pre-tool-use" }
    ]
  }
}
```

Without `--agent`, the binary works out the format from the input: Symposium's canonical JSON, or an input that names its event, read as Claude Code, Codex (an input with a `turn_id`) or Kiro. Copilot's own camelCase input and Antigravity's name no event, so those registrations need both options. Leave `--agent` out only in a hook file that several agents read.

Copilot also runs the hooks in `.claude/settings.json`, and a hook registered under a PascalCase event name (`PreToolUse`, as Claude Code writes it) gets a Claude-style input that names its event and uses Claude's tool names, so the binary answers it as Claude Code. A binary registered both there and in `.github/hooks/` runs twice on each Copilot event.

The answer follows each agent's rules, the same ones Symposium applies (see [how each agent receives the decision](../reference/hook-events.md#pretooluse-output)): Codex and Kiro cannot apply `updated_input`, so the call runs unchanged and the binary says so on stderr. When the handler returns an error or the input cannot be read, the binary writes the error on stderr and exits 1, which Claude Code, Codex and Kiro report without blocking anything. When Copilot runs it (`--agent copilot`, or `COPILOT_CLI` set, as it is for the hooks Copilot runs from `.claude/settings.json`) it exits 0 instead, because Copilot denies the tool call on any non-zero exit. A panic in the handler still exits non-zero.

Codex runs a hook only after you trust it in `/hooks`.

## Output types

Each handler method returns its event-specific output type:

| Method | Return type | Key fields |
|--------|-------------|------------|
| `pre_tool_use` | `PreToolUseOutput` | `decision`, `additional_context`, `updated_input` |
| `post_tool_use` | `PostToolUseOutput` | `additional_context` |
| `user_prompt_submit` | `UserPromptSubmitOutput` | `additional_context` |
| `session_start` | `SessionStartOutput` | `additional_context` |
| `stop` | `StopOutput` | `additional_context` |

Each output type has convenience constructors:

- `::default()`: empty output, no-op.
- `::context("...")`: inject text into the agent's context. On `Stop`, agents treat this output differently; see [`Stop` output](../reference/hook-events.md#stop-output).
- `PreToolUseOutput::with_updated_input(value)`: replace the tool input. Not every agent can apply a rewrite; see [how each agent receives the decision](../reference/hook-events.md#pretooluse-output).
- `PreToolUseOutput::deny("reason")`: block the tool call with a reason.

Return `Err(...)` from any method to report an error (exit code 1, message on stderr; exit code 0 when Copilot runs the hook).

## The `HookHandler` trait

```rust
pub trait HookHandler {
    async fn handle_event(&self, input: &Input) -> anyhow::Result<Output> { /* dispatches */ }
    async fn pre_tool_use(&self, event: &PreToolUseInput) -> anyhow::Result<PreToolUseOutput> { /* default */ }
    async fn post_tool_use(&self, event: &PostToolUseInput) -> anyhow::Result<PostToolUseOutput> { /* default */ }
    async fn user_prompt_submit(&self, event: &UserPromptSubmitInput) -> anyhow::Result<UserPromptSubmitOutput> { /* default */ }
    async fn session_start(&self, event: &SessionStartInput) -> anyhow::Result<SessionStartOutput> { /* default */ }
    async fn stop(&self, event: &StopInput) -> anyhow::Result<StopOutput> { /* default */ }
}
```

Override `handle_event` only if you need custom dispatch logic (e.g., shared state across events). Otherwise, just override the per-event methods.

## Testing locally

You can test your handler by piping JSON directly, in Symposium's canonical format:

```bash
cargo build
echo '{"PreToolUse":{"tool_name":"Bash","tool_input":{"command":"rm -rf /"},"session_id":null,"cwd":"/tmp"}}' \
  | ./target/debug/my-crate-hooks
```

or in an agent's own format, with the options you register it with:

```bash
echo '{"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"rm -rf /"},"cwd":"/tmp"}' \
  | ./target/debug/my-crate-hooks --agent claude
echo '{"toolName":"bash","toolArgs":"{\"command\":\"rm -rf /\"}","cwd":"/tmp"}' \
  | ./target/debug/my-crate-hooks --agent copilot --event pre-tool-use
```

Each agent's payload is described in [Agent details](../design/agent-details/README.md). To run it through Symposium the way an agent does, see [Try it in a project](./authoring-a-plugin.md#step-4-try-it-in-a-project).

## Example: blocking destructive commands

This example checks each agent's shell tool, reading Antigravity's `CommandLine` where the others have `command`.

```rust
{{#include ../../symposium-sdk/examples/block_destructive.rs}}
```

## Example: injecting context on session start

```rust
{{#include ../../symposium-sdk/examples/inject_context.rs}}
```
