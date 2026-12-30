use serde::{Deserialize, Serialize};

use crate::hook_schema::{
    Agent, AgentHookEvent, AgentHookInput, AgentHookOutput, erase_agent_hook_event, symposium,
};

pub struct Codex;
impl Agent for Codex {
    fn event(&self, event: super::HookEvent) -> Option<Box<dyn super::ErasedAgentHookEvent>> {
        match event {
            super::HookEvent::PreToolUse => Some(erase_agent_hook_event(CodexPreToolUseEvent)),
            super::HookEvent::PostToolUse => Some(erase_agent_hook_event(CodexPostToolUseEvent)),
            super::HookEvent::UserPromptSubmit => {
                Some(erase_agent_hook_event(CodexUserPromptSubmitEvent))
            }
            super::HookEvent::SessionStart => Some(erase_agent_hook_event(CodexSessionStartEvent)),
            super::HookEvent::Stop => Some(erase_agent_hook_event(CodexStopEvent)),
            _ => None,
        }
    }
}

macro_rules! codex_event {
    ($event:ident, $input:ident, $output:ident) => {
        pub struct $event;
        impl AgentHookEvent for $event {
            type Input = $input;
            type Output = $output;
        }
    };
}

codex_event!(
    CodexPreToolUseEvent,
    CodexPreToolUseInput,
    CodexPreToolUseOutput
);
codex_event!(
    CodexPostToolUseEvent,
    CodexPostToolUseInput,
    CodexPostToolUseOutput
);
codex_event!(
    CodexUserPromptSubmitEvent,
    CodexUserPromptSubmitInput,
    CodexUserPromptSubmitOutput
);
codex_event!(
    CodexSessionStartEvent,
    CodexSessionStartInput,
    CodexSessionStartOutput
);
codex_event!(CodexStopEvent, CodexStopInput, CodexStopOutput);

fn codex_hook_output_from_symposium(
    event_name: &str,
    event: &symposium::OutputEvent,
) -> Option<serde_json::Value> {
    let ctx = event.additional_context()?;
    Some(
        serde_json::json!({ "hookSpecificOutput": { "hookEventName": event_name, "additionalContext": ctx } }),
    )
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CodexHookSpecificOutput {
    #[serde(rename = "hookEventName", default)]
    pub hook_event_name: String,
    #[serde(
        rename = "additionalContext",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub additional_context: Option<String>,
    #[serde(
        rename = "permissionDecision",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub permission_decision: Option<String>,
    #[serde(
        rename = "permissionDecisionReason",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub permission_decision_reason: Option<String>,
    #[serde(flatten)]
    pub rest: serde_json::Map<String, serde_json::Value>,
}

// ── PreToolUse ────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CodexPreToolUseInput {
    pub hook_event_name: String,
    pub tool_name: String,
    #[serde(default)]
    pub tool_input: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_use_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(flatten)]
    pub rest: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CodexPreToolUseOutput {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(rename = "continue", skip_serializing_if = "Option::is_none")]
    pub do_continue: Option<bool>,
    #[serde(rename = "stopReason", skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    #[serde(rename = "systemMessage", skip_serializing_if = "Option::is_none")]
    pub system_message: Option<String>,
    #[serde(rename = "hookSpecificOutput", skip_serializing_if = "Option::is_none")]
    pub hook_specific_output: Option<CodexHookSpecificOutput>,
    #[serde(flatten)]
    pub rest: serde_json::Map<String, serde_json::Value>,
}

