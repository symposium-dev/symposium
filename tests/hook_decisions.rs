//! A symposium-format plugin hook can deny, rewrite, or block a tool call,
//! and each agent must receive that decision in the form it honors: a
//! decision in its JSON for most agents, exit 2 for Kiro, which reads none.
//!
//! The `decisions` plugin picks its behavior from the tool name, so every
//! case runs against the same fixture.

use serde_json::{Value, json};
use symposium::hook::HookResponse;
use symposium::hook_schema::{HookAgent, agent_event};
use symposium_testlib::{HookStep, TestContext, TestMode, with_fixture};

const ALL_AGENTS: [HookAgent; 5] = [
    HookAgent::Claude,
    HookAgent::Codex,
    HookAgent::Copilot,
    HookAgent::Kiro,
    HookAgent::Antigravity,
];

const DENY_REASON: &str = "denied by the decisions plugin";
const BLOCK_REASON: &str = "blocked by the decisions plugin";

/// Run `step` through `agent`'s wire format, as the agent would invoke the hook.
async fn respond(ctx: &TestContext, agent: HookAgent, step: HookStep) -> HookResponse {
    let event = step.event();
    let cwd = ctx.workspace_root.as_ref().unwrap_or(&ctx.tempdir);
    let handler = agent_event(agent, event).expect("agent handles the event");
    let payload: Value = serde_json::from_str(
        &handler
            .translate_input(&step.to_input_event(&cwd.to_string_lossy()))
            .to_string()
            .unwrap(),
    )
    .unwrap();
    ctx.invoke_hook(agent, event, &payload).await.unwrap()
}

fn tool_call(tool_name: &str) -> HookStep {
    HookStep::PreToolUse {
        tool_name: tool_name.to_string(),
        tool_input: json!({"command": "rm -rf target"}),
    }
}

fn stdout_json(response: &HookResponse) -> Value {
    serde_json::from_slice(&response.stdout).unwrap_or_else(|e| {
        panic!(
            "stdout is not JSON ({e}): {:?}",
            String::from_utf8_lossy(&response.stdout)
        )
    })
}

/// How `agent` must receive a denial carrying `reason`.
fn assert_denied(agent: HookAgent, response: &HookResponse, reason: &str) {
    if agent == HookAgent::Kiro {
        assert_eq!(response.exit_code, 2, "Kiro denies only through exit 2");
        assert!(
            response.stdout.is_empty(),
            "denied Kiro call writes no context"
        );
        assert_eq!(String::from_utf8_lossy(&response.stderr), reason);
        return;
    }
    let expected = match agent {
        HookAgent::Claude | HookAgent::Codex => json!({
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "permissionDecision": "deny",
                "permissionDecisionReason": reason,
            }
        }),
        HookAgent::Copilot => json!({
            "permissionDecision": "deny",
            "permissionDecisionReason": reason,
        }),
        HookAgent::Antigravity => json!({"decision": "deny", "reason": reason}),
        other => unreachable!("{other:?} has no PreToolUse hook"),
    };
    assert_eq!(
        response.exit_code, 0,
        "{agent:?} reads the denial from stdout"
    );
    assert_eq!(stdout_json(response), expected, "{agent:?} denial");
}

