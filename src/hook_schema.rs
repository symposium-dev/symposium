//! Hook payload types for communication between editor plugins and Symposium.

use anyhow::Result;
use std::{any::Any, fmt::Debug};

pub mod antigravity;
pub mod claude;
pub mod codex;
pub mod copilot;
pub mod goose;
pub mod kiro;
pub mod opencode;
pub mod symposium;

/// [`HookAgent`] and [`HookEvent`] are the SDK's: a plugin manifest names both
/// (`[[hooks]] agent = "claude"`, `event = "PreToolUse"`), and manifests cross
/// the package-manager boundary. Only the dispatch below: mapping an agent to
/// its wire-format handler: needs Symposium's agent modules, so it is a free
/// function rather than a method.
pub use symposium_sdk::hook::{HookAgent, HookEvent};

/// Normalize the lifecycle sources shared by supported agents without treating
/// agent-specific continuation modes as fresh or resumed sessions.
fn session_start_classification(source: Option<&str>) -> symposium::SessionStartClassification {
    match source {
        Some("startup" | "new") => symposium::SessionStartClassification::Fresh,
        Some("resume") => symposium::SessionStartClassification::Resumed,
        _ => symposium::SessionStartClassification::Unknown,
    }
}

/// Project the canonical classification back into the native source values
/// understood by Claude Code, Codex, and Copilot plugin hooks.
fn native_session_start_source(
    start: symposium::SessionStartClassification,
) -> Option<&'static str> {
    match start {
        symposium::SessionStartClassification::Fresh => Some("startup"),
        symposium::SessionStartClassification::Resumed => Some("resume"),
        _ => None,
    }
}

/// The handler that speaks `agent`'s wire format for `event`, if it has one.
pub fn agent_event(agent: HookAgent, event: HookEvent) -> Option<Box<dyn ErasedAgentHookEvent>> {
    match agent {
        HookAgent::Antigravity => antigravity::Antigravity.event(event),
        HookAgent::Claude => claude::ClaudeCode.event(event),
        HookAgent::Codex => codex::Codex.event(event),
        HookAgent::Copilot => copilot::Copilot.event(event),
        HookAgent::Goose => goose::Goose.event(event),
        HookAgent::Kiro => kiro::Kiro.event(event),
        HookAgent::OpenCode => opencode::OpenCode.event(event),
    }
}

/// Represents the data sent *from* an agent *to* a hook.
pub trait AgentHookInput: Debug {
    /// Parse an incoming JSON payload string into a concrete payload struct.
    fn parse_input(payload: &str) -> Result<Self>
    where
        Self: Sized;
    /// Convert this payload into the canonical symposium input event.
    fn to_symposium(&self) -> symposium::InputEvent;
    /// Convert a canonical symposium input event into this agent's payload.
    fn from_symposium(event: &symposium::InputEvent) -> Self
    where
        Self: Sized;
    /// Convert this payload into a JSON string for forwarding to plugins.
    fn to_string(&self) -> Result<String>;

    /// Whether this payload is an occurrence of the symposium event it maps
    /// to. An agent's native event can be broader than the canonical one
    /// (Antigravity's `PreInvocation` fires before every model call but stands
    /// in for `user-prompt-submit`), and a payload that is not such an
    /// occurrence is answered with the agent's neutral output and dispatched
    /// to nothing.
    fn should_dispatch(&self) -> bool {
        true
    }

    fn into_any(self: Box<Self>) -> Box<dyn Any>;
}

/// Represents the data sent *from* a hook *to* an agent.
pub trait AgentHookOutput: Debug {
    /// Parse raw stdout bytes from a hook handler into a concrete output struct.
    fn parse_output(output: &[u8]) -> anyhow::Result<Self>
    where
        Self: Sized;
    /// Convert a canonical symposium output event into this agent's output.
    fn from_symposium(event: &symposium::OutputEvent) -> Self
    where
        Self: Sized;
    /// Convert this agent's output into a canonical symposium output event.
    fn to_symposium(&self) -> symposium::OutputEvent;
    /// Convert this output into a JSON value to return to the agent.
    fn to_hook_output(&self) -> serde_json::Value;

    fn blocks(&self) -> bool {
        matches!(
            self.to_symposium(),
            symposium::OutputEvent::PreToolUse(o) if o.decision == symposium_sdk::hook::Decision::Deny
        )
    }

    fn into_any(self: Box<Self>) -> Box<dyn Any>;
}

/// Represents the "handler" for a specific kind of hook event
/// (e.g., a `PreToolUse` event coming from `claude`),
/// capable of parsing the native payloads and outputs
/// as well as converting from symposium types.
pub trait AgentHookEvent {
    type Input: AgentHookInput;
    type Output: AgentHookOutput;

    /// Parse an incoming JSON payload string into a concrete payload struct.
    fn parse_input(&self, payload: &str) -> anyhow::Result<Self::Input> {
        Self::Input::parse_input(payload)
    }
    /// Parse raw stdout bytes from a hook handler into a concrete output struct.
    fn parse_output(&self, output: &[u8]) -> anyhow::Result<Self::Output> {
        Self::Output::parse_output(output)
    }
    /// Convert a canonical symposium output event into this agent's output.
    fn translate_output(&self, output: &symposium::OutputEvent) -> Self::Output {
        Self::Output::from_symposium(output)
    }