impl AgentHookInput for CodexPreToolUseInput {
    fn parse_input(payload: &str) -> anyhow::Result<Self> {
        Ok(serde_json::from_str(payload)?)
    }
    fn to_symposium(&self) -> symposium::InputEvent {
        symposium::InputEvent::PreToolUse(symposium::PreToolUseInput::new(
            self.tool_name.clone(),
            self.tool_input.clone(),
            self.session_id.clone(),
            self.cwd.clone(),
        ))
    }
    fn from_symposium(event: &symposium::InputEvent) -> Self {
        let symposium::InputEvent::PreToolUse(p) = event else {
            panic!("wrong event")
        };
        Self {
            hook_event_name: "PreToolUse".into(),
            tool_name: p.tool_name.clone(),
            tool_input: p.tool_input.clone(),
            tool_use_id: None,
            session_id: p.session_id.clone(),
            cwd: p.cwd.clone(),
            model: None,
            turn_id: None,
            rest: Default::default(),
        }
    }
    fn to_string(&self) -> anyhow::Result<String> {
        serde_json::to_string(self).map_err(Into::into)
    }
    fn into_any(self: Box<Self>) -> Box<dyn std::any::Any> {
        self
    }
}

impl AgentHookOutput for CodexPreToolUseOutput {
    fn parse_output(output: &[u8]) -> anyhow::Result<Self> {
        if output.is_empty() {
            return Ok(Self::default());
        }
        Ok(serde_json::from_slice(output)?)
    }
    fn from_symposium(event: &symposium::OutputEvent) -> Self {
        let symposium::OutputEvent::PreToolUse(o) = event else {
            return Self::default();
        };
        if o.updated_input.is_some() {
            // Codex applies `updatedInput` only with `permissionDecision:
            // "allow"`, which would approve the rewritten call on the plugin's
            // behalf, and it has no `ask` to leave the decision to the user.
            tracing::warn!(
                "Codex cannot rewrite a tool call without auto-approving it; ignoring the hook's updated input"
            );
        }
        if !matches!(o.decision, symposium_sdk::hook::Decision::Deny) {
            return codex_hook_output_from_symposium("PreToolUse", event)
                .map(|v| serde_json::from_value(v).unwrap())
                .unwrap_or_default();
        }
        Self {
            hook_specific_output: Some(CodexHookSpecificOutput {
                hook_event_name: "PreToolUse".into(),
                permission_decision: Some("deny".into()),
                permission_decision_reason: o.additional_context.clone(),
                ..Default::default()
            }),
            ..Default::default()
        }
    }
    fn to_symposium(&self) -> symposium::OutputEvent {
        let h = self.hook_specific_output.as_ref();
        let denied = matches!(self.decision.as_deref(), Some("block") | Some("deny"))
            || h.and_then(|h| h.permission_decision.as_deref()) == Some("deny");
        let (decision, context) = if denied {
            let reason = self
                .reason
                .clone()
                .or_else(|| h.and_then(|h| h.permission_decision_reason.clone()))
                .or_else(|| h.and_then(|h| h.additional_context.clone()));
            (symposium_sdk::hook::Decision::Deny, reason)
        } else {
            (
                symposium_sdk::hook::Decision::Allow,
                h.and_then(|h| h.additional_context.clone()),
            )
        };
        symposium::OutputEvent::PreToolUse(symposium::PreToolUseOutput::new(
            decision, context, None,
        ))
    }
    fn to_hook_output(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap()
    }
    fn into_any(self: Box<Self>) -> Box<dyn std::any::Any> {
        self
    }
}

// ── PostToolUse ───────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CodexPostToolUseInput {
    pub hook_event_name: String,
    pub tool_name: String,
    #[serde(default)]
    pub tool_input: serde_json::Value,
    #[serde(default)]
    pub tool_response: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_use_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(flatten)]
    pub rest: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CodexPostToolUseOutput {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(rename = "continue", skip_serializing_if = "Option::is_none")]
    pub do_continue: Option<bool>,
    #[serde(rename = "hookSpecificOutput", skip_serializing_if = "Option::is_none")]
    pub hook_specific_output: Option<CodexHookSpecificOutput>,
    #[serde(flatten)]
    pub rest: serde_json::Map<String, serde_json::Value>,
}

