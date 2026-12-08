//! One `symposium hook` invocation answers for many sources: symposium's
//! own output (here, the notice that `crate-a` ships a plugin awaiting
//! consent) and every plugin hook. Each one's context must reach the agent,
//! in dispatch order, the way agents themselves combine several hooks.
//!
//! In `context-merge0`, `first` and `second` add context, `third` answers
//! natively in plain text, and `zz-silent` runs last and adds none. In
//! `rescan-off0`, a native Claude hook is the only answer and sets
//! `reloadSkills: false`.

use serde_json::{Value, json};
use symposium::hook_schema::{HookAgent, HookEvent, agent_event};
use symposium_testlib::{HookStep, TestContext, TestMode, with_fixture};

/// `step`'s stdout for `agent`, invoked the way the agent would.
async fn respond(ctx: &TestContext, agent: HookAgent, step: HookStep) -> String {
    let event = step.event();
    let cwd = ctx.workspace_root.as_ref().unwrap().display().to_string();
    let handler = agent_event(agent, event).expect("agent handles the event");
    let payload: Value = serde_json::from_str(
        &handler
            .translate_input(&step.to_input_event(&cwd))
            .to_string()
            .unwrap(),
    )
    .unwrap();
    let stdout = ctx.invoke_hook(agent, event, &payload).await.unwrap();
    String::from_utf8(stdout.stdout).unwrap()
}

/// Assert `stdout` holds every one of `parts`, in this order.
fn assert_in_order(agent: HookAgent, stdout: &str, parts: &[&str]) {
    let mut from = 0;
    for part in parts {
        let Some(at) = stdout[from..].find(part) else {
            panic!("{agent:?}: expected {part:?} after byte {from}, got: {stdout}");
        };
        from += at + part.len();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn session_start_keeps_symposium_and_plugin_context() {
    with_fixture(TestMode::SimulationOnly, &["context-merge0"], async |ctx| {
        for agent in [
            HookAgent::Claude,
            HookAgent::Codex,
            HookAgent::Copilot,
            HookAgent::Kiro,
            HookAgent::Antigravity,
        ] {
            let stdout = respond(&ctx, agent, HookStep::session_start()).await;
            assert_in_order(
                agent,
                &stdout,
                &["crate-a", "first plugin context", "second plugin context"],
            );
        }
        Ok(())
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn native_plain_text_is_context() {
    with_fixture(TestMode::SimulationOnly, &["context-merge0"], async |ctx| {
        for agent in [HookAgent::Claude, HookAgent::Codex] {
            for (step, parts) in [
                (
                    HookStep::session_start(),
                    &[
                        "crate-a",
                        "second plugin context",
                        "third plugin plain text",
                    ][..],
                ),
                (HookStep::user_prompt("hello"), &["third plugin plain text"]),
            ] {
                let stdout = respond(&ctx, agent, step).await;
                let output: Value = serde_json::from_str(&stdout).unwrap();
                let context = output["hookSpecificOutput"]["additionalContext"]
                    .as_str()
                    .unwrap_or_else(|| panic!("{agent:?}: no additionalContext in {stdout}"));
                assert_in_order(agent, context, parts);
            }
        }
        Ok(())
    })
    .await
    .unwrap();
}

/// Antigravity is left out: it reads no context on `PostToolUse` at all.
#[tokio::test(flavor = "multi_thread")]
async fn post_tool_use_keeps_every_plugin_context() {
    with_fixture(TestMode::SimulationOnly, &["context-merge0"], async |ctx| {
        let step = || HookStep::PostToolUse {
            tool_name: "Bash".to_string(),
            tool_input: serde_json::json!({"command": "cargo build"}),
            tool_response: serde_json::json!({"stdout": "ok"}),
        };
        for agent in [
            HookAgent::Claude,
            HookAgent::Codex,
            HookAgent::Copilot,
            HookAgent::Kiro,
        ] {
            let stdout = respond(&ctx, agent, step()).await;
            assert_in_order(
                agent,
                &stdout,
                &["first post context", "second post context"],
            );
        }
        Ok(())
    })
    .await
    .unwrap();
}

/// `first` prints its prompt context and then exits 1, which is a warning,
/// not a reason to drop what it printed.
#[tokio::test(flavor = "multi_thread")]
async fn prompt_context_survives_a_non_zero_exit() {
    with_fixture(TestMode::SimulationOnly, &["context-merge0"], async |ctx| {
        let stdout = respond(&ctx, HookAgent::Claude, HookStep::user_prompt("hello")).await;
        let output: Value = serde_json::from_str(&stdout).unwrap();
        let context = output["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap_or_else(|| panic!("no additionalContext in {stdout}"));
        assert_in_order(HookAgent::Claude, context, &["first prompt context"]);
        Ok(())
    })
    .await
    .unwrap();
}

/// Symposium asks Claude Code to rescan its skills on every `SessionStart`,
/// even when no source added context and a plugin hook answered `false`.
#[tokio::test(flavor = "multi_thread")]
async fn a_native_hook_does_not_cancel_the_claude_skill_rescan() {
    with_fixture(
        TestMode::SimulationOnly,
        &["rescan-off0"],
        async |mut ctx| {
            ctx.sym.config.auto_update = symposium::config::AutoUpdate::Off;
            let response = ctx
                .invoke_hook(
                    HookAgent::Claude,
                    HookEvent::SessionStart,
                    &json!({
                        "hook_event_name": "SessionStart",
                        "session_id": "s",
                        "cwd": ctx.tempdir.display().to_string(),
                    }),
                )
                .await?;
            let stdout = String::from_utf8(response.stdout)?;
            let output: Value = serde_json::from_str(&stdout)?;
            assert_eq!(
                output,
                json!({"hookSpecificOutput": {
                    "hookEventName": "SessionStart",
                    "reloadSkills": true,
                }}),
                "{stdout}"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}