    /// Serialize the final output Value to bytes for stdout.
    /// Default: JSON. Override for agents with different output formats (e.g., Kiro plain text).
    fn serialize_output(&self, output: &serde_json::Value) -> Vec<u8> {
        serde_json::to_vec(output).unwrap()
    }

    /// The response the agent receives for the final output Value.
    /// Default: its serialization on stdout, exit 0. Override for agents that
    /// read part of the output from the exit code instead (e.g., Kiro, which
    /// denies a tool call only through exit 2).
    fn respond(&self, output: &serde_json::Value) -> HookResponse {
        HookResponse::success(self.serialize_output(output))
    }

    fn blocked(&self, reason: &str) -> HookResponse {
        HookResponse::blocked(reason)
    }

    fn merge_output(&self, acc: &mut serde_json::Value, next: serde_json::Value) {
        crate::hook::merge(acc, next)
    }
}

/// What `symposium hook` hands back to the agent. Most agents read the
/// result from stdout, but blocking can hinge on the exit code, so the
/// response carries all three.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HookResponse {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub exit_code: u8,
}

impl HookResponse {
    /// Exit 0 with `stdout` for the agent to parse.
    pub fn success(stdout: Vec<u8>) -> Self {
        Self {
            stdout,
            ..Self::default()
        }
    }

    /// Exit 2 with `reason` on stderr, which every agent that honors exit
    /// codes reads as "blocked, and here is why".
    pub fn blocked(reason: &str) -> Self {
        Self {
            stdout: Vec::new(),
            stderr: reason.as_bytes().to_vec(),
            exit_code: 2,
        }
    }
}

/// Represents an agent that can handle hook events.
pub trait Agent {
    fn event(&self, event: HookEvent) -> Option<Box<dyn ErasedAgentHookEvent>>;
}

/// Erased version of [`AgentHookEvent`]. Represents the "handler" for a
/// specific kind of hook event (e.g., a `PreToolUse` event coming from `claude`),
/// capable of parsing the native payloads and outputs as well as
/// converting from symposium types.
pub trait ErasedAgentHookEvent {
    /// Parse an incoming JSON payload into a boxed `AgentHookPayload`.
    fn parse_input(&self, payload: &str) -> Result<Box<dyn AgentHookInput>>;

    /// Parses a stdout into a boxed `AgentHookOutput`.
    fn parse_output(&self, output: &[u8]) -> Result<Box<dyn AgentHookOutput>>;

    /// Convert a canonical symposium output event into a boxed agent output.
    fn translate_output(&self, output: &symposium::OutputEvent) -> Box<dyn AgentHookOutput>;

    /// Convert a canonical symposium input event into a boxed agent payload.
    fn translate_input(&self, input: &symposium::InputEvent) -> Box<dyn AgentHookInput>;

    /// The response for the final accumulated output (as JSON Value).
    /// Most agents take JSON on stdout; Kiro takes plain text, and exit 2 to deny.
    fn respond(&self, output: &serde_json::Value) -> HookResponse;

    fn blocked(&self, reason: &str) -> HookResponse;

    fn merge_output(&self, acc: &mut serde_json::Value, next: serde_json::Value);
}

struct ErasedAgentHookEventImpl<E: AgentHookEvent + 'static>(E);

impl<E> ErasedAgentHookEvent for ErasedAgentHookEventImpl<E>
where
    E: AgentHookEvent + 'static,
    E::Input: AgentHookInput + 'static,
    E::Output: AgentHookOutput + 'static,
{
    fn parse_input(&self, payload: &str) -> Result<Box<dyn AgentHookInput>> {
        let p = self.0.parse_input(payload)?;
        Ok(Box::new(p))
    }

    fn parse_output(&self, output: &[u8]) -> Result<Box<dyn AgentHookOutput>> {
        let o = self.0.parse_output(output)?;
        Ok(Box::new(o))
    }
    fn translate_output(&self, output: &symposium::OutputEvent) -> Box<dyn AgentHookOutput> {
        Box::new(self.0.translate_output(output))
    }

    fn translate_input(&self, input: &symposium::InputEvent) -> Box<dyn AgentHookInput> {
        Box::new(E::Input::from_symposium(input))
    }

    fn respond(&self, output: &serde_json::Value) -> HookResponse {
        self.0.respond(output)
    }

    fn blocked(&self, reason: &str) -> HookResponse {
        self.0.blocked(reason)
    }

    fn merge_output(&self, acc: &mut serde_json::Value, next: serde_json::Value) {
        self.0.merge_output(acc, next)
    }
}

/// Helper to erase a concrete `AgentHookEvent` into a trait object.
pub fn erase_agent_hook_event<E>(e: E) -> Box<dyn ErasedAgentHookEvent>
where
    E: AgentHookEvent + 'static,
    E::Input: AgentHookInput + 'static,
    E::Output: AgentHookOutput + 'static,
{
    Box::new(ErasedAgentHookEventImpl(e))
}