impl AgentHookInput for CodexPostToolUseInput {
    fn parse_input(payload: &str) -> anyhow::Result<Self> {
        Ok(serde_json::from_str(payload)?)
    }
    fn to_symposium(&self) -> symposium::InputEvent {
        symposium::InputEvent::PostToolUse(symposium::PostToolUseInput::new(
            self.tool_name.clone(),
            self.tool_input.clone(),
            self.tool_response.clone(),
            self.session_id.clone(),
            self.cwd.clone(),
        ))
    }
    fn from_symposium(event: &symposium::InputEvent) -> Self {
        let symposium::InputEvent::PostToolUse(p) = event else {
            panic!("wrong event")
        };
        Self {
            hook_event_name: "PostToolUse".into(),
            tool_name: p.tool_name.clone(),
            tool_input: p.tool_input.clone(),
            tool_response: p.tool_response.clone(),
            tool_use_id: None,
            session_id: p.session_id.clone(),
            cwd: p.cwd.clone(),
            model: None,
            turn_id: None,
            rest: Default::default(),
        }
    }
    fn to_string(&self) -> anyhow::Result<String> {
        serde_json::to_string(self).map_err(Into::into)
    }
    fn into_any(self: Box<Self>) -> Box<dyn std::any::Any> {
        self
    }
}

impl AgentHookOutput for CodexPostToolUseOutput {
    fn parse_output(output: &[u8]) -> anyhow::Result<Self> {
        if output.is_empty() {
            return Ok(Self::default());
        }
        Ok(serde_json::from_slice(output)?)
    }
    fn from_symposium(event: &symposium::OutputEvent) -> Self {
        codex_hook_output_from_symposium("PostToolUse", event)
            .map(|v| serde_json::from_value(v).unwrap())
            .unwrap_or_default()
    }
    fn to_symposium(&self) -> symposium::OutputEvent {
        symposium::OutputEvent::PostToolUse(symposium::PostToolUseOutput::new(
            self.hook_specific_output
                .as_ref()
                .and_then(|h| h.additional_context.clone()),
        ))
    }
    fn to_hook_output(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap()
    }
    fn blocks(&self) -> bool {
        self.decision.as_deref() == Some("block")
    }
    fn into_any(self: Box<Self>) -> Box<dyn std::any::Any> {
        self
    }
}

// ── UserPromptSubmit ──────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CodexUserPromptSubmitInput {
    pub hook_event_name: String,
    #[serde(default)]
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(flatten)]
    pub rest: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CodexUserPromptSubmitOutput {
    #[serde(rename = "continue", skip_serializing_if = "Option::is_none")]
    pub do_continue: Option<bool>,
    #[serde(rename = "hookSpecificOutput", skip_serializing_if = "Option::is_none")]
    pub hook_specific_output: Option<CodexHookSpecificOutput>,
    #[serde(flatten)]
    pub rest: serde_json::Map<String, serde_json::Value>,
}

impl AgentHookInput for CodexUserPromptSubmitInput {
    fn parse_input(payload: &str) -> anyhow::Result<Self> {
        Ok(serde_json::from_str(payload)?)
    }
    fn to_symposium(&self) -> symposium::InputEvent {
        symposium::InputEvent::UserPromptSubmit(symposium::UserPromptSubmitInput::new(
            self.prompt.clone(),
            self.session_id.clone(),
            self.cwd.clone(),
        ))
    }
    fn from_symposium(event: &symposium::InputEvent) -> Self {
        let symposium::InputEvent::UserPromptSubmit(p) = event else {
            panic!("wrong event")
        };
        Self {
            hook_event_name: "UserPromptSubmit".into(),
            prompt: p.prompt.clone(),
            session_id: p.session_id.clone(),
            cwd: p.cwd.clone(),
            model: None,
            turn_id: None,
            rest: Default::default(),
        }
    }
    fn to_string(&self) -> anyhow::Result<String> {
        serde_json::to_string(self).map_err(Into::into)
    }
    fn into_any(self: Box<Self>) -> Box<dyn std::any::Any> {
        self
    }
}