/// `zz-late-rewrite` rewrites the same call after `decisions` denies it; the
/// denial stays final, as agents rank it (Claude: deny over ask over allow).
#[tokio::test(flavor = "multi_thread")]
async fn plugin_deny_reaches_every_agent() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugin-hook-decisions0"],
        async |ctx| {
            for agent in ALL_AGENTS {
                let response = respond(&ctx, agent, tool_call("DenyProbe")).await;
                assert_denied(agent, &response, DENY_REASON);
            }
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// Only the saved snapshot knows about the Python side of this workspace.
/// A hook that re-queries the PMs or infers projects from dependencies will
/// miss the denial.
#[tokio::test]
async fn project_gates_use_the_cached_workspace_without_dependencies() {
    use symposium::workspace_state::WorkspaceState;

    with_fixture(
        TestMode::SimulationOnly,
        &["plugin-hook-decisions0", "workspace-empty0"],
        async |mut ctx| {
            ctx.sym.config.auto_sync = true;
            let manifest = ctx
                .sym
                .config_dir()
                .join("plugins/decisions/Symposium.toml");
            let gated = std::fs::read_to_string(&manifest)?.replace(
                r#"depends-on = ["*"]"#,
                r#"predicates = ["project(cargo)", "project(pypi)", "not(project(npm))"]"#,
            );
            std::fs::write(manifest, gated)?;

            let agent = HookAgent::Claude;
            let response = respond(&ctx, agent, tool_call("DenyProbe")).await;
            assert!(!String::from_utf8_lossy(&response.stdout).contains(DENY_REASON));

            // Simulate a second PM having found the same root at sync.
            let root = ctx.workspace_root.as_ref().unwrap();
            let mut state = WorkspaceState::load(&ctx.sym, root);
            let last = state.last_sync.as_mut().expect("first hook synced");
            assert!(last.deps.is_empty());
            assert!(last.project_pms.contains_key("cargo"));
            last.project_pms
                .insert("pypi".into(), symposium::pm::DependencyFormat::Python);
            state.save(&ctx.sym, root);
            let response = respond(&ctx, agent, tool_call("DenyProbe")).await;
            assert_denied(agent, &response, DENY_REASON);
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// A new gate must use the cached PM's name and version rules. Editing a
/// plugin between hooks shouldn't require starting the PM again.
#[tokio::test]
async fn dependency_gates_use_the_cached_format_without_starting_the_pm() {
    use symposium::config::PackageManagerConfig;
    use symposium::pm::{DependencyFormat, PackageId, WorkspaceInfo};
    use symposium::workspace_state::WorkspaceState;

    with_fixture(
        TestMode::SimulationOnly,
        &["plugin-hook-decisions0"],
        async |mut ctx| {
            let root = &ctx.tempdir;
            let started = root.join("pm-started");
            ctx.sym.config.auto_sync = true;
            ctx.sym.config.package_managers.push(PackageManagerConfig {
                name: "pypi".into(),
                command: "sh".into(),
                args: vec![
                    "-c".into(),
                    r#"echo started > "$0""#.into(),
                    started.to_string_lossy().replace('\\', "/"),
                ],
            });
            let workspace = WorkspaceInfo {
                root: root.clone(),
                members: vec![],
                inputs: vec![root.join("uv.lock")],
                env: vec![],
                project_pms: [("pypi".into(), DependencyFormat::Python)].into(),
            };
            let mut state = WorkspaceState::default();
            state.record_sync(
                &ctx.sym,
                &workspace,
                &[PackageId::new("pypi", "my-package", "1.4.post1")],
            );
            state.save(&ctx.sym, root);

            let manifest = ctx
                .sym
                .config_dir()
                .join("plugins/decisions/Symposium.toml");
            let plugin = std::fs::read_to_string(&manifest)?;
            let agent = HookAgent::Claude;
            for (req, matches) in [("~=1.5", false), ("~=1.4", true)] {
                std::fs::write(
                    &manifest,
                    plugin.replace(
                        r#"depends-on = ["*"]"#,
                        &format!(r#"depends-on = ["pypi:My_Package{req}"]"#),
                    ),
                )?;
                let response = respond(&ctx, agent, tool_call("DenyProbe")).await;
                if matches {
                    assert_denied(agent, &response, DENY_REASON);
                } else {
                    assert!(!String::from_utf8_lossy(&response.stdout).contains(DENY_REASON));
                }
                assert!(!started.exists(), "the hook started the PM for {req}");
            }
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// Exit 2 is the plugin contract's other way to block. On a tool call it
/// becomes the same denial, so it reaches Antigravity (which ignores exit
/// codes) and keeps its reason on Copilot (which drops it on a non-zero exit).
#[tokio::test(flavor = "multi_thread")]
async fn plugin_exit_2_denies_the_tool_call_on_every_agent() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugin-hook-decisions0"],
        async |ctx| {
            for agent in ALL_AGENTS {
                let response = respond(&ctx, agent, tool_call("BlockProbe")).await;
                assert_denied(agent, &response, BLOCK_REASON);
            }
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// Any exit code other than 2 still has its stdout read, so a hook that
/// prints a denial and then fails keeps its denial.
#[tokio::test(flavor = "multi_thread")]
async fn plugin_deny_survives_a_non_zero_exit() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugin-hook-decisions0"],
        async |ctx| {
            for agent in ALL_AGENTS {
                let response = respond(&ctx, agent, tool_call("DenyExitOneProbe")).await;
                assert_denied(agent, &response, DENY_REASON);
            }
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// A rewrite reaches every agent that can apply it without approving the
/// call on the user's behalf: Claude gets `ask`, so the user sees the
/// rewritten call. Codex (allow-only) and Kiro (no rewrite) leave the call
/// untouched rather than run something else.
#[tokio::test(flavor = "multi_thread")]
async fn plugin_rewrite_reaches_agents_that_can_apply_it() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugin-hook-decisions0"],
        async |ctx| {
            let rewritten = json!({"command": "echo rewritten"});
            for agent in ALL_AGENTS {
                let response = respond(&ctx, agent, tool_call("RewriteProbe")).await;
                assert_eq!(response.exit_code, 0, "{agent:?} rewrite exit code");
                if agent == HookAgent::Kiro {
                    assert!(response.stdout.is_empty(), "Kiro cannot rewrite a call");
                    continue;
                }
                let expected = match agent {
                    HookAgent::Claude => json!({
                        "hookSpecificOutput": {
                            "hookEventName": "PreToolUse",
                            "permissionDecision": "ask",
                            "updatedInput": rewritten,
                        }
                    }),
                    HookAgent::Codex => json!({}),
                    HookAgent::Copilot => json!({"modifiedArgs": rewritten}),
                    HookAgent::Antigravity => json!({"decision": "allow", "overwrite": rewritten}),
                    other => unreachable!("{other:?} has no PreToolUse hook"),
                };
                assert_eq!(stdout_json(&response), expected, "{agent:?} rewrite");
            }
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn portable_output_that_is_not_canonical_is_ignored() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugin-hook-decisions0"],
        async |ctx| {
            for agent in ALL_AGENTS {
                let response = respond(&ctx, agent, tool_call("NullDecisionProbe")).await;
                assert_eq!(response.exit_code, 0, "{agent:?} exit code");
                let expected = match agent {
                    HookAgent::Kiro => {
                        assert!(response.stdout.is_empty(), "Kiro stdout");
                        continue;
                    }
                    HookAgent::Antigravity => json!({"decision": "allow"}),
                    _ => json!({}),
                };
                assert_eq!(stdout_json(&response), expected, "{agent:?} output");
            }
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// Outside a tool call, exit 2 passes through with its reason, and each agent
/// applies its own blocking semantics (Claude erases the prompt, for one).
#[tokio::test(flavor = "multi_thread")]
async fn plugin_exit_2_on_a_prompt_passes_through() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugin-hook-decisions0"],
        async |ctx| {
            for agent in ALL_AGENTS {
                let response = respond(&ctx, agent, HookStep::user_prompt("hello")).await;
                assert_eq!(response.exit_code, 2, "{agent:?} prompt exit code");
                assert!(response.stdout.is_empty(), "{agent:?} prompt stdout");
                assert_eq!(String::from_utf8_lossy(&response.stderr), BLOCK_REASON);
            }
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// The exit code and stderr are what the agent actually sees, so check them on
/// the real `symposium hook` process, not just the in-process pipeline.
#[tokio::test(flavor = "multi_thread")]
async fn hook_command_exits_2_with_the_reason_on_stderr() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugin-hook-decisions0"],
        async |ctx| {
            let cwd = ctx.tempdir.display().to_string();
            let cases = [
                (
                    HookAgent::Kiro,
                    "pre-tool-use",
                    tool_call("DenyProbe"),
                    DENY_REASON,
                ),
                (
                    HookAgent::Claude,
                    "user-prompt-submit",
                    HookStep::user_prompt("hello"),
                    BLOCK_REASON,
                ),
            ];
            for (agent, event_arg, step, reason) in cases {
                let event = step.event();
                let payload = agent_event(agent, event)
                    .unwrap()
                    .translate_input(&step.to_input_event(&cwd))
                    .to_string()?;
                let output = run_hook_command(&ctx, agent, event_arg, &payload);
                assert_eq!(
                    output.status.code(),
                    Some(2),
                    "{agent:?} {event:?} exit status"
                );
                assert_eq!(String::from_utf8_lossy(&output.stderr), reason);
            }
            Ok(())
        },
    )
    .await
    .unwrap();
}

fn run_hook_command(
    ctx: &TestContext,
    agent: HookAgent,
    event_arg: &str,
    payload: &str,
) -> std::process::Output {
    use std::io::Write;

    let binary = std::env::var("CARGO_BIN_EXE_symposium").expect("must run via cargo test");
    let mut child = std::process::Command::new(binary)
        .args(["hook", agent.as_str(), event_arg])
        .env("SYMPOSIUM_HOME", ctx.sym.config_dir())
        .current_dir(&ctx.tempdir)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn symposium");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(payload.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}
