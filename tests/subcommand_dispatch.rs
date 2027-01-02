//! End-to-end coverage for plugin-vended `symposium <name>` dispatch.
//!
//! See `md/design/running-tests.md` for how to run these.
//!
use std::process::Output;

use symposium::hook_schema::HookAgent;
use symposium_testlib::{HookStep, SubmitResult, TestContext, TestMode};

fn redact(s: String) -> String {
    let no_version = s.replace(env!("CARGO_PKG_VERSION"), "$VERSION");
    // Strip ANSI escape sequences (clap styles leak through render_help).
    let ansi_re = regex::Regex::new(r"\x1b\[[0-9;]*m").unwrap();
    ansi_re.replace_all(&no_version, "").into_owned()
}

/// Dispatch a known subcommand (`greet` → `rustc --version`). The child's
/// stdout is captured and must contain "rustc".
#[tokio::test]
async fn dispatches_known_subcommand() {
    symposium_testlib::with_fixture(
        TestMode::SimulationOnly,
        &["subcommands0"],
        async |mut ctx| {
            let out = ctx.symposium(&["greet", "--version"]).await?;
            assert!(
                out.contains("rustc"),
                "expected rustc version output, got: {out}"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// An unrelated legacy approval must not bring back a disabled plugin's
/// subcommands when the config is loaded after an upgrade.
#[tokio::test]
async fn a_legacy_grant_cannot_bypass_disable() {
    symposium_testlib::with_fixture(
        TestMode::SimulationOnly,
        &["subcommands0"],
        async |mut ctx| {
            let path = ctx.sym.config_dir().join("config.toml");
            for key in ["auto-enable", "use"] {
                let config =
                    format!("[plugins]\n{key} = [\"widget\"]\ndisable = [\"example-plugin\"]\n");
                std::fs::write(&path, &config)?;
                ctx.sym = symposium::config::Symposium::from_dir(ctx.sym.config_dir());
                let error = ctx.symposium(&["greet", "--version"]).await.unwrap_err();
                assert!(
                    error.to_string().contains("no plugin defines subcommand"),
                    "{error:#}"
                );
                assert!(ctx.sym.save_config().is_err());
                assert_eq!(std::fs::read_to_string(&path)?, config);
            }
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// `--help` in a workspace with a plugin subcommand shows it in the agents section.
#[tokio::test]
async fn help_shows_plugin_subcommand() {
    symposium_testlib::with_fixture(
        TestMode::SimulationOnly,
        &["subcommands0"],
        async |mut ctx| {
            let out = ctx.symposium(&["--help"]).await?;
            expect_test::expect![[r#"
                AI the Rust Way

                Usage: symposium [OPTIONS] [COMMAND]

                Commands for humans:
                init         Set up user-wide configuration
                plugin       Manage plugins
                search       Search configured registries for plugins
                self-update  Update symposium to the latest version
                status       Show which plugins are enabled for this workspace, and why
                sync         Synchronize skills with workspace dependencies
                telemetry    Manage opt-in usage telemetry (status, enable, disable, show)
                use          Enable a plugin by name and sync it into the workspace

                Commands for agents:
                crate-info   Find crate sources
                greet        Print rustc version

                Options:
                      --update <UPDATE>  Control plugin source update behavior (none, check, fetch) [default: none] [possible values: none, check, fetch]
                  -q, --quiet            Suppress status output
                  -v, --verbose          Print detailed information about decisions made
                      --json             Output structured JSON report
                  -h, --help             Print help
                  -V, --version          Print version
            "#]]
            .assert_eq(&redact(out));
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// A subcommand declared by a crate reached through a `[[plugins]]` chained
/// reference is dispatchable — crate-sourced subcommands flow through the active
/// plugin set, not just skills. `crate-f` vends `facet-tool` (→ `rustc`); the
/// child's stdout must contain "rustc".
#[tokio::test]
async fn dispatches_subcommand_from_chained_crate() {
    symposium_testlib::with_fixture(
        TestMode::SimulationOnly,
        &["crate-facets0"],
        async |mut ctx| {
            let out = ctx.symposium(&["facet-tool", "--version"]).await?;
            assert!(
                out.contains("rustc"),
                "expected rustc version output from the chained crate's subcommand, got: {out}"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// The same crate-sourced subcommand appears in `--help`, under the agents
/// section, proving help discovery walks the active plugin set.
#[tokio::test]
async fn help_shows_chained_crate_subcommand() {
    symposium_testlib::with_fixture(
        TestMode::SimulationOnly,
        &["crate-facets0"],
        async |mut ctx| {
            let out = redact(ctx.symposium(&["--help"]).await?);
            assert!(
                out.contains("facet-tool"),
                "chained crate's subcommand should be listed in help:\n{out}"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn unknown_subcommand_errors() {
    symposium_testlib::with_fixture(
        TestMode::SimulationOnly,
        &["subcommands0"],
        async |mut ctx| {
            let err = ctx
                .symposium(&["definitely-not-a-real-subcommand"])
                .await
                .expect_err("dispatch should fail for an unknown name");
            let msg = err.to_string();
            assert!(
                msg.contains("definitely-not-a-real-subcommand"),
                "error should name the subcommand: {msg}"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

const TIDE_READING: &str = "tide gauge at harbour: high water 07:42, 3.8 metres";

#[tokio::test]
async fn a_helper_a_used_package_ships_runs_in_a_new_session() {
    symposium_testlib::with_fixture(
        TestMode::SimulationOnly,
        &["helper-tool0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;

            let session = session_start(&mut ctx).await?;
            assert!(
                session.has_context_containing("not enabled yet: cargo:tide-gauge"),
                "{session:#?}"
            );
            assert!(
                !session.has_context_containing("symposium --help"),
                "{session:#?}"
            );
            assert!(!agent_commands(&ctx).contains("tide-gauge"));
            let refused = run_symposium(&ctx, &["tide-gauge"]);
            assert!(!refused.status.success());
            assert!(
                String::from_utf8_lossy(&refused.stderr)
                    .contains("no plugin defines subcommand `tide-gauge`"),
                "{refused:?}"
            );

            ctx.symposium(&["use", "tide-gauge"]).await?;

            let session = session_start(&mut ctx).await?;
            assert!(
                session.has_context_containing("Run `symposium --help`"),
                "{session:#?}"
            );
            assert!(
                !session.has_context_containing("not enabled yet"),
                "{session:#?}"
            );
            let commands = agent_commands(&ctx);
            assert!(
                commands
                    .lines()
                    .any(|line| line.trim_start().starts_with("tide-gauge")
                        && line.contains("Read the tide gauge")),
                "{commands}"
            );
            let reading = run_symposium(&ctx, &["tide-gauge"]);
            assert!(reading.status.success(), "{reading:?}");
            assert_eq!(
                String::from_utf8_lossy(&reading.stdout).trim_end(),
                TIDE_READING
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

async fn session_start(ctx: &mut TestContext) -> anyhow::Result<SubmitResult> {
    ctx.prompt_or_hook("hello", &[HookStep::session_start()], HookAgent::Claude)
        .await
}

fn agent_commands(ctx: &TestContext) -> String {
    let help = run_symposium(ctx, &["--help"]);
    assert!(help.status.success(), "{help:?}");
    let help = redact(String::from_utf8_lossy(&help.stdout).into_owned());
    help.split("Commands for agents:")
        .nth(1)
        .and_then(|rest| rest.split("Options:").next())
        .expect("help has a section for agents")
        .to_string()
}

fn run_symposium(ctx: &TestContext, args: &[&str]) -> Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_symposium"))
        .args(args)
        .current_dir(ctx.workspace_root.as_ref().expect("workspace fixture"))
        .env("SYMPOSIUM_HOME", ctx.sym.config_dir())
        .env_remove("SYMPOSIUM_CARGO")
        .output()
        .expect("spawn symposium")
}