impl AgentHookOutput for CodexUserPromptSubmitOutput {
    fn parse_output(output: &[u8]) -> anyhow::Result<Self> {
        if output.trim_ascii().is_empty() {
            return Ok(Self::default());
        }
        Ok(serde_json::from_slice(output).unwrap_or_else(|_| {
            Self::from_symposium(&symposium::OutputEvent::with_context(
                super::HookEvent::UserPromptSubmit,
                String::from_utf8_lossy(output).trim().to_string(),
            ))
        }))
    }
    fn from_symposium(event: &symposium::OutputEvent) -> Self {
        codex_hook_output_from_symposium("UserPromptSubmit", event)
            .map(|v| serde_json::from_value(v).unwrap())
            .unwrap_or_default()
    }
    fn to_symposium(&self) -> symposium::OutputEvent {
        symposium::OutputEvent::UserPromptSubmit(symposium::UserPromptSubmitOutput::new(
            self.hook_specific_output
                .as_ref()
                .and_then(|h| h.additional_context.clone()),
        ))
    }
    fn to_hook_output(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap()
    }
    fn blocks(&self) -> bool {
        self.rest
            .get("decision")
            .and_then(serde_json::Value::as_str)
            == Some("block")
    }
    fn into_any(self: Box<Self>) -> Box<dyn std::any::Any> {
        self
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CodexStopInput {
    pub hook_event_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(flatten)]
    pub rest: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CodexStopOutput {
    #[serde(flatten)]
    pub rest: serde_json::Map<String, serde_json::Value>,
}

impl AgentHookInput for CodexStopInput {
    fn parse_input(payload: &str) -> anyhow::Result<Self> {
        Ok(serde_json::from_str(payload)?)
    }
    fn to_symposium(&self) -> symposium::InputEvent {
        symposium::InputEvent::Stop(symposium::StopInput::new(
            self.session_id.clone(),
            self.cwd.clone(),
        ))
    }
    fn from_symposium(event: &symposium::InputEvent) -> Self {
        let symposium::InputEvent::Stop(p) = event else {
            panic!("wrong event")
        };
        Self {
            hook_event_name: "Stop".into(),
            session_id: p.session_id.clone(),
            cwd: p.cwd.clone(),
            rest: Default::default(),
        }
    }
    fn to_string(&self) -> anyhow::Result<String> {
        serde_json::to_string(self).map_err(Into::into)
    }
    fn into_any(self: Box<Self>) -> Box<dyn std::any::Any> {
        self
    }
}

impl AgentHookOutput for CodexStopOutput {
    fn parse_output(output: &[u8]) -> anyhow::Result<Self> {
        if output.is_empty() {
            return Ok(Self::default());
        }
        Ok(serde_json::from_slice(output)?)
    }
    fn from_symposium(_event: &symposium::OutputEvent) -> Self {
        Self::default()
    }
    fn to_symposium(&self) -> symposium::OutputEvent {
        symposium::OutputEvent::Stop(symposium::StopOutput::default())
    }
    fn to_hook_output(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap()
    }
    fn into_any(self: Box<Self>) -> Box<dyn std::any::Any> {
        self
    }
}

// ── SessionStart ──────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CodexSessionStartInput {
    pub hook_event_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(flatten)]
    pub rest: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CodexSessionStartOutput {
    #[serde(rename = "continue", skip_serializing_if = "Option::is_none")]
    pub do_continue: Option<bool>,
    #[serde(rename = "hookSpecificOutput", skip_serializing_if = "Option::is_none")]
    pub hook_specific_output: Option<CodexHookSpecificOutput>,
    #[serde(flatten)]
    pub rest: serde_json::Map<String, serde_json::Value>,
}

impl AgentHookInput for CodexSessionStartInput {
    fn parse_input(payload: &str) -> anyhow::Result<Self> {
        Ok(serde_json::from_str(payload)?)
    }
    fn to_symposium(&self) -> symposium::InputEvent {
        let input = symposium::SessionStartInput::new(self.session_id.clone(), self.cwd.clone())
            .with_start(super::session_start_classification(
                self.rest.get("source").and_then(|value| value.as_str()),
            ));
        symposium::InputEvent::SessionStart(input)
    }
    fn from_symposium(event: &symposium::InputEvent) -> Self {
        let symposium::InputEvent::SessionStart(p) = event else {
            panic!("wrong event")
        };
        let mut rest = serde_json::Map::new();
        if let Some(source) = super::native_session_start_source(p.start) {
            rest.insert("source".into(), serde_json::Value::String(source.into()));
        }
        Self {
            hook_event_name: "SessionStart".into(),
            session_id: p.session_id.clone(),
            cwd: p.cwd.clone(),
            model: None,
            rest,
        }
    }
    fn to_string(&self) -> anyhow::Result<String> {
        serde_json::to_string(self).map_err(Into::into)
    }
    fn into_any(self: Box<Self>) -> Box<dyn std::any::Any> {
        self
    }
}

impl AgentHookOutput for CodexSessionStartOutput {
    fn parse_output(output: &[u8]) -> anyhow::Result<Self> {
        if output.trim_ascii().is_empty() {
            return Ok(Self::default());
        }
        Ok(serde_json::from_slice(output).unwrap_or_else(|_| {
            Self::from_symposium(&symposium::OutputEvent::with_context(
                super::HookEvent::SessionStart,
                String::from_utf8_lossy(output).trim().to_string(),
            ))
        }))
    }
    fn from_symposium(event: &symposium::OutputEvent) -> Self {
        codex_hook_output_from_symposium("SessionStart", event)
            .map(|v| serde_json::from_value(v).unwrap())
            .unwrap_or_default()
    }
    fn to_symposium(&self) -> symposium::OutputEvent {
        symposium::OutputEvent::SessionStart(symposium::SessionStartOutput::new(
            self.hook_specific_output
                .as_ref()
                .and_then(|h| h.additional_context.clone()),
        ))
    }
    fn to_hook_output(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap()
    }
    fn into_any(self: Box<Self>) -> Box<dyn std::any::Any> {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_on_session_start_and_prompt_is_context() {
        let session = CodexSessionStartOutput::parse_output(b"Project rule\n").unwrap();
        assert_eq!(
            session.to_symposium().additional_context(),
            Some("Project rule")
        );
        assert_eq!(
            session.to_hook_output(),
            serde_json::json!({
                "hookSpecificOutput": {
                    "hookEventName": "SessionStart",
                    "additionalContext": "Project rule",
                }
            })
        );
        let prompt = CodexUserPromptSubmitOutput::parse_output(b"Project rule\n").unwrap();
        assert_eq!(
            prompt.to_hook_output(),
            serde_json::json!({
                "hookSpecificOutput": {
                    "hookEventName": "UserPromptSubmit",
                    "additionalContext": "Project rule",
                }
            })
        );
    }

    #[test]
    fn plain_text_on_tool_events_is_not_output() {
        assert!(CodexPreToolUseOutput::parse_output(b"not json").is_err());
        assert!(CodexPostToolUseOutput::parse_output(b"not json").is_err());
    }

    #[test]
    fn session_start_source_round_trips_through_the_canonical_classification() {
        for (source, expected) in [
            ("startup", symposium::SessionStartClassification::Fresh),
            ("resume", symposium::SessionStartClassification::Resumed),
            ("compact", symposium::SessionStartClassification::Unknown),
        ] {
            let input: CodexSessionStartInput = serde_json::from_value(serde_json::json!({
                "hook_event_name": "SessionStart",
                "source": source,
            }))
            .unwrap();
            let symposium::InputEvent::SessionStart(canonical) = input.to_symposium() else {
                panic!("wrong input type")
            };
            assert_eq!(canonical.start, expected, "source {source}");

            let native = CodexSessionStartInput::from_symposium(
                &symposium::InputEvent::SessionStart(canonical),
            );
            assert_eq!(
                native.rest.get("source").and_then(|value| value.as_str()),
                (source != "compact").then_some(source)
            );
        }
    }
}
