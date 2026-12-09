use std::path::Path;
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};
use symposium::hook_schema::{HookAgent, agent_event};
use symposium_testlib::{HookStep, TestContext, TestMode, with_fixture};

const NOTICE: &str = "agent plugins that are not enabled yet";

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

fn tool_call_finished() -> HookStep {
    HookStep::PostToolUse {
        tool_name: "Bash".to_string(),
        tool_input: json!({"command": "cargo add --path crate-b"}),
        tool_response: json!({"stdout": ""}),
    }
}

fn add_dependency(root: &Path, name: &str) {
    let manifest = root.join("Cargo.toml");
    let mut text = std::fs::read_to_string(&manifest).unwrap();
    text.push_str(&format!("{name} = {{ path = \"{name}\" }}\n"));
    std::fs::write(&manifest, text).unwrap();
    regenerate_lockfile(root);
}

fn bump_version(root: &Path, name: &str, version: &str) {
    let manifest = root.join(name).join("Cargo.toml");
    let text = std::fs::read_to_string(&manifest)
        .unwrap()
        .replace("version = \"0.1.0\"", &format!("version = \"{version}\""));
    std::fs::write(&manifest, text).unwrap();
    regenerate_lockfile(root);
}

fn regenerate_lockfile(root: &Path) {
    let lock = root.join("Cargo.lock");
    let previous = std::fs::metadata(&lock).and_then(|m| m.modified()).ok();
    let status = std::process::Command::new("cargo")
        .args(["generate-lockfile", "--offline"])
        .current_dir(root)
        .status()
        .unwrap();
    assert!(status.success(), "cargo generate-lockfile failed");
    // The sync gate and the dependency cache key on `Cargo.lock`'s mtime in
    // whole seconds; step past whatever was recorded in the current one.
    let after = previous.map_or(SystemTime::now(), |p| p.max(SystemTime::now()));
    std::fs::File::options()
        .write(true)
        .open(&lock)
        .unwrap()
        .set_modified(after + Duration::from_secs(5))
        .unwrap();
}

async fn start_session(ctx: &TestContext, agent: HookAgent) {
    let stdout = respond(ctx, agent, HookStep::session_start()).await;
    assert!(
        !stdout.contains(NOTICE),
        "{agent:?} session start: {stdout}"
    );
}

