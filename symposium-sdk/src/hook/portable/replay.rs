//! Each agent's own payloads, as its hook documentation describes them, run
//! through one handler by way of `hook_main`'s argument and stdio handling.

use std::ffi::OsString;

use serde_json::{Value, json};

use super::run_with;
use crate::hook::{
    HookHandler, PostToolUseInput, PostToolUseOutput, PreToolUseInput, PreToolUseOutput,
    SessionStartInput, SessionStartOutput, UserPromptSubmitInput, UserPromptSubmitOutput,
};

const DENIED: &str = "Refusing to delete files.";

struct Policy;

impl HookHandler for Policy {
    async fn pre_tool_use(&self, event: &PreToolUseInput) -> anyhow::Result<PreToolUseOutput> {
        let key = if event.tool_name == "run_command" {
            "CommandLine"
        } else {
            "command"
        };
        match event.tool_input.get(key).and_then(Value::as_str) {
            Some(command) if command.starts_with("rm -rf") => Ok(PreToolUseOutput::deny(DENIED)),
            Some("cargo test") => {
                let mut input = event.tool_input.clone();
                input[key] = "cargo test --locked".into();
                Ok(PreToolUseOutput::with_updated_input(input))
            }
            _ => Ok(PreToolUseOutput::context("pre context")),
        }
    }

    async fn post_tool_use(&self, event: &PostToolUseInput) -> anyhow::Result<PostToolUseOutput> {
        Ok(PostToolUseOutput::context(format!(
            "post context: {}",
            event.tool_response
        )))
    }

    async fn user_prompt_submit(
        &self,
        _: &UserPromptSubmitInput,
    ) -> anyhow::Result<UserPromptSubmitOutput> {
        Ok(UserPromptSubmitOutput::context("prompt context"))
    }

    async fn session_start(&self, _: &SessionStartInput) -> anyhow::Result<SessionStartOutput> {
        Ok(SessionStartOutput::context("session context"))
    }
}

#[derive(Debug, PartialEq)]
struct Answer {
    exit: u8,
    stdout: String,
    stderr: String,
}

fn call(args: &[&str], payload: &str) -> Answer {
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let exit = run_with(
        Policy,
        args.iter().map(OsString::from),
        false,
        &mut payload.as_bytes(),
        &mut stdout,
        &mut stderr,
    );
    Answer {
        exit,
        stdout: String::from_utf8(stdout).unwrap(),
        stderr: String::from_utf8(stderr).unwrap(),
    }
}

fn json_answer(args: &[&str], payload: Value) -> Value {
    let answer = call(args, &payload.to_string());
    assert_eq!(answer.exit, 0, "{args:?} {payload}: {answer:?}");
    assert_eq!(answer.stderr, "", "{args:?} {payload}");
    serde_json::from_str(&answer.stdout)
        .unwrap_or_else(|e| panic!("{args:?} {payload}: stdout is not JSON ({e}): {answer:?}"))
}

fn claude(event: &str, extra: Value) -> Value {
    let mut payload = json!({
        "session_id": "session",
        "transcript_path": "/home/user/.claude/projects/p/session.jsonl",
        "cwd": "/workspace",
        "permission_mode": "default",
        "hook_event_name": event,
    });
    merge(&mut payload, extra);
    payload
}

fn codex(event: &str, extra: Value) -> Value {
    let mut payload = json!({
        "session_id": "session",
        "transcript_path": null,
        "cwd": "/workspace",
        "hook_event_name": event,
        "model": "gpt-5",
    });
    if event != "SessionStart" {
        payload["turn_id"] = "turn-1".into();
    }
    merge(&mut payload, extra);
    payload
}

fn copilot(extra: Value) -> Value {
    let mut payload = json!({"timestamp": 1704614600000_i64, "cwd": "/workspace"});
    merge(&mut payload, extra);
    payload
}

fn kiro(event: &str, extra: Value) -> Value {
    let mut payload = json!({"hook_event_name": event, "cwd": "/workspace"});
    merge(&mut payload, extra);
    payload
}

fn antigravity(extra: Value) -> Value {
    let mut payload = json!({
        "conversationId": "conversation",
        "workspacePaths": ["/workspace"],
        "transcriptPath": "/home/user/.gemini/transcript_full.jsonl",
        "modelName": "gemini-3.7-flash-high",
    });
    merge(&mut payload, extra);
    payload
}

