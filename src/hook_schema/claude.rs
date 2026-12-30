use serde::{Deserialize, Serialize};

use crate::hook_schema::{
    Agent, AgentHookEvent, AgentHookInput, AgentHookOutput, erase_agent_hook_event, symposium,
};

pub struct ClaudeCode;
impl Agent for ClaudeCode {
    fn event(&self, event: super::HookEvent) -> Option<Box<dyn super::ErasedAgentHookEvent>> {
        match event {
            super::HookEvent::PreToolUse => Some(erase_agent_hook_event(ClaudePreToolUseEvent)),
            super::HookEvent::PostToolUse => Some(erase_agent_hook_event(ClaudePostToolUseEvent)),
            super::HookEvent::UserPromptSubmit => {
                Some(erase_agent_hook_event(ClaudeUserPromptSubmitEvent))
            }
            super::HookEvent::SessionStart => Some(erase_agent_hook_event(ClaudeSessionStartEvent)),
            super::HookEvent::Stop => Some(erase_agent_hook_event(ClaudeStopEvent)),
            _ => None,
        }
    }
}

macro_rules! claude_event {
    ($event:ident, $input:ident, $output:ident) => {
        pub struct $event;
        impl AgentHookEvent for $event {
            type Input = $input;
            type Output = $output;
        }
    };
}

claude_event!(
    ClaudePreToolUseEvent,
    ClaudePreToolUseInput,
    ClaudePreToolUseOutput
);
claude_event!(
    ClaudePostToolUseEvent,
    ClaudePostToolUseInput,
    ClaudePostToolUseOutput
);
claude_event!(
    ClaudeUserPromptSubmitEvent,
    ClaudeUserPromptSubmitInput,
    ClaudeUserPromptSubmitOutput
);
claude_event!(
    ClaudeSessionStartEvent,
    ClaudeSessionStartInput,
    ClaudeSessionStartOutput
);
claude_event!(ClaudeStopEvent, ClaudeStopInput, ClaudeStopOutput);

// ── Helper: extract context from symposium output ─────────────────────

fn claude_hook_output_from_symposium(
    event_name: &str,
    event: &symposium::OutputEvent,
) -> Option<serde_json::Value> {
    let ctx = event.additional_context()?;
    Some(serde_json::json!({
        "hookSpecificOutput": {
            "hookEventName": event_name,
            "additionalContext": ctx,
        }
    }))
}

// ── PreToolUse ────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClaudePreToolUseInput {
    pub hook_event_name: String,
    pub tool_name: String,
    #[serde(flatten)]
    pub rest: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ClaudePreToolUseOutput {
    #[serde(rename = "continue", skip_serializing_if = "Option::is_none")]
    pub do_continue: Option<bool>,
    #[serde(rename = "stopReason", skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    #[serde(rename = "suppressOutput", skip_serializing_if = "Option::is_none")]
    pub suppress_output: Option<bool>,
    #[serde(rename = "systemMessage", skip_serializing_if = "Option::is_none")]
    pub system_message: Option<String>,
    #[serde(rename = "hookSpecificOutput", skip_serializing_if = "Option::is_none")]
    pub hook_specific_output: Option<ClaudePreToolUseHookOutput>,
    #[serde(flatten)]
    pub rest: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClaudePreToolUseHookOutput {
    #[serde(rename = "hookEventName")]
    pub hook_event_name: String,
    #[serde(rename = "permissionDecision", skip_serializing_if = "Option::is_none")]
    pub permission_decision: Option<String>,
    #[serde(
        rename = "permissionDecisionReason",
        skip_serializing_if = "Option::is_none"
    )]
    pub permission_decision_reason: Option<String>,
    #[serde(rename = "updatedInput", skip_serializing_if = "Option::is_none")]
    pub updated_input: Option<serde_json::Value>,
    #[serde(rename = "additionalContext", skip_serializing_if = "Option::is_none")]
    pub additional_context: Option<String>,
    #[serde(flatten)]
    pub rest: serde_json::Map<String, serde_json::Value>,
}