fn assert_notice(agent: HookAgent, stdout: &str) {
    for expected in [
        NOTICE,
        "crate-b",
        "symposium sync",
        "Do not enable them yourself",
    ] {
        assert!(
            stdout.contains(expected),
            "{agent:?} should get the notice: {stdout}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dependency_added_by_a_tool_call_is_noticed_once() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugin-notice0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            start_session(&ctx, HookAgent::Claude).await;

            add_dependency(ctx.workspace_root.as_ref().unwrap(), "crate-b");
            let stdout = respond(&ctx, HookAgent::Claude, tool_call_finished()).await;
            assert_notice(HookAgent::Claude, &stdout);

            for step in [tool_call_finished(), HookStep::user_prompt("next")] {
                let stdout = respond(&ctx, HookAgent::Claude, step).await;
                assert!(!stdout.contains(NOTICE), "noticed twice: {stdout}");
            }
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dependency_the_user_added_is_noticed_with_their_next_prompt() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugin-notice0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            start_session(&ctx, HookAgent::Claude).await;

            add_dependency(ctx.workspace_root.as_ref().unwrap(), "crate-b");
            let stdout = respond(&ctx, HookAgent::Claude, HookStep::user_prompt("next")).await;
            assert_notice(HookAgent::Claude, &stdout);
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn agents_that_read_context_after_a_tool_call_get_the_notice() {
    for agent in [HookAgent::Codex, HookAgent::Copilot, HookAgent::Kiro] {
        with_fixture(
            TestMode::SimulationOnly,
            &["plugin-notice0"],
            async |mut ctx| {
                ctx.symposium(&["init", "--add-agent", "claude"]).await?;
                start_session(&ctx, agent).await;

                add_dependency(ctx.workspace_root.as_ref().unwrap(), "crate-b");
                let stdout = respond(&ctx, agent, tool_call_finished()).await;
                assert_notice(agent, &stdout);
                Ok(())
            },
        )
        .await
        .unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dependency_first_seen_by_an_event_without_context_is_noticed_on_the_next_one() {
    let next_prompt = || HookStep::user_prompt("next");
    for (agent, first, next) in [
        (
            HookAgent::Claude,
            tool_call_starting as fn() -> HookStep,
            tool_call_finished as fn() -> HookStep,
        ),
        (HookAgent::Codex, tool_call_starting, tool_call_finished),
        (HookAgent::Copilot, tool_call_starting, tool_call_finished),
        (HookAgent::Kiro, tool_call_starting, tool_call_finished),
        (HookAgent::Claude, tool_call_starting, next_prompt),
        (HookAgent::Antigravity, tool_call_finished, next_prompt),
    ] {
        with_fixture(
            TestMode::SimulationOnly,
            &["plugin-notice0"],
            async |mut ctx| {
                ctx.symposium(&["init", "--add-agent", "claude"]).await?;
                start_session(&ctx, agent).await;

                add_dependency(ctx.workspace_root.as_ref().unwrap(), "crate-b");
                let stdout = respond(&ctx, agent, first()).await;
                assert!(!stdout.contains(NOTICE), "{agent:?}: {stdout}");
                let stdout = respond(&ctx, agent, next()).await;
                assert_notice(agent, &stdout);

                let stdout = respond(&ctx, agent, next()).await;
                assert!(
                    !stdout.contains(NOTICE),
                    "{agent:?} noticed twice: {stdout}"
                );
                Ok(())
            },
        )
        .await
        .unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_a_mid_session_sync_installs_comes_with_how_to_load_it() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugin-reload0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            start_session(&ctx, HookAgent::Claude).await;

            add_dependency(ctx.workspace_root.as_ref().unwrap(), "crate-b");
            let stdout = respond(&ctx, HookAgent::Claude, tool_call_finished()).await;
            assert!(
                stdout.contains("crate-b-guide") && stdout.contains("/reload-plugins"),
                "{stdout}"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_skill_a_mid_session_sync_copies_for_codex_comes_with_how_to_load_it() {
    for agents in [&["codex"][..], &["copilot", "codex"]] {
        with_fixture(
            TestMode::SimulationOnly,
            &["plugin-notice0"],
            async |mut ctx| {
                let mut init = vec!["init"];
                for agent in agents {
                    init.extend(["--add-agent", agent]);
                }
                ctx.symposium(&init).await?;
                ctx.sym.config.sync_debounce_secs = 0;
                let auto_enable = &mut ctx.sym.config.plugins.auto_enable;
                auto_enable.extend(["crate-b".to_string(), "crate-d".to_string()]);
                let root = ctx.workspace_root.clone().unwrap();

                add_dependency(&root, "crate-d");
                let started = respond(&ctx, HookAgent::Codex, HookStep::session_start()).await;
                assert!(root.join(".agents/skills/d-guidance/SKILL.md").exists());
                assert!(!started.contains("new session"), "{agents:?}: {started}");

                add_dependency(&root, "crate-b");
                let stdout = respond(&ctx, HookAgent::Codex, tool_call_finished()).await;
                assert!(root.join(".agents/skills/b-guidance/SKILL.md").exists());
                assert!(
                    stdout.contains("b-guidance") && stdout.contains("new session"),
                    "{agents:?}: {stdout}"
                );
                assert!(!stdout.contains("d-guidance"), "{agents:?}: {stdout}");

                add_dependency(&root, "crate-c");
                let unchanged = respond(&ctx, HookAgent::Codex, tool_call_finished()).await;
                assert!(
                    !unchanged.contains("new session"),
                    "{agents:?}: {unchanged}"
                );

                let skill = root.join("crate-b/skills/b-guidance/SKILL.md");
                let text = std::fs::read_to_string(&skill)?;
                std::fs::write(&skill, text.replace("like this", "like that"))?;
                bump_version(&root, "crate-c", "0.2.0");
                let edited = respond(&ctx, HookAgent::Codex, tool_call_finished()).await;
                assert!(
                    edited.contains("b-guidance") && edited.contains("new session"),
                    "{agents:?}: {edited}"
                );
                assert!(!edited.contains("d-guidance"), "{agents:?}: {edited}");
                Ok(())
            },
        )
        .await
        .unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn copilot_is_told_to_reload_the_skills_any_hook_sync_copies() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugin-notice0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "copilot"]).await?;
            let auto_enable = &mut ctx.sym.config.plugins.auto_enable;
            auto_enable.extend(["crate-b".to_string(), "crate-d".to_string()]);
            let root = ctx.workspace_root.clone().unwrap();

            add_dependency(&root, "crate-d");
            let started = respond(&ctx, HookAgent::Copilot, HookStep::session_start()).await;
            assert!(
                started.contains("d-guidance") && started.contains("/skills reload"),
                "{started}"
            );
            let unchanged = respond(&ctx, HookAgent::Copilot, HookStep::session_start()).await;
            assert!(!unchanged.contains("/skills reload"), "{unchanged}");

            add_dependency(&root, "crate-b");
            let stdout = respond(&ctx, HookAgent::Copilot, tool_call_finished()).await;
            assert!(
                stdout.contains("b-guidance") && stdout.contains("/skills reload"),
                "{stdout}"
            );
            assert!(!stdout.contains("d-guidance"), "{stdout}");
            Ok(())
        },
    )
    .await
    .unwrap();
}

fn tool_call_starting() -> HookStep {
    HookStep::PreToolUse {
        tool_name: "Bash".to_string(),
        tool_input: json!({"command": "cargo check"}),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reload_notice_the_agent_did_not_get_is_given_again_once() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugin-notice0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "copilot"]).await?;
            ctx.sym.config.defaults.user_plugins = true;
            ctx.sym
                .config
                .plugins
                .auto_enable
                .push("crate-b".to_string());
            let root = ctx.workspace_root.clone().unwrap();
            start_session(&ctx, HookAgent::Copilot).await;

            add_dependency(&root, "crate-b");
            let before_tool = respond(&ctx, HookAgent::Copilot, tool_call_starting()).await;
            assert!(root.join(".agents/skills/b-guidance/SKILL.md").exists());
            assert!(!before_tool.contains("b-guidance"), "{before_tool}");

            let blocked = respond(
                &ctx,
                HookAgent::Copilot,
                HookStep::user_prompt("block with exit 2"),
            )
            .await;
            assert!(!blocked.contains("b-guidance"), "{blocked}");

            let stdout = respond(&ctx, HookAgent::Copilot, tool_call_finished()).await;
            assert!(
                stdout.contains("b-guidance") && stdout.contains("/skills reload"),
                "{stdout}"
            );
            for step in [tool_call_finished(), HookStep::user_prompt("next")] {
                let again = respond(&ctx, HookAgent::Copilot, step).await;
                assert!(!again.contains("/skills reload"), "noticed twice: {again}");
            }
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn copilot_hears_of_skills_the_claude_invocation_copied() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugin-notice0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude", "--add-agent", "copilot"])
                .await?;
            ctx.sym
                .config
                .plugins
                .auto_enable
                .push("crate-b".to_string());
            let root = ctx.workspace_root.clone().unwrap();
            start_session(&ctx, HookAgent::Copilot).await;

            add_dependency(&root, "crate-b");
            let as_claude = respond(&ctx, HookAgent::Claude, tool_call_finished()).await;
            assert!(root.join(".agents/skills/b-guidance/SKILL.md").exists());
            assert!(!as_claude.contains("/skills reload"), "{as_claude}");

            let as_copilot = respond(&ctx, HookAgent::Copilot, tool_call_finished()).await;
            assert!(
                as_copilot.contains("b-guidance") && as_copilot.contains("/skills reload"),
                "{as_copilot}"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_skill_copied_through_a_linked_skills_dir_is_noticed_for_codex() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugin-notice0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "kiro", "--add-agent", "codex"])
                .await?;
            ctx.sym
                .config
                .plugins
                .auto_enable
                .push("crate-b".to_string());
            let root = ctx.workspace_root.clone().unwrap();
            std::fs::create_dir_all(root.join(".agents/skills"))?;
            std::fs::create_dir_all(root.join(".kiro"))?;
            std::os::unix::fs::symlink("../.agents/skills", root.join(".kiro/skills"))?;
            start_session(&ctx, HookAgent::Codex).await;

            add_dependency(&root, "crate-b");
            let stdout = respond(&ctx, HookAgent::Codex, tool_call_finished()).await;
            assert!(
                stdout.contains("b-guidance") && stdout.contains("new session"),
                "{stdout}"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_workspace_seen_for_the_first_time_gets_no_notice() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugin-notice0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            let stdout = respond(&ctx, HookAgent::Claude, HookStep::user_prompt("first")).await;
            assert!(!stdout.contains(NOTICE), "first prompt: {stdout}");

            add_dependency(ctx.workspace_root.as_ref().unwrap(), "crate-b");
            let stdout = respond(&ctx, HookAgent::Claude, HookStep::user_prompt("next")).await;
            assert_notice(HookAgent::Claude, &stdout);
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn session_start_tells_the_agent_how_to_load_the_plugins_its_sync_installed() {
    for (agent, load_now) in [
        (HookAgent::Claude, "/reload-plugins"),
        (HookAgent::Codex, "new session"),
        (HookAgent::Copilot, "/restart"),
        (HookAgent::Antigravity, "/skills reload"),
    ] {
        with_fixture(
            TestMode::SimulationOnly,
            &["agent-plugin-scopes0"],
            async |mut ctx| {
                ctx.symposium(&["init", "--add-agent", agent.as_str()])
                    .await?;

                let installed = respond(&ctx, agent, HookStep::session_start()).await;
                serde_json::from_str::<Value>(&installed)?;
                assert!(
                    installed.contains("global-guide") && installed.contains(load_now),
                    "{installed}"
                );

                let unchanged = respond(&ctx, agent, HookStep::session_start()).await;
                assert!(!unchanged.contains(load_now), "{unchanged}");

                let skill = ctx.sym.config_dir().join("plugins/global-guide/SKILL.md");
                std::fs::write(
                    &skill,
                    "---\nname: global-guide\ndescription: edited\n---\n",
                )?;
                let edited = respond(&ctx, agent, HookStep::session_start()).await;
                assert!(
                    edited.contains("global-guide") && edited.contains(load_now),
                    "{edited}"
                );
                Ok(())
            },
        )
        .await
        .unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dependency_auto_enable_covers_is_installed_without_a_notice() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugin-notice0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            ctx.sym
                .config
                .plugins
                .auto_enable
                .push("crate-b".to_string());
            start_session(&ctx, HookAgent::Claude).await;

            let root = ctx.workspace_root.clone().unwrap();
            add_dependency(&root, "crate-b");
            let stdout = respond(&ctx, HookAgent::Claude, tool_call_finished()).await;
            assert!(!stdout.contains("symposium sync"), "{stdout}");
            assert!(
                root.join(".claude/skills/crate-b/skills/b-guidance/SKILL.md")
                    .exists()
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dependency_without_plugins_gets_no_notice() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugin-notice0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            start_session(&ctx, HookAgent::Claude).await;

            add_dependency(ctx.workspace_root.as_ref().unwrap(), "crate-c");
            let stdout = respond(&ctx, HookAgent::Claude, tool_call_finished()).await;
            assert!(!stdout.contains("symposium sync"), "{stdout}");
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_noticed_dependency_is_not_named_again_after_an_unrelated_change() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugin-notice0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            start_session(&ctx, HookAgent::Claude).await;
            let root = ctx.workspace_root.clone().unwrap();

            add_dependency(&root, "crate-b");
            let stdout = respond(&ctx, HookAgent::Claude, tool_call_finished()).await;
            assert_notice(HookAgent::Claude, &stdout);

            add_dependency(&root, "crate-c");
            let stdout = respond(&ctx, HookAgent::Claude, tool_call_finished()).await;
            assert!(!stdout.contains(NOTICE), "noticed crate-b again: {stdout}");
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_later_dependency_is_named_alone() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugin-notice0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            start_session(&ctx, HookAgent::Claude).await;
            let root = ctx.workspace_root.clone().unwrap();

            add_dependency(&root, "crate-b");
            let stdout = respond(&ctx, HookAgent::Claude, tool_call_finished()).await;
            assert_notice(HookAgent::Claude, &stdout);

            add_dependency(&root, "crate-d");
            let stdout = respond(&ctx, HookAgent::Claude, tool_call_finished()).await;
            assert!(stdout.contains(NOTICE), "crate-d not noticed: {stdout}");
            assert!(stdout.contains("crate-d"), "{stdout}");
            assert!(!stdout.contains("crate-b"), "named crate-b again: {stdout}");
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_version_of_a_noticed_dependency_is_named_again() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugin-notice0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            start_session(&ctx, HookAgent::Claude).await;
            let root = ctx.workspace_root.clone().unwrap();

            add_dependency(&root, "crate-b");
            add_dependency(&root, "crate-d");
            let stdout = respond(&ctx, HookAgent::Claude, tool_call_finished()).await;
            assert_notice(HookAgent::Claude, &stdout);
            assert!(stdout.contains("crate-d"), "{stdout}");

            bump_version(&root, "crate-b", "0.2.0");
            let stdout = respond(&ctx, HookAgent::Claude, tool_call_finished()).await;
            assert_notice(HookAgent::Claude, &stdout);
            assert!(!stdout.contains("crate-d"), "named crate-d again: {stdout}");
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_notice_lost_to_a_blocked_prompt_is_given_on_the_next_change() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugin-notice0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            ctx.sym.config.defaults.user_plugins = true;
            start_session(&ctx, HookAgent::Claude).await;
            let root = ctx.workspace_root.clone().unwrap();

            add_dependency(&root, "crate-b");
            let prompt = HookStep::user_prompt("block with exit 2");
            let stdout = respond(&ctx, HookAgent::Claude, prompt).await;
            assert!(!stdout.contains(NOTICE), "blocked prompt: {stdout}");

            add_dependency(&root, "crate-d");
            let stdout = respond(&ctx, HookAgent::Claude, tool_call_finished()).await;
            assert_notice(HookAgent::Claude, &stdout);
            assert!(stdout.contains("crate-d"), "{stdout}");
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_notice_on_a_prompt_blocked_by_a_decision_is_given_on_the_next_change() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugin-notice0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            ctx.sym.config.defaults.user_plugins = true;
            start_session(&ctx, HookAgent::Claude).await;
            let root = ctx.workspace_root.clone().unwrap();

            add_dependency(&root, "crate-b");
            let prompt = HookStep::user_prompt("block with json");
            let stdout = respond(&ctx, HookAgent::Claude, prompt).await;
            assert!(stdout.contains("\"decision\":\"block\""), "{stdout}");

            add_dependency(&root, "crate-d");
            let stdout = respond(&ctx, HookAgent::Claude, tool_call_finished()).await;
            assert_notice(HookAgent::Claude, &stdout);
            assert!(stdout.contains("crate-d"), "{stdout}");
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_block_a_later_hook_lifts_still_delivers_the_notice() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugin-notice0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            ctx.sym.config.defaults.user_plugins = true;
            start_session(&ctx, HookAgent::Claude).await;
            let root = ctx.workspace_root.clone().unwrap();

            add_dependency(&root, "crate-b");
            let prompt = HookStep::user_prompt("block, then lift it");
            let stdout = respond(&ctx, HookAgent::Claude, prompt).await;
            assert_notice(HookAgent::Claude, &stdout);
            assert!(!stdout.contains("\"decision\""), "{stdout}");

            add_dependency(&root, "crate-d");
            let stdout = respond(&ctx, HookAgent::Claude, tool_call_finished()).await;
            assert!(stdout.contains("crate-d"), "{stdout}");
            assert!(!stdout.contains("crate-b"), "named crate-b again: {stdout}");
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_notice_the_agent_cannot_read_is_given_on_the_next_change() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugin-notice0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            start_session(&ctx, HookAgent::Claude).await;
            let root = ctx.workspace_root.clone().unwrap();

            add_dependency(&root, "crate-b");
            let stdout = respond(&ctx, HookAgent::Antigravity, tool_call_finished()).await;
            assert!(!stdout.contains(NOTICE), "{stdout}");

            add_dependency(&root, "crate-d");
            let stdout = respond(&ctx, HookAgent::Claude, tool_call_finished()).await;
            assert_notice(HookAgent::Claude, &stdout);
            assert!(stdout.contains("crate-d"), "{stdout}");
            Ok(())
        },
    )
    .await
    .unwrap();
}