fn merge(payload: &mut Value, extra: Value) {
    payload
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
}

fn shell(command: &str) -> Value {
    json!({"tool_name": "Bash", "tool_use_id": "tool-1", "tool_input": {"command": command}})
}

fn copilot_shell(command: &str) -> Value {
    copilot(json!({"toolName": "bash", "toolArgs": json!({"command": command}).to_string()}))
}

fn kiro_shell(command: &str) -> Value {
    kiro(
        "preToolUse",
        json!({"tool_name": "execute_bash", "tool_input": {"command": command}}),
    )
}

fn antigravity_shell(command: &str) -> Value {
    antigravity(json!({
        "toolCall": {"name": "run_command", "args": {"CommandLine": command}},
        "stepIdx": 2,
    }))
}

const COPILOT_PRE: &[&str] = &["--agent", "copilot", "--event", "pre-tool-use"];
const ANTIGRAVITY_PRE: &[&str] = &["--agent=antigravity", "--event=pre-tool-use"];

#[test]
fn one_binary_denies_the_same_command_for_claude_and_copilot() {
    assert_eq!(
        json_answer(&[], claude("PreToolUse", shell("rm -rf /tmp/build"))),
        json!({"hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "deny",
            "permissionDecisionReason": DENIED,
        }}),
    );
    assert_eq!(
        json_answer(COPILOT_PRE, copilot_shell("rm -rf /tmp/build")),
        json!({"permissionDecision": "deny", "permissionDecisionReason": DENIED}),
    );
}

#[test]
fn claude_code() {
    for args in [&[][..], &["--agent=claude"]] {
        assert_eq!(
            json_answer(args, claude("PreToolUse", shell("cargo test"))),
            json!({"hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "permissionDecision": "ask",
                "updatedInput": {"command": "cargo test --locked"},
            }}),
        );
        assert_eq!(
            json_answer(args, claude("PreToolUse", shell("ls"))),
            json!({"hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "additionalContext": "pre context",
            }}),
        );
        assert_eq!(
            json_answer(
                args,
                claude(
                    "PostToolUse",
                    json!({"tool_name": "Bash", "tool_input": {"command": "ls"}, "tool_response": "ok"}),
                ),
            ),
            json!({"hookSpecificOutput": {
                "hookEventName": "PostToolUse",
                "additionalContext": "post context: \"ok\"",
            }}),
        );
        assert_eq!(
            json_answer(args, claude("UserPromptSubmit", json!({"prompt": "hi"}))),
            json!({"hookSpecificOutput": {
                "hookEventName": "UserPromptSubmit",
                "additionalContext": "prompt context",
            }}),
        );
        assert_eq!(
            json_answer(args, claude("SessionStart", json!({"source": "startup"}))),
            json!({"hookSpecificOutput": {
                "hookEventName": "SessionStart",
                "additionalContext": "session context",
            }}),
        );
        assert_eq!(
            json_answer(args, claude("Stop", json!({"stop_hook_active": false}))),
            json!({}),
        );
    }
}

#[test]
fn codex_cli() {
    for args in [&[][..], &["--agent=codex"]] {
        assert_eq!(
            json_answer(args, codex("PreToolUse", shell("rm -rf /tmp/build"))),
            json!({"hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "permissionDecision": "deny",
                "permissionDecisionReason": DENIED,
            }}),
        );
        assert_eq!(
            call(
                args,
                &codex("PreToolUse", shell("cargo test")).to_string()
            ),
            Answer {
                exit: 0,
                stdout: "{}".into(),
                stderr: "symposium-hook: codex cannot apply a rewritten tool input; the call runs unchanged\n".into(),
            },
        );
        assert_eq!(
            json_answer(
                args,
                codex(
                    "PostToolUse",
                    json!({"tool_name": "Bash", "tool_input": {"command": "ls"}, "tool_response": "ok"}),
                ),
            ),
            json!({"hookSpecificOutput": {
                "hookEventName": "PostToolUse",
                "additionalContext": "post context: \"ok\"",
            }}),
        );
        assert_eq!(
            json_answer(args, codex("UserPromptSubmit", json!({"prompt": "hi"}))),
            json!({"hookSpecificOutput": {
                "hookEventName": "UserPromptSubmit",
                "additionalContext": "prompt context",
            }}),
        );
        assert_eq!(
            json_answer(args, codex("SessionStart", json!({"source": "startup"}))),
            json!({"hookSpecificOutput": {
                "hookEventName": "SessionStart",
                "additionalContext": "session context",
            }}),
        );
        assert_eq!(
            json_answer(args, codex("Stop", json!({"stop_hook_active": false}))),
            json!({}),
        );
    }
}