impl AgentHookInput for ClaudePreToolUseInput {
    fn parse_input(payload: &str) -> anyhow::Result<Self> {
        Ok(serde_json::from_str(payload)?)
    }
    fn to_symposium(&self) -> symposium::InputEvent {
        symposium::InputEvent::PreToolUse(symposium::PreToolUseInput::new(
            self.tool_name.clone(),
            self.rest.get("tool_input").cloned().unwrap_or_default(),
            self.rest
                .get("session_id")
                .and_then(|v| v.as_str())
                .map(String::from),
            self.rest
                .get("cwd")
                .and_then(|v| v.as_str())
                .map(String::from),
        ))
    }
    fn from_symposium(event: &symposium::InputEvent) -> Self {
        let symposium::InputEvent::PreToolUse(p) = event else {
            panic!("wrong event type")
        };
        let mut rest = serde_json::Map::new();
        if let Some(s) = &p.session_id {
            rest.insert("session_id".into(), serde_json::Value::String(s.clone()));
        }
        if let Some(c) = &p.cwd {
            rest.insert("cwd".into(), serde_json::Value::String(c.clone()));
        }
        rest.insert("tool_input".into(), p.tool_input.clone());
        Self {
            hook_event_name: "PreToolUse".into(),
            tool_name: p.tool_name.clone(),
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

impl AgentHookOutput for ClaudePreToolUseOutput {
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
        let denied = matches!(o.decision, symposium_sdk::hook::Decision::Deny);
        // Claude applies `updatedInput` only alongside a permission decision.
        // `ask` shows the rewritten call to the user; `allow` would approve it
        // on the plugin's behalf, skipping the user's permission prompt.
        let permission_decision = if denied {
            Some("deny")
        } else if o.updated_input.is_some() {
            Some("ask")
        } else {
            None
        };
        if permission_decision.is_none() && o.additional_context.is_none() {
            return Self::default();
        }
        Self {
            hook_specific_output: Some(ClaudePreToolUseHookOutput {
                hook_event_name: "PreToolUse".into(),
                permission_decision: permission_decision.map(String::from),
                // Claude shows a denial's reason to the model; for `ask` the
                // reason would go to the user instead, so context stays context.
                permission_decision_reason: denied.then(|| o.additional_context.clone()).flatten(),
                updated_input: (!denied).then(|| o.updated_input.clone()).flatten(),
                additional_context: (!denied).then(|| o.additional_context.clone()).flatten(),
                rest: serde_json::Map::new(),
            }),
            ..Default::default()
        }
    }
    fn to_symposium(&self) -> symposium::OutputEvent {
        let h = self.hook_specific_output.as_ref();
        let decision = match h.and_then(|h| h.permission_decision.as_deref()) {
            Some("deny") => symposium_sdk::hook::Decision::Deny,
            _ => symposium_sdk::hook::Decision::Allow,
        };
        let context = match decision {
            symposium_sdk::hook::Decision::Deny => h.and_then(|h| {
                h.permission_decision_reason
                    .clone()
                    .or_else(|| h.additional_context.clone())
            }),
            _ => h.and_then(|h| h.additional_context.clone()),
        };
        symposium::OutputEvent::PreToolUse(symposium::PreToolUseOutput::new(
            decision,
            context,
            h.and_then(|h| h.updated_input.clone()),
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
    fn pre_tool_use_updated_input_preserves_json_object() {
        let hook_output = ClaudePreToolUseOutput {
            hook_specific_output: Some(ClaudePreToolUseHookOutput {
                hook_event_name: "PreToolUse".into(),
                permission_decision: None,
                permission_decision_reason: None,
                updated_input: Some(serde_json::json!({"command": "safe-cmd"})),
                additional_context: Some("context".into()),
                rest: serde_json::Map::new(),
            }),
            ..Default::default()
        };

        let symposium::OutputEvent::PreToolUse(output) = hook_output.to_symposium() else {
            panic!("wrong output type")
        };

        assert_eq!(output.additional_context.as_deref(), Some("context"));
        assert_eq!(
            output.updated_input,
            Some(serde_json::json!({"command": "safe-cmd"}))
        );
    }

    #[test]
    fn session_start_always_requests_a_skill_rescan() {
        let output = ClaudeSessionStartOutput::from_symposium(&symposium::OutputEvent::empty_for(
            crate::hook_schema::HookEvent::SessionStart,
        ));
        assert_eq!(
            output.to_hook_output(),
            serde_json::json!({
                "hookSpecificOutput": {
                    "hookEventName": "SessionStart",
                    "reloadSkills": true,
                }
            })
        );
    }

    #[test]
    fn session_start_source_round_trips_without_guessing_continuations() {
        let cases = [
            (
                "startup",
                symposium::SessionStartClassification::Fresh,
                Some("startup"),
            ),
            (
                "resume",
                symposium::SessionStartClassification::Resumed,
                Some("resume"),
            ),
            (
                "clear",
                symposium::SessionStartClassification::Unknown,
                None,
            ),
            (
                "compact",
                symposium::SessionStartClassification::Unknown,
                None,
            ),
            ("fork", symposium::SessionStartClassification::Unknown, None),
            (
                "future",
                symposium::SessionStartClassification::Unknown,
                None,
            ),
        ];

        for (source, expected, native_source) in cases {
            let input: ClaudeSessionStartInput = serde_json::from_value(serde_json::json!({
                "hook_event_name": "SessionStart",
                "source": source,
            }))
            .unwrap();
            let symposium::InputEvent::SessionStart(input) = input.to_symposium() else {
                panic!("wrong input type")
            };
            assert_eq!(input.start, expected, "source {source}");

            let native = ClaudeSessionStartInput::from_symposium(
                &symposium::InputEvent::SessionStart(input),
            );
            assert_eq!(
                native.rest.get("source").and_then(|value| value.as_str()),
                native_source,
                "source {source}"
            );
        }
    }

    #[test]
    fn plain_text_output_is_context() {
        let session = ClaudeSessionStartOutput::parse_output(b"use the guide\n").unwrap();
        let prompt = ClaudeUserPromptSubmitOutput::parse_output(b"use the guide\n").unwrap();
        for output in [session.to_symposium(), prompt.to_symposium()] {
            assert_eq!(output.additional_context(), Some("use the guide"));
        }
    }

    #[test]
    fn plain_text_on_other_events_is_not_output() {
        assert!(ClaudePreToolUseOutput::parse_output(b"not json").is_err());
        assert!(ClaudePostToolUseOutput::parse_output(b"not json").is_err());
        assert!(ClaudeStopOutput::parse_output(b"not json").is_err());
    }
}

// ── PostToolUse ───────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClaudePostToolUseInput {
    pub hook_event_name: String,
    pub tool_name: String,
    #[serde(default)]
    pub tool_input: serde_json::Value,
    #[serde(default)]
    pub tool_response: serde_json::Value,
    #[serde(flatten)]
    pub rest: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ClaudePostToolUseOutput {
    #[serde(rename = "continue", skip_serializing_if = "Option::is_none")]
    pub do_continue: Option<bool>,
    #[serde(rename = "stopReason", skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    #[serde(rename = "suppressOutput", skip_serializing_if = "Option::is_none")]
    pub suppress_output: Option<bool>,
    #[serde(rename = "systemMessage", skip_serializing_if = "Option::is_none")]
    pub system_message: Option<String>,
    #[serde(rename = "hookSpecificOutput", skip_serializing_if = "Option::is_none")]
    pub hook_specific_output: Option<ClaudePostToolUseHookOutput>,
    #[serde(flatten)]
    pub rest: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClaudePostToolUseHookOutput {
    #[serde(rename = "hookEventName")]
    pub hook_event_name: String,
    #[serde(rename = "additionalContext", skip_serializing_if = "Option::is_none")]
    pub additional_context: Option<String>,
    #[serde(flatten)]
    pub rest: serde_json::Map<String, serde_json::Value>,
}

impl AgentHookInput for ClaudePostToolUseInput {
    fn parse_input(payload: &str) -> anyhow::Result<Self> {
        Ok(serde_json::from_str(payload)?)
    }
    fn to_symposium(&self) -> symposium::InputEvent {
        symposium::InputEvent::PostToolUse(symposium::PostToolUseInput::new(
            self.tool_name.clone(),
            self.tool_input.clone(),
            self.tool_response.clone(),
            self.rest
                .get("session_id")
                .and_then(|v| v.as_str())
                .map(String::from),
            self.rest
                .get("cwd")
                .and_then(|v| v.as_str())
                .map(String::from),
        ))
    }
    fn from_symposium(event: &symposium::InputEvent) -> Self {
        let symposium::InputEvent::PostToolUse(p) = event else {
            panic!("wrong event type")
        };
        let mut rest = serde_json::Map::new();
        if let Some(s) = &p.session_id {
            rest.insert("session_id".into(), serde_json::Value::String(s.clone()));
        }
        if let Some(c) = &p.cwd {
            rest.insert("cwd".into(), serde_json::Value::String(c.clone()));
        }
        Self {
            hook_event_name: "PostToolUse".into(),
            tool_name: p.tool_name.clone(),
            tool_input: p.tool_input.clone(),
            tool_response: p.tool_response.clone(),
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

impl AgentHookOutput for ClaudePostToolUseOutput {
    fn parse_output(output: &[u8]) -> anyhow::Result<Self> {
        if output.is_empty() {
            return Ok(Self::default());
        }
        Ok(serde_json::from_slice(output)?)
    }
    fn from_symposium(event: &symposium::OutputEvent) -> Self {
        match claude_hook_output_from_symposium("PostToolUse", event) {
            Some(v) => serde_json::from_value(v).unwrap_or_default(),
            None => Self::default(),
        }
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
        self.rest
            .get("decision")
            .and_then(serde_json::Value::as_str)
            == Some("block")
    }
    fn into_any(self: Box<Self>) -> Box<dyn std::any::Any> {
        self
    }
}

// ── UserPromptSubmit ──────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClaudeUserPromptSubmitInput {
    pub hook_event_name: String,
    #[serde(default)]
    pub prompt: String,
    #[serde(flatten)]
    pub rest: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ClaudeUserPromptSubmitOutput {
    #[serde(rename = "continue", skip_serializing_if = "Option::is_none")]
    pub do_continue: Option<bool>,
    #[serde(rename = "stopReason", skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    #[serde(rename = "suppressOutput", skip_serializing_if = "Option::is_none")]
    pub suppress_output: Option<bool>,
    #[serde(rename = "systemMessage", skip_serializing_if = "Option::is_none")]
    pub system_message: Option<String>,
    #[serde(rename = "hookSpecificOutput", skip_serializing_if = "Option::is_none")]
    pub hook_specific_output: Option<ClaudeUserPromptSubmitHookOutput>,
    #[serde(flatten)]
    pub rest: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClaudeUserPromptSubmitHookOutput {
    #[serde(rename = "hookEventName")]
    pub hook_event_name: String,
    #[serde(rename = "additionalContext", skip_serializing_if = "Option::is_none")]
    pub additional_context: Option<String>,
    #[serde(flatten)]
    pub rest: serde_json::Map<String, serde_json::Value>,
}

impl AgentHookInput for ClaudeUserPromptSubmitInput {
    fn parse_input(payload: &str) -> anyhow::Result<Self> {
        Ok(serde_json::from_str(payload)?)
    }
    fn to_symposium(&self) -> symposium::InputEvent {
        symposium::InputEvent::UserPromptSubmit(symposium::UserPromptSubmitInput::new(
            self.prompt.clone(),
            self.rest
                .get("session_id")
                .and_then(|v| v.as_str())
                .map(String::from),
            self.rest
                .get("cwd")
                .and_then(|v| v.as_str())
                .map(String::from),
        ))
    }
    fn from_symposium(event: &symposium::InputEvent) -> Self {
        let symposium::InputEvent::UserPromptSubmit(p) = event else {
            panic!("wrong event type")
        };
        let mut rest = serde_json::Map::new();
        if let Some(s) = &p.session_id {
            rest.insert("session_id".into(), serde_json::Value::String(s.clone()));
        }
        if let Some(c) = &p.cwd {
            rest.insert("cwd".into(), serde_json::Value::String(c.clone()));
        }
        Self {
            hook_event_name: "UserPromptSubmit".into(),
            prompt: p.prompt.clone(),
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

impl AgentHookOutput for ClaudeUserPromptSubmitOutput {
    fn parse_output(output: &[u8]) -> anyhow::Result<Self> {
        if output.trim_ascii().is_empty() {
            return Ok(Self::default());
        }
        Ok(serde_json::from_slice(output).unwrap_or_else(|_| Self {
            hook_specific_output: Some(ClaudeUserPromptSubmitHookOutput {
                hook_event_name: "UserPromptSubmit".into(),
                additional_context: Some(plain_text(output)),
                rest: serde_json::Map::new(),
            }),
            ..Self::default()
        }))
    }
    fn from_symposium(event: &symposium::OutputEvent) -> Self {
        match claude_hook_output_from_symposium("UserPromptSubmit", event) {
            Some(v) => serde_json::from_value(v).unwrap_or_default(),
            None => Self::default(),
        }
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

// ── SessionStart ──────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClaudeSessionStartInput {
    pub hook_event_name: String,
    #[serde(flatten)]
    pub rest: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ClaudeSessionStartOutput {
    #[serde(rename = "continue", skip_serializing_if = "Option::is_none")]
    pub do_continue: Option<bool>,
    #[serde(rename = "stopReason", skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    #[serde(rename = "suppressOutput", skip_serializing_if = "Option::is_none")]
    pub suppress_output: Option<bool>,
    #[serde(rename = "systemMessage", skip_serializing_if = "Option::is_none")]
    pub system_message: Option<String>,
    #[serde(rename = "hookSpecificOutput", skip_serializing_if = "Option::is_none")]
    pub hook_specific_output: Option<ClaudeSessionStartHookOutput>,
    #[serde(flatten)]
    pub rest: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClaudeSessionStartHookOutput {
    #[serde(rename = "hookEventName")]
    pub hook_event_name: String,
    #[serde(rename = "additionalContext", skip_serializing_if = "Option::is_none")]
    pub additional_context: Option<String>,
    #[serde(rename = "reloadSkills", skip_serializing_if = "Option::is_none")]
    pub reload_skills: Option<bool>,
    #[serde(flatten)]
    pub rest: serde_json::Map<String, serde_json::Value>,
}

impl AgentHookInput for ClaudeSessionStartInput {
    fn parse_input(payload: &str) -> anyhow::Result<Self> {
        Ok(serde_json::from_str(payload)?)
    }
    fn to_symposium(&self) -> symposium::InputEvent {
        let input = symposium::SessionStartInput::new(
            self.rest
                .get("session_id")
                .and_then(|v| v.as_str())
                .map(String::from),
            self.rest
                .get("cwd")
                .and_then(|v| v.as_str())
                .map(String::from),
        )
        .with_start(super::session_start_classification(
            self.rest.get("source").and_then(|value| value.as_str()),
        ));
        symposium::InputEvent::SessionStart(input)
    }
    fn from_symposium(event: &symposium::InputEvent) -> Self {
        let symposium::InputEvent::SessionStart(p) = event else {
            panic!("wrong event type")
        };
        let mut rest = serde_json::Map::new();
        if let Some(s) = &p.session_id {
            rest.insert("session_id".into(), serde_json::Value::String(s.clone()));
        }
        if let Some(c) = &p.cwd {
            rest.insert("cwd".into(), serde_json::Value::String(c.clone()));
        }
        if let Some(source) = super::native_session_start_source(p.start) {
            rest.insert("source".into(), serde_json::Value::String(source.into()));
        }
        Self {
            hook_event_name: "SessionStart".into(),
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

impl AgentHookOutput for ClaudeSessionStartOutput {
    fn parse_output(output: &[u8]) -> anyhow::Result<Self> {
        if output.trim_ascii().is_empty() {
            return Ok(Self::default());
        }
        Ok(serde_json::from_slice(output).unwrap_or_else(|_| Self {
            hook_specific_output: Some(ClaudeSessionStartHookOutput {
                hook_event_name: "SessionStart".into(),
                additional_context: Some(plain_text(output)),
                reload_skills: None,
                rest: serde_json::Map::new(),
            }),
            ..Self::default()
        }))
    }
    fn from_symposium(event: &symposium::OutputEvent) -> Self {
        Self {
            hook_specific_output: Some(ClaudeSessionStartHookOutput {
                hook_event_name: "SessionStart".into(),
                additional_context: event.additional_context().map(String::from),
                reload_skills: Some(true),
                rest: serde_json::Map::new(),
            }),
            ..Self::default()
        }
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

fn plain_text(output: &[u8]) -> String {
    String::from_utf8_lossy(output).trim_end().to_string()
}

// ── Stop ──────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClaudeStopInput {
    pub hook_event_name: String,
    #[serde(flatten)]
    pub rest: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ClaudeStopOutput {
    #[serde(rename = "continue", skip_serializing_if = "Option::is_none")]
    pub do_continue: Option<bool>,
    #[serde(rename = "stopReason", skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    #[serde(rename = "suppressOutput", skip_serializing_if = "Option::is_none")]
    pub suppress_output: Option<bool>,
    #[serde(rename = "systemMessage", skip_serializing_if = "Option::is_none")]
    pub system_message: Option<String>,
    #[serde(flatten)]
    pub rest: serde_json::Map<String, serde_json::Value>,
}

impl AgentHookInput for ClaudeStopInput {
    fn parse_input(payload: &str) -> anyhow::Result<Self> {
        Ok(serde_json::from_str(payload)?)
    }
    fn to_symposium(&self) -> symposium::InputEvent {
        symposium::InputEvent::Stop(symposium::StopInput::new(
            self.rest
                .get("session_id")
                .and_then(|v| v.as_str())
                .map(String::from),
            self.rest
                .get("cwd")
                .and_then(|v| v.as_str())
                .map(String::from),
        ))
    }
    fn from_symposium(event: &symposium::InputEvent) -> Self {
        let symposium::InputEvent::Stop(p) = event else {
            panic!("wrong event type")
        };
        let mut rest = serde_json::Map::new();
        if let Some(s) = &p.session_id {
            rest.insert("session_id".into(), serde_json::Value::String(s.clone()));
        }
        if let Some(c) = &p.cwd {
            rest.insert("cwd".into(), serde_json::Value::String(c.clone()));
        }
        Self {
            hook_event_name: "Stop".into(),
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

impl AgentHookOutput for ClaudeStopOutput {
    fn parse_output(output: &[u8]) -> anyhow::Result<Self> {
        if output.is_empty() {
            return Ok(Self::default());
        }
        Ok(serde_json::from_slice(output)?)
    }
    fn from_symposium(_event: &symposium::OutputEvent) -> Self {
        // Stop hooks don't inject additionalContext into the agent.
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