#[test]
fn copilot_cli() {
    assert_eq!(
        json_answer(COPILOT_PRE, copilot_shell("cargo test")),
        json!({"modifiedArgs": {"command": "cargo test --locked"}}),
    );
    assert_eq!(
        json_answer(COPILOT_PRE, copilot_shell("ls")),
        json!({"additionalContext": "pre context"}),
    );
    let mut post = copilot_shell("ls");
    post["toolResult"] = json!({"resultType": "success", "textResultForLlm": "ok"});
    assert_eq!(
        json_answer(&["--agent=copilot", "--event=postToolUse"], post),
        json!({"additionalContext": "post context: {\"resultType\":\"success\",\"textResultForLlm\":\"ok\"}"}),
    );
    assert_eq!(
        json_answer(
            &["--agent=copilot", "--event=user-prompt-submit"],
            copilot(json!({"prompt": "hi"})),
        ),
        json!({"additionalContext": "prompt context"}),
    );
    assert_eq!(
        json_answer(
            &["--agent=copilot", "--event=userPromptSubmitted"],
            copilot(json!({"prompt": "hi"})),
        ),
        json!({"additionalContext": "prompt context"}),
    );
    assert_eq!(
        json_answer(
            &["--agent=copilot", "--event=session-start"],
            copilot(json!({"source": "new", "initialPrompt": "hi"})),
        ),
        json!({"additionalContext": "session context"}),
    );
}

#[test]
fn kiro_cli() {
    for args in [&[][..], &["--agent=kiro"]] {
        assert_eq!(
            call(args, &kiro_shell("rm -rf /tmp/build").to_string()),
            Answer {
                exit: 2,
                stdout: String::new(),
                stderr: DENIED.into(),
            },
        );
        assert_eq!(
            call(args, &kiro_shell("ls").to_string()),
            Answer {
                exit: 0,
                stdout: "pre context".into(),
                stderr: String::new(),
            },
        );
        assert_eq!(
            call(args, &kiro_shell("cargo test").to_string()),
            Answer {
                exit: 0,
                stdout: String::new(),
                stderr: "symposium-hook: kiro cannot apply a rewritten tool input; the call runs unchanged\n".into(),
            },
        );
        assert_eq!(
            call(
                args,
                &kiro(
                    "postToolUse",
                    json!({"tool_name": "execute_bash", "tool_input": {"command": "ls"}, "tool_response": "ok"}),
                )
                .to_string(),
            ),
            Answer {
                exit: 0,
                stdout: "post context: \"ok\"".into(),
                stderr: String::new(),
            },
        );
        assert_eq!(
            call(
                args,
                &kiro("userPromptSubmit", json!({"prompt": "hi"})).to_string()
            ),
            Answer {
                exit: 0,
                stdout: "prompt context".into(),
                stderr: String::new(),
            },
        );
        assert_eq!(
            call(args, &kiro("agentSpawn", json!({})).to_string()),
            Answer {
                exit: 0,
                stdout: "session context".into(),
                stderr: String::new(),
            },
        );
    }
}

#[test]
fn antigravity_cli() {
    assert_eq!(
        json_answer(ANTIGRAVITY_PRE, antigravity_shell("rm -rf /tmp/build")),
        json!({"decision": "deny", "reason": DENIED}),
    );
    assert_eq!(
        json_answer(ANTIGRAVITY_PRE, antigravity_shell("cargo test")),
        json!({"decision": "allow", "overwrite": {"CommandLine": "cargo test --locked"}}),
    );
    assert_eq!(
        json_answer(ANTIGRAVITY_PRE, antigravity_shell("ls")),
        json!({"decision": "allow"}),
    );
    let mut post = antigravity_shell("ls");
    post["error"] = "".into();
    assert_eq!(
        json_answer(&["--agent=antigravity", "--event=PostToolUse"], post),
        json!({}),
    );
    assert_eq!(
        json_answer(
            &["--agent=antigravity", "--event=PreInvocation"],
            antigravity(json!({"invocationNum": 0, "initialNumSteps": 1})),
        ),
        json!({"injectSteps": [{"ephemeralMessage": "prompt context"}]}),
    );
    assert_eq!(
        json_answer(
            &["--agent=antigravity", "--event=PreInvocation"],
            antigravity(json!({"invocationNum": 1, "initialNumSteps": 3})),
        ),
        json!({"injectSteps": []}),
    );
    assert_eq!(
        json_answer(
            &["--agent=antigravity", "--event=session-start"],
            antigravity(json!({}))
        ),
        json!({"injectSteps": [{"ephemeralMessage": "session context"}]}),
    );
    assert_eq!(
        json_answer(
            &["--agent=antigravity", "--event=stop"],
            antigravity(json!({"executionNum": 0, "terminationReason": "NO_TOOL_CALL"})),
        ),
        json!({}),
    );
}

#[test]
fn canonical_input_answers_in_the_canonical_format() {
    for args in [&[][..], &["--agent=symposium"]] {
        assert_eq!(
            json_answer(
                args,
                json!({"PreToolUse": {"tool_name": "Bash", "tool_input": {"command": "rm -rf /tmp/build"}}}),
            ),
            json!({"PreToolUse": {"decision": "deny", "additionalContext": DENIED}}),
        );
    }
}

#[test]
fn an_explicit_agent_does_not_fall_back_to_another() {
    for (args, payload) in [
        (&["--agent=claude"][..], kiro_shell("ls")),
        (&["--agent=kiro"], claude("PreToolUse", shell("ls"))),
    ] {
        let answer = call(args, &payload.to_string());
        assert_eq!(answer.exit, 1, "{args:?}");
        assert_eq!(answer.stdout, "", "{args:?}");
        assert!(!answer.stderr.is_empty(), "{args:?}");
    }
}

#[test]
fn an_event_hint_supplies_a_missing_event_name() {
    let mut payload = claude("PreToolUse", shell("ls"));
    payload.as_object_mut().unwrap().remove("hook_event_name");
    for args in [
        &["--agent=claude", "--event=pre-tool-use"][..],
        &["--agent", "claude", "--event", "pre-tool-use"],
    ] {
        assert_eq!(
            json_answer(args, payload.clone())["hookSpecificOutput"]["additionalContext"],
            "pre context",
        );
    }
}

#[test]
fn invalid_input_and_arguments_write_only_a_diagnostic() {
    let cases: &[(&[&str], &str)] = &[
        (&[], "not JSON"),
        (&[], "[]"),
        (&[], "{}"),
        (&[], r#"{"hook_event_name":"UnknownEvent"}"#),
        (&[], r#"{"hook_event_name":"PreToolUse"}"#),
        (
            &["--event=session-start"],
            r#"{"hook_event_name":"SessionStart"}"#,
        ),
        (&["--agent=unknown"], "{}"),
        (&["--unknown"], "{}"),
        (&["--agent"], "{}"),
        (&["--agent=claude", "--event=unknown"], "{}"),
    ];
    for (args, payload) in cases {
        let answer = call(args, payload);
        assert_eq!(answer.exit, 1, "{args:?} {payload}");
        assert_eq!(answer.stdout, "", "{args:?} {payload}");
        assert!(
            answer.stderr.starts_with("symposium-hook: "),
            "{args:?} {payload}"
        );
    }
}

#[test]
fn invalid_input_under_copilot_exits_zero() {
    let answer = call(COPILOT_PRE, "not JSON");
    assert_eq!(answer.exit, 0);
    assert_eq!(answer.stdout, "");
    assert!(answer.stderr.starts_with("symposium-hook: "));
}

struct Unread;

impl std::io::Read for Unread {
    fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
        panic!("--help read stdin")
    }
}

#[test]
fn help_reads_no_input() {
    for arg in ["--help", "-h"] {
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        let exit = run_with(
            Policy,
            [OsString::from(arg)],
            false,
            &mut Unread,
            &mut stdout,
            &mut stderr,
        );
        let help = String::from_utf8(stdout).unwrap();
        assert_eq!(exit, 0);
        assert!(stderr.is_empty());
        assert!(help.contains("--agent"), "{help}");
        assert!(help.contains("--event"), "{help}");
    }
}
