#![cfg(unix)]

use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use serde_json::json;
use symposium::hook_schema::HookAgent;
use symposium_testlib::{HookStep, SubmitResult, TestContext, TestMode, with_fixture};

const HELPER_CONTEXT: &str = "helper-ran";

fn mock_cargo(ctx: &TestContext, installer: &str) -> String {
    format!(
        "#!/bin/sh\n\
         case \"$1\" in binstall|install) ;; *) exec cargo \"$@\";; esac\n\
         echo \"$1\" >> '{dir}/cargo-calls'\n\
         {installer}",
        dir = ctx.tempdir.display(),
    )
}

const HANG: &str = "i=0\n\
                    while [ $i -lt 2000 ]; do i=$((i+1)); sleep 0.01; done\n\
                    exit 1\n";

const INSTALL: &str = "[ \"$1\" = install ] || exit 1\n\
                       install_root=\n\
                       while [ \"$#\" -gt 0 ]; do\n\
                         if [ \"$1\" = --root ]; then shift; install_root=$1; fi\n\
                         shift\n\
                       done\n\
                       mkdir -p \"$install_root/bin\" || exit 1\n\
                       cat > \"$install_root/bin/helper-kit-hooks\" <<'HELPER'\n\
                       #!/bin/sh\n\
                       echo '{\"PreToolUse\":{\"additionalContext\":\"helper-ran\"}}'\n\
                       HELPER\n\
                       chmod +x \"$install_root/bin/helper-kit-hooks\"\n";

fn failing_cargo(ctx: &TestContext) -> String {
    mock_cargo(ctx, "exit 1\n")
}

fn hanging_cargo(ctx: &TestContext) -> String {
    mock_cargo(ctx, HANG)
}

fn installing_cargo(ctx: &TestContext) -> String {
    mock_cargo(ctx, INSTALL)
}

fn installing_then_hanging_cargo(ctx: &TestContext) -> String {
    mock_cargo(ctx, &format!("{INSTALL}{HANG}"))
}

const NO_BINSTALL: &str = "if [ \"$1\" = binstall ]; then\n\
                           echo 'error: no such command: `binstall`' >&2\n\
                           exit 101\n\
                           fi\n";

const BINSTALL_WITHOUT_PREBUILT: &str = "if [ \"$1\" = binstall ]; then\n\
                                         case \" $* \" in *' --disable-strategies compile '*)\n\
                                         echo 'Fallback to cargo-install is disabled' >&2\n\
                                         exit 94;;\n\
                                         esac\n\
                                         shift; set -- install \"$@\"\n\
                                         fi\n";

const BINSTALL_UNREACHABLE: &str = "if [ \"$1\" = binstall ]; then\n\
                                    echo 'Fatal error: failed to download' \n\
                                    exit 68\n\
                                    fi\n";

const BINSTALL_PREBUILT: &str = "if [ \"$1\" = binstall ]; then shift; set -- install \"$@\"; fi\n";

fn cargo_calls(ctx: &TestContext) -> Vec<String> {
    std::fs::read_to_string(ctx.tempdir.join("cargo-calls"))
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

fn failure_records(ctx: &TestContext) -> Vec<PathBuf> {
    let mut records: Vec<PathBuf> = std::fs::read_dir(ctx.sym.cache_dir().join("binaries"))
        .into_iter()
        .flatten()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "failed")
        })
        .collect();
    records.sort();
    records
}

async fn pre_tool_use(ctx: &mut TestContext) -> anyhow::Result<SubmitResult> {
    ctx.prompt_or_hook(
        "ignored",
        &[HookStep::PreToolUse {
            tool_name: "Bash".to_string(),
            tool_input: json!({"command": "ls"}),
        }],
        HookAgent::Claude,
    )
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn helper_that_installs_inside_the_budget_runs_on_the_first_event() {
    with_fixture(
        TestMode::SimulationOnly,
        &["hook-helper0"],
        async |mut ctx| {
            ctx.set_mock_cargo(&installing_cargo(&ctx));

            let first = pre_tool_use(&mut ctx).await?;
            assert!(first.has_context_containing(HELPER_CONTEXT), "{first:#?}");
            assert_eq!(cargo_calls(&ctx), ["binstall", "install"]);

            let second = pre_tool_use(&mut ctx).await?;
            assert!(second.has_context_containing(HELPER_CONTEXT), "{second:#?}");
            assert_eq!(cargo_calls(&ctx), ["binstall", "install"]);
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn install_past_the_hook_budget_is_not_attempted_on_the_next_event() {
    with_fixture(
        TestMode::SimulationOnly,
        &["hook-helper0"],
        async |mut ctx| {
            ctx.set_mock_cargo(&hanging_cargo(&ctx));

            let overrun = pre_tool_use(&mut ctx).await?;
            assert!(!overrun.has_context_containing(HELPER_CONTEXT));
            assert_eq!(cargo_calls(&ctx), ["binstall"]);
            assert_eq!(failure_records(&ctx).len(), 1);

            let started = Instant::now();
            pre_tool_use(&mut ctx).await?;
            assert_eq!(
                cargo_calls(&ctx),
                ["binstall"],
                "the next event started the installer again"
            );
            assert!(
                started.elapsed() < Duration::from_secs(2),
                "the next event waited on the install: {:?}",
                started.elapsed()
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn helper_an_overrun_attempt_left_installed_runs_on_the_next_event() {
    with_fixture(
        TestMode::SimulationOnly,
        &["hook-helper0"],
        async |mut ctx| {
            ctx.set_mock_cargo(&installing_then_hanging_cargo(&ctx));

            let overrun = pre_tool_use(&mut ctx).await?;
            assert!(!overrun.has_context_containing(HELPER_CONTEXT));
            assert_eq!(failure_records(&ctx).len(), 1);

            let next = pre_tool_use(&mut ctx).await?;
            assert!(next.has_context_containing(HELPER_CONTEXT), "{next:#?}");
            assert_eq!(cargo_calls(&ctx), ["binstall", "install"]);
            assert!(failure_records(&ctx).is_empty());
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_install_is_attempted_again_only_outside_a_hook() {
    with_fixture(
        TestMode::SimulationOnly,
        &["hook-helper0"],
        async |mut ctx| {
            ctx.set_mock_cargo(&failing_cargo(&ctx));
            pre_tool_use(&mut ctx).await?;
            assert_eq!(cargo_calls(&ctx), ["binstall", "install"]);
            assert_eq!(failure_records(&ctx).len(), 1);

            ctx.set_mock_cargo(&installing_cargo(&ctx));
            let skipped = pre_tool_use(&mut ctx).await?;
            assert!(!skipped.has_context_containing(HELPER_CONTEXT));
            assert_eq!(
                cargo_calls(&ctx),
                ["binstall", "install"],
                "a hook event started the installer again"
            );

            ctx.symposium(&["helper-kit-probe"]).await?;
            assert_eq!(
                cargo_calls(&ctx),
                ["binstall", "install", "binstall", "install"]
            );
            assert!(failure_records(&ctx).is_empty());

            let installed = pre_tool_use(&mut ctx).await?;
            assert!(
                installed.has_context_containing(HELPER_CONTEXT),
                "{installed:#?}"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

fn age_failure_records(ctx: &TestContext, hours: u64) {
    for record in failure_records(ctx) {
        std::fs::File::options()
            .write(true)
            .open(record)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(hours * 60 * 60))
            .unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn hook_attempts_a_failed_install_again_once_a_day() {
    with_fixture(
        TestMode::SimulationOnly,
        &["hook-helper0"],
        async |mut ctx| {
            ctx.set_mock_cargo(&failing_cargo(&ctx));
            pre_tool_use(&mut ctx).await?;
            assert_eq!(cargo_calls(&ctx), ["binstall", "install"]);

            age_failure_records(&ctx, 23);
            pre_tool_use(&mut ctx).await?;
            assert_eq!(
                cargo_calls(&ctx),
                ["binstall", "install"],
                "a hook attempted the install again within a day"
            );

            age_failure_records(&ctx, 25);
            pre_tool_use(&mut ctx).await?;
            assert_eq!(
                cargo_calls(&ctx),
                ["binstall", "install", "binstall", "install"],
                "a hook did not attempt the install again after a day"
            );

            pre_tool_use(&mut ctx).await?;
            assert_eq!(
                cargo_calls(&ctx),
                ["binstall", "install", "binstall", "install"],
                "the failed retry did not start a new day"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn overrun_installs_of_two_sources_of_one_crate_are_each_attempted_once() {
    with_fixture(
        TestMode::SimulationOnly,
        &["hook-helper0", "hook-helper-pinned0"],
        async |mut ctx| {
            ctx.set_mock_cargo(&hanging_cargo(&ctx));

            pre_tool_use(&mut ctx).await?;
            assert_eq!(cargo_calls(&ctx), ["binstall"]);

            pre_tool_use(&mut ctx).await?;
            assert_eq!(cargo_calls(&ctx), ["binstall", "binstall"]);

            let started = Instant::now();
            pre_tool_use(&mut ctx).await?;
            assert_eq!(
                cargo_calls(&ctx),
                ["binstall", "binstall"],
                "an event attempted an install that already overran"
            );
            assert!(
                started.elapsed() < Duration::from_secs(2),
                "the event waited on an install: {:?}",
                started.elapsed()
            );
            assert_eq!(failure_records(&ctx).len(), 2);
            Ok(())
        },
    )
    .await
    .unwrap();
}

const SLOW_REQUIREMENT: &str = "[[installations]]\n\
                                name = \"slow\"\n\
                                source = \"cargo\"\n\
                                crate = \"slow-tool\"\n\
                                git = \"file:///slow-tool-is-never-cloned\"\n\
                                executable = \"slow-tool\"\n\
                                \n\
                                [[hooks]]\n\
                                requirements = [\"slow\"]\n";

#[tokio::test(flavor = "multi_thread")]
async fn command_left_without_time_by_a_requirement_is_attempted_on_the_next_event() {
    with_fixture(
        TestMode::SimulationOnly,
        &["hook-helper0"],
        async |mut ctx| {
            let manifest = ctx
                .sym
                .config_dir()
                .join("plugins/helper-kit/Symposium.toml");
            let with_requirement =
                std::fs::read_to_string(&manifest)?.replace("[[hooks]]\n", SLOW_REQUIREMENT);
            std::fs::write(&manifest, with_requirement)?;
            ctx.set_mock_cargo(&mock_cargo(
                &ctx,
                &format!("case \" $* \" in *slow-tool*)\n{HANG};; esac\n{INSTALL}"),
            ));

            let overrun = pre_tool_use(&mut ctx).await?;
            assert!(!overrun.has_context_containing(HELPER_CONTEXT));
            let recorded: Vec<_> = failure_records(&ctx)
                .iter()
                .map(|record| record.file_name().unwrap().to_string_lossy().into_owned())
                .collect();
            assert_eq!(recorded.len(), 1, "{recorded:?}");
            assert!(recorded[0].starts_with("slow-tool."), "{recorded:?}");

            let next = pre_tool_use(&mut ctx).await?;
            assert!(next.has_context_containing(HELPER_CONTEXT), "{next:#?}");
            Ok(())
        },
    )
    .await
    .unwrap();
}

async fn installation_events<F>(f: F) -> Vec<serde_json::Value>
where
    F: AsyncFnOnce(),
{
    use symposium::report::{ReportLayer, ReportMode};
    use tracing_subscriber::layer::SubscriberExt;

    symposium_testlib::install_tracing_baseline();
    let (layer, handle) = ReportLayer::new(ReportMode::Json, tracing::Level::INFO);
    let subscriber = tracing_subscriber::registry().with(layer);
    let guard = tracing::subscriber::set_default(subscriber);
    f().await;
    drop(guard);
    handle
        .drain()
        .into_iter()
        .filter(|event| {
            event["kind"]
                .as_str()
                .is_some_and(|kind| kind.starts_with("installation_"))
        })
        .collect()
}

async fn installation_reports<F>(f: F) -> Vec<String>
where
    F: AsyncFnOnce(),
{
    installation_events(f)
        .await
        .iter()
        .filter_map(|event| event["kind"].as_str())
        .map(str::to_string)
        .collect()
}

async fn installation_texts<F>(f: F) -> Vec<String>
where
    F: AsyncFnOnce(),
{
    installation_events(f)
        .await
        .into_iter()
        .map(|event| {
            serde_json::from_value::<symposium::report::ReportEvent>(event)
                .unwrap()
                .format_human()
        })
        .collect()
}

const STARTED: &str = "installing helper for the hooks of plugin helper-kit; without a prebuilt \
                       binary it is built from source, which can take minutes";

#[tokio::test(flavor = "multi_thread")]
async fn sync_says_why_a_helper_was_built_from_source_without_cargo_binstall() {
    with_fixture(
        TestMode::SimulationOnly,
        &["hook-helper0"],
        async |mut ctx| {
            ctx.set_mock_cargo(&mock_cargo(&ctx, &format!("{NO_BINSTALL}{INSTALL}")));

            let texts = installation_texts(async || {
                ctx.symposium(&["sync"]).await.unwrap();
            })
            .await;
            assert_eq!(
                texts,
                [
                    STARTED,
                    "installed helper for the hooks of plugin helper-kit, built from source \
                     because cargo-binstall is not installed; after `cargo install \
                     cargo-binstall` plugins that publish prebuilt binaries install in seconds",
                ]
            );
            assert_eq!(cargo_calls(&ctx), ["binstall", "install"]);
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_says_why_a_helper_was_built_from_source_with_cargo_binstall() {
    with_fixture(
        TestMode::SimulationOnly,
        &["hook-helper0"],
        async |mut ctx| {
            ctx.set_mock_cargo(&mock_cargo(
                &ctx,
                &format!("{BINSTALL_WITHOUT_PREBUILT}{INSTALL}"),
            ));

            let texts = installation_texts(async || {
                ctx.symposium(&["sync"]).await.unwrap();
            })
            .await;
            assert_eq!(
                texts,
                [
                    STARTED,
                    "installed helper for the hooks of plugin helper-kit, built from source \
                     because cargo binstall found no prebuilt binary for this platform",
                ]
            );
            assert_eq!(cargo_calls(&ctx), ["binstall", "install"]);
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_does_not_blame_the_plugin_when_cargo_binstall_fails() {
    with_fixture(
        TestMode::SimulationOnly,
        &["hook-helper0"],
        async |mut ctx| {
            ctx.set_mock_cargo(&mock_cargo(
                &ctx,
                &format!("{BINSTALL_UNREACHABLE}{INSTALL}"),
            ));

            let texts = installation_texts(async || {
                ctx.symposium(&["sync"]).await.unwrap();
            })
            .await;
            assert_eq!(
                texts,
                [
                    STARTED,
                    "installed helper for the hooks of plugin helper-kit, built from source \
                     because cargo binstall failed",
                ]
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_mentions_no_source_build_when_cargo_binstall_installs_the_helper() {
    with_fixture(
        TestMode::SimulationOnly,
        &["hook-helper0"],
        async |mut ctx| {
            ctx.set_mock_cargo(&mock_cargo(&ctx, &format!("{BINSTALL_PREBUILT}{INSTALL}")));

            let texts = installation_texts(async || {
                ctx.symposium(&["sync"]).await.unwrap();
            })
            .await;
            assert_eq!(
                texts,
                [
                    STARTED,
                    "installed helper for the hooks of plugin helper-kit"
                ]
            );
            assert_eq!(cargo_calls(&ctx), ["binstall"]);
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_installs_the_helper_and_a_second_sync_does_nothing() {
    with_fixture(
        TestMode::SimulationOnly,
        &["hook-helper0"],
        async |mut ctx| {
            ctx.set_mock_cargo(&installing_cargo(&ctx));

            let first = installation_reports(async || {
                ctx.symposium(&["sync"]).await.unwrap();
            })
            .await;
            assert_eq!(first, ["installation_started", "installation_installed"]);
            assert_eq!(cargo_calls(&ctx), ["binstall", "install"]);

            let second = installation_reports(async || {
                ctx.symposium(&["sync"]).await.unwrap();
            })
            .await;
            assert!(second.is_empty(), "{second:?}");
            assert_eq!(cargo_calls(&ctx), ["binstall", "install"]);

            let event = pre_tool_use(&mut ctx).await?;
            assert!(event.has_context_containing(HELPER_CONTEXT), "{event:#?}");
            assert_eq!(cargo_calls(&ctx), ["binstall", "install"]);
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_keeps_the_installs_of_two_sources_of_one_crate() {
    with_fixture(
        TestMode::SimulationOnly,
        &["hook-helper0", "hook-helper-pinned0"],
        async |mut ctx| {
            ctx.set_mock_cargo(&installing_cargo(&ctx));

            ctx.symposium(&["sync"]).await?;
            assert_eq!(
                cargo_calls(&ctx),
                ["binstall", "install", "binstall", "install"]
            );

            ctx.symposium(&["sync"]).await?;
            assert_eq!(
                cargo_calls(&ctx),
                ["binstall", "install", "binstall", "install"],
                "the second sync installed again"
            );
            let installed =
                std::fs::read_dir(ctx.sym.cache_dir().join("binaries/helper-kit-hooks"))?
                    .filter(|entry| {
                        entry
                            .as_ref()
                            .unwrap()
                            .path()
                            .join("bin/helper-kit-hooks")
                            .is_file()
                    })
                    .count();
            assert_eq!(installed, 2);
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_installs_the_helper_a_hook_could_not() {
    with_fixture(
        TestMode::SimulationOnly,
        &["hook-helper0"],
        async |mut ctx| {
            ctx.set_mock_cargo(&failing_cargo(&ctx));
            pre_tool_use(&mut ctx).await?;
            assert_eq!(failure_records(&ctx).len(), 1);

            ctx.set_mock_cargo(&installing_cargo(&ctx));
            ctx.symposium(&["sync"]).await?;
            assert!(failure_records(&ctx).is_empty());

            let event = pre_tool_use(&mut ctx).await?;
            assert!(event.has_context_containing(HELPER_CONTEXT), "{event:#?}");
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_reports_a_failed_install_and_succeeds() {
    with_fixture(
        TestMode::SimulationOnly,
        &["hook-helper0"],
        async |mut ctx| {
            ctx.set_mock_cargo(&failing_cargo(&ctx));

            let reports = installation_reports(async || {
                ctx.symposium(&["sync"]).await.unwrap();
            })
            .await;
            assert_eq!(reports, ["installation_started", "installation_failed"]);
            assert_eq!(cargo_calls(&ctx), ["binstall", "install"]);

            pre_tool_use(&mut ctx).await?;
            assert_eq!(
                cargo_calls(&ctx),
                ["binstall", "install"],
                "a hook event started the installer again"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn use_installs_the_helper_of_the_plugin_it_enables() {
    with_fixture(
        TestMode::SimulationOnly,
        &["hook-helper0"],
        async |mut ctx| {
            let manifest = ctx
                .sym
                .config_dir()
                .join("plugins/helper-kit/Symposium.toml");
            let dormant = std::fs::read_to_string(&manifest)?.replace("depends-on = [\"*\"]\n", "");
            std::fs::write(&manifest, dormant)?;
            ctx.set_mock_cargo(&installing_cargo(&ctx));

            let reports = installation_reports(async || {
                ctx.symposium(&["use", "helper-kit"]).await.unwrap();
            })
            .await;
            assert_eq!(reports, ["installation_started", "installation_installed"]);

            let event = pre_tool_use(&mut ctx).await?;
            assert!(event.has_context_containing(HELPER_CONTEXT), "{event:#?}");
            assert_eq!(cargo_calls(&ctx), ["binstall", "install"]);
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn use_global_outside_a_workspace_installs_the_helper() {
    with_fixture(
        TestMode::SimulationOnly,
        &["hook-helper0"],
        async |mut ctx| {
            std::fs::remove_file(ctx.tempdir.join("Cargo.toml"))?;
            ctx.workspace_root = None;
            let manifest = ctx
                .sym
                .config_dir()
                .join("plugins/helper-kit/Symposium.toml");
            let gated = std::fs::read_to_string(&manifest)?
                .replace("depends-on = [\"*\"]", "depends-on = [\"tokio\"]");
            std::fs::write(&manifest, gated)?;
            ctx.set_mock_cargo(&installing_cargo(&ctx));

            let reports = installation_reports(async || {
                ctx.symposium(&["use", "--global", "helper-kit"])
                    .await
                    .unwrap();
            })
            .await;
            assert_eq!(reports, ["installation_started", "installation_installed"]);
            assert_eq!(cargo_calls(&ctx), ["binstall", "install"]);
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_sync_leaves_a_custom_predicate_tool_to_symposium_sync() {
    with_fixture(
        TestMode::SimulationOnly,
        &["predicate-tool0"],
        async |mut ctx| {
            ctx.sym.config.auto_sync = true;
            ctx.set_mock_cargo(&installing_cargo(&ctx));
            let skill = ctx
                .workspace_root
                .clone()
                .unwrap()
                .join(".agents/skills/tool-gated-skill/SKILL.md");

            ctx.prompt_or_hook("ignored", &[HookStep::session_start()], HookAgent::Codex)
                .await?;
            assert!(cargo_calls(&ctx).is_empty(), "{:?}", cargo_calls(&ctx));
            assert!(!skill.exists());

            ctx.symposium(&["sync"]).await?;
            assert_eq!(cargo_calls(&ctx), ["binstall", "install"]);
            assert!(skill.exists());
            Ok(())
        },
    )
    .await
    .unwrap();
}

const NOTICE: &str = "Hooks of these plugins are not running";

#[tokio::test(flavor = "multi_thread")]
async fn session_start_names_the_plugin_whose_helper_did_not_install() {
    with_fixture(
        TestMode::SimulationOnly,
        &["hook-helper0"],
        async |mut ctx| {
            let session_start = [HookStep::session_start()];
            ctx.sym.config.auto_sync = true;
            ctx.set_mock_cargo(&installing_cargo(&ctx));

            let before = ctx
                .prompt_or_hook("ignored", &session_start, HookAgent::Claude)
                .await?;
            assert!(!before.has_context_containing(NOTICE), "{before:#?}");
            assert!(cargo_calls(&ctx).is_empty());

            ctx.set_mock_cargo(&failing_cargo(&ctx));
            pre_tool_use(&mut ctx).await?;
            let failed = ctx
                .prompt_or_hook("ignored", &session_start, HookAgent::Claude)
                .await?;
            assert!(failed.has_context_containing(NOTICE), "{failed:#?}");
            assert!(failed.has_context_containing("helper-kit"), "{failed:#?}");
            assert!(
                failed.has_context_containing("symposium sync"),
                "{failed:#?}"
            );

            ctx.set_mock_cargo(&installing_cargo(&ctx));
            ctx.symposium(&["sync"]).await?;
            let installed = ctx
                .prompt_or_hook("ignored", &session_start, HookAgent::Claude)
                .await?;
            assert!(!installed.has_context_containing(NOTICE), "{installed:#?}");
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn session_start_names_the_plugin_whose_helper_did_not_install_with_auto_sync_off() {
    with_fixture(
        TestMode::SimulationOnly,
        &["hook-helper0"],
        async |mut ctx| {
            assert!(!ctx.sym.config.auto_sync);
            ctx.set_mock_cargo(&failing_cargo(&ctx));
            pre_tool_use(&mut ctx).await?;

            let failed = ctx
                .prompt_or_hook("ignored", &[HookStep::session_start()], HookAgent::Claude)
                .await?;
            assert!(failed.has_context_containing(NOTICE), "{failed:#?}");
            assert!(failed.has_context_containing("helper-kit"), "{failed:#?}");
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_runs_install_commands_again_until_they_succeed() {
    with_fixture(
        TestMode::SimulationOnly,
        &["hook-helper0"],
        async |mut ctx| {
            let dir = ctx.tempdir.display().to_string();
            let manifest = ctx
                .sym
                .config_dir()
                .join("plugins/helper-kit/Symposium.toml");
            let with_setup = std::fs::read_to_string(&manifest)?.replace(
                "executable = \"helper-kit-hooks\"\n",
                &format!(
                    "executable = \"helper-kit-hooks\"\n\
                     install_commands = ['echo run >> \"{dir}/setup-runs\" && test -f \"{dir}/setup-ok\"']\n"
                ),
            );
            std::fs::write(&manifest, with_setup)?;
            let setup_runs = |ctx: &symposium_testlib::TestContext| {
                std::fs::read_to_string(ctx.tempdir.join("setup-runs"))
                    .unwrap_or_default()
                    .lines()
                    .count()
            };
            ctx.set_mock_cargo(&installing_cargo(&ctx));

            let failed = installation_reports(async || {
                ctx.symposium(&["sync"]).await.unwrap();
            })
            .await;
            assert_eq!(failed, ["installation_started", "installation_failed"]);
            assert_eq!(setup_runs(&ctx), 1);

            std::fs::write(ctx.tempdir.join("setup-ok"), "")?;
            let retried = installation_reports(async || {
                ctx.symposium(&["sync"]).await.unwrap();
            })
            .await;
            assert_eq!(retried, ["installation_started", "installation_installed"]);
            assert_eq!(setup_runs(&ctx), 2);
            assert_eq!(cargo_calls(&ctx), ["binstall", "install"]);

            let done = installation_reports(async || {
                ctx.symposium(&["sync"]).await.unwrap();
            })
            .await;
            assert!(done.is_empty(), "{done:?}");
            assert_eq!(setup_runs(&ctx), 2);
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_installs_the_helpers_of_two_plugins_with_one_name() {
    with_fixture(
        TestMode::SimulationOnly,
        &["hook-helper0"],
        async |mut ctx| {
            let workspace = ctx.workspace_root.clone().expect("workspace fixture");
            std::fs::write(
                workspace.join("Symposium.toml"),
                "name = \"helper-kit\"\n\
                 \n\
                 [[installations]]\n\
                 name = \"helper\"\n\
                 source = \"cargo\"\n\
                 crate = \"other-kit-hooks\"\n\
                 git = \"file:///other-kit-hooks-is-never-cloned\"\n\
                 executable = \"other-kit-hooks\"\n\
                 \n\
                 [[hooks]]\n\
                 name = \"context\"\n\
                 event = \"PreToolUse\"\n\
                 format = \"symposium\"\n\
                 command = \"helper\"\n",
            )?;
            ctx.set_mock_cargo(&failing_cargo(&ctx));

            let reports = installation_reports(async || {
                ctx.symposium(&["sync"]).await.unwrap();
            })
            .await;
            assert_eq!(
                reports,
                [
                    "installation_started",
                    "installation_failed",
                    "installation_started",
                    "installation_failed"
                ]
            );
            assert_eq!(
                cargo_calls(&ctx),
                ["binstall", "install", "binstall", "install"]
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_installs_the_helpers_of_two_registry_plugins_with_one_name() {
    with_fixture(
        TestMode::SimulationOnly,
        &["hook-helper0"],
        async |mut ctx| {
            let copy = ctx.sym.config_dir().join("plugins/helper-kit-copy");
            std::fs::create_dir_all(&copy)?;
            std::fs::write(
                copy.join("Symposium.toml"),
                "name = \"helper-kit\"\n\
                 depends-on = [\"*\"]\n\
                 \n\
                 [[installations]]\n\
                 name = \"helper\"\n\
                 source = \"cargo\"\n\
                 crate = \"other-kit-hooks\"\n\
                 git = \"file:///other-kit-hooks-is-never-cloned\"\n\
                 executable = \"other-kit-hooks\"\n\
                 \n\
                 [[hooks]]\n\
                 name = \"context\"\n\
                 event = \"PreToolUse\"\n\
                 format = \"symposium\"\n\
                 command = \"helper\"\n",
            )?;
            ctx.set_mock_cargo(&failing_cargo(&ctx));

            let reports = installation_reports(async || {
                ctx.symposium(&["sync"]).await.unwrap();
            })
            .await;
            assert_eq!(
                reports,
                [
                    "installation_started",
                    "installation_failed",
                    "installation_started",
                    "installation_failed"
                ]
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_installs_the_helpers_of_a_registry_and_a_crate_plugin_with_one_name() {
    with_fixture(
        TestMode::SimulationOnly,
        &["crate-facets0"],
        async |mut ctx| {
            let hook = "[[hooks]]\n\
                        name = \"context\"\n\
                        event = \"PreToolUse\"\n\
                        format = \"symposium\"\n\
                        command = \"helper\"\n";
            let registry = ctx.sym.config_dir().join("plugins/helper-kit");
            std::fs::create_dir_all(&registry)?;
            std::fs::write(
                registry.join("Symposium.toml"),
                format!(
                    "name = \"helper-kit\"\n\
                     depends-on = [\"*\"]\n\
                     \n\
                     [[installations]]\n\
                     name = \"helper\"\n\
                     source = \"cargo\"\n\
                     crate = \"helper-kit-hooks\"\n\
                     git = \"file:///helper-kit-hooks-is-never-cloned\"\n\
                     executable = \"helper-kit-hooks\"\n\
                     \n\
                     {hook}"
                ),
            )?;
            std::fs::write(
                ctx.workspace_root
                    .clone()
                    .expect("workspace fixture")
                    .join("crate-f/Symposium.toml"),
                format!(
                    "name = \"helper-kit\"\n\
                     \n\
                     [[installations]]\n\
                     name = \"helper\"\n\
                     source = \"cargo\"\n\
                     crate = \"other-kit-hooks\"\n\
                     git = \"file:///other-kit-hooks-is-never-cloned\"\n\
                     executable = \"other-kit-hooks\"\n\
                     \n\
                     {hook}"
                ),
            )?;
            ctx.set_mock_cargo(&failing_cargo(&ctx));

            let events = installation_events(async || {
                ctx.symposium(&["sync"]).await.unwrap();
            })
            .await;
            let failed: Vec<_> = events
                .iter()
                .filter(|event| event["kind"] == "installation_failed")
                .collect();
            assert_eq!(failed.len(), 2, "{events:#?}");
            Ok(())
        },
    )
    .await
    .unwrap();
}

fn edit_plugin(ctx: &TestContext, plugin: &str, from: &str, to: &str) -> anyhow::Result<()> {
    let manifest = ctx
        .sym
        .config_dir()
        .join(format!("plugins/{plugin}/Symposium.toml"));
    let text = std::fs::read_to_string(&manifest)?;
    assert!(text.contains(from), "{text}");
    std::fs::write(&manifest, text.replace(from, to))?;
    Ok(())
}

fn add_counted_setup(ctx: &TestContext) -> anyhow::Result<()> {
    let dir = ctx.tempdir.display();
    edit_plugin(
        ctx,
        "helper-kit",
        "executable = \"helper-kit-hooks\"\n",
        &format!(
            "executable = \"helper-kit-hooks\"\n\
             install_commands = ['echo run >> \"{dir}/setup-runs\"']\n"
        ),
    )
}

fn setup_runs(ctx: &TestContext) -> usize {
    std::fs::read_to_string(ctx.tempdir.join("setup-runs"))
        .unwrap_or_default()
        .lines()
        .count()
}

fn helper_binary(ctx: &TestContext) -> PathBuf {
    std::fs::read_dir(ctx.sym.cache_dir().join("binaries/helper-kit-hooks"))
        .unwrap()
        .map(|entry| entry.unwrap().path().join("bin/helper-kit-hooks"))
        .find(|binary| binary.is_file())
        .expect("installed helper")
}

#[tokio::test(flavor = "multi_thread")]
async fn hook_events_do_not_run_install_commands_a_sync_completed() {
    with_fixture(
        TestMode::SimulationOnly,
        &["hook-helper0"],
        async |mut ctx| {
            add_counted_setup(&ctx)?;
            ctx.set_mock_cargo(&installing_cargo(&ctx));

            ctx.symposium(&["sync"]).await?;
            assert_eq!(setup_runs(&ctx), 1);

            for _ in 0..2 {
                let event = pre_tool_use(&mut ctx).await?;
                assert!(event.has_context_containing(HELPER_CONTEXT), "{event:#?}");
            }
            assert_eq!(setup_runs(&ctx), 1);
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_runs_install_commands_again_once_the_helper_is_replaced() {
    with_fixture(
        TestMode::SimulationOnly,
        &["hook-helper0"],
        async |mut ctx| {
            add_counted_setup(&ctx)?;
            ctx.set_mock_cargo(&installing_cargo(&ctx));
            ctx.symposium(&["sync"]).await?;
            assert_eq!(setup_runs(&ctx), 1);

            std::fs::File::options()
                .write(true)
                .open(helper_binary(&ctx))?
                .set_modified(SystemTime::now() - Duration::from_secs(3600))?;

            let reports = installation_reports(async || {
                ctx.symposium(&["sync"]).await.unwrap();
            })
            .await;
            assert_eq!(reports, ["installation_started", "installation_installed"]);
            assert_eq!(setup_runs(&ctx), 2);
            assert_eq!(cargo_calls(&ctx), ["binstall", "install"]);
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn hook_events_do_not_reinstall_a_global_helper_already_on_path() {
    with_fixture(
        TestMode::SimulationOnly,
        &["hook-helper0"],
        async |mut ctx| {
            edit_plugin(
                &ctx,
                "helper-kit",
                "git = \"file:///helper-kit-hooks-is-never-cloned\"\n\
                 executable = \"helper-kit-hooks\"\n",
                "global = true\n\
                 executable = \"sh\"\n\
                 args = [\"-c\", \"cat > /dev/null\"]\n",
            )?;
            ctx.set_mock_cargo(&failing_cargo(&ctx));

            for _ in 0..2 {
                pre_tool_use(&mut ctx).await?;
            }
            assert!(cargo_calls(&ctx).is_empty(), "{:?}", cargo_calls(&ctx));
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_installs_the_declared_version_of_a_global_helper_already_on_path() {
    with_fixture(
        TestMode::SimulationOnly,
        &["hook-helper0"],
        async |mut ctx| {
            edit_plugin(
                &ctx,
                "helper-kit",
                "git = \"file:///helper-kit-hooks-is-never-cloned\"\n\
                 executable = \"helper-kit-hooks\"\n",
                "global = true\n\
                 version = \"2.0.0\"\n\
                 executable = \"sh\"\n\
                 args = [\"-c\", \"cat > /dev/null\"]\n",
            )?;
            ctx.set_mock_cargo(&failing_cargo(&ctx));

            ctx.symposium(&["sync"]).await?;
            assert!(!cargo_calls(&ctx).is_empty());
            Ok(())
        },
    )
    .await
    .unwrap();
}

fn make_checker(ctx: &TestContext, installation: &str) -> anyhow::Result<()> {
    edit_plugin(
        ctx,
        "tool-gated",
        "source = \"cargo\"\n\
         crate = \"tool-checker\"\n\
         git = \"file:///tool-checker-is-never-cloned\"\n\
         executable = \"helper-kit-hooks\"\n",
        &format!(
            "{installation}\
             install_commands = ['echo run >> \"{dir}/setup-runs\"']\n",
            dir = ctx.tempdir.display(),
        ),
    )
}

async fn auto_sync_resolves_the_checker_without_setup(installation: &str) {
    let installation = installation.to_string();
    with_fixture(
        TestMode::SimulationOnly,
        &["predicate-tool0"],
        async move |mut ctx| {
            make_checker(&ctx, &installation)?;
            ctx.sym.config.auto_sync = true;
            ctx.set_mock_cargo(&failing_cargo(&ctx));
            let skill = ctx
                .workspace_root
                .clone()
                .unwrap()
                .join(".agents/skills/tool-gated-skill/SKILL.md");

            for _ in 0..2 {
                ctx.prompt_or_hook("ignored", &[HookStep::session_start()], HookAgent::Codex)
                    .await?;
            }
            assert_eq!(setup_runs(&ctx), 0);
            assert!(cargo_calls(&ctx).is_empty(), "{:?}", cargo_calls(&ctx));
            assert!(skill.exists());
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_sync_runs_no_setup_of_a_custom_predicate_tool_without_a_source() {
    auto_sync_resolves_the_checker_without_setup("executable = \"true\"\n").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_sync_runs_neither_cargo_nor_setup_for_a_global_custom_predicate_tool_on_path() {
    auto_sync_resolves_the_checker_without_setup(
        "source = \"cargo\"\n\
         crate = \"tool-checker\"\n\
         global = true\n\
         executable = \"true\"\n",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_sync_does_not_install_a_global_custom_predicate_tool() {
    with_fixture(
        TestMode::SimulationOnly,
        &["predicate-tool0"],
        async |mut ctx| {
            edit_plugin(
                &ctx,
                "tool-gated",
                "git = \"file:///tool-checker-is-never-cloned\"\n\
                 executable = \"helper-kit-hooks\"\n",
                "global = true\n\
                 executable = \"symposium-test-checker-not-on-path\"\n",
            )?;
            ctx.sym.config.auto_sync = true;
            ctx.set_mock_cargo(&failing_cargo(&ctx));

            ctx.prompt_or_hook("ignored", &[HookStep::session_start()], HookAgent::Codex)
                .await?;
            assert!(cargo_calls(&ctx).is_empty(), "{:?}", cargo_calls(&ctx));
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_sync_does_not_run_the_setup_of_a_custom_predicate_tool() {
    with_fixture(
        TestMode::SimulationOnly,
        &["predicate-tool0"],
        async |mut ctx| {
            let dir = ctx.tempdir.display().to_string();
            edit_plugin(
                &ctx,
                "tool-gated",
                "executable = \"helper-kit-hooks\"\n",
                &format!(
                    "executable = \"helper-kit-hooks\"\n\
                     install_commands = ['echo run >> \"{dir}/setup-runs\"; exit 1']\n"
                ),
            )?;
            ctx.set_mock_cargo(&installing_cargo(&ctx));
            ctx.symposium(&["sync"]).await?;
            let after_sync = setup_runs(&ctx);
            assert!(after_sync > 0);

            ctx.sym.config.auto_sync = true;
            ctx.prompt_or_hook("ignored", &[HookStep::session_start()], HookAgent::Codex)
                .await?;
            assert_eq!(setup_runs(&ctx), after_sync);
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn plugin_try_installs_the_helper_of_the_plugin_it_tries() {
    with_fixture(
        TestMode::SimulationOnly,
        &["hook-helper0"],
        async |mut ctx| {
            std::fs::remove_dir_all(ctx.sym.config_dir().join("plugins/helper-kit"))?;
            let authoring = ctx
                .workspace_root
                .clone()
                .expect("workspace fixture")
                .join("authoring/try-kit");
            std::fs::create_dir_all(&authoring)?;
            std::fs::write(
                authoring.join("Symposium.toml"),
                "name = \"try-kit\"\n\
                 depends-on = [\"*\"]\n\
                 \n\
                 [[installations]]\n\
                 name = \"helper\"\n\
                 source = \"cargo\"\n\
                 crate = \"try-kit-hooks\"\n\
                 git = \"file:///try-kit-hooks-is-never-cloned\"\n\
                 executable = \"helper-kit-hooks\"\n\
                 \n\
                 [[hooks]]\n\
                 name = \"context\"\n\
                 event = \"PreToolUse\"\n\
                 format = \"symposium\"\n\
                 command = \"helper\"\n",
            )?;
            ctx.set_mock_cargo(&installing_cargo(&ctx));

            let path = authoring.display().to_string();
            let events = installation_events(async || {
                ctx.symposium(&["plugin", "try", &path]).await.unwrap();
            })
            .await;
            assert!(
                events
                    .iter()
                    .any(|event| event["kind"] == "installation_installed"
                        && event["plugin"] == "try-kit"),
                "{events:#?}"
            );
            assert_eq!(cargo_calls(&ctx), ["binstall", "install"]);
            Ok(())
        },
    )
    .await
    .unwrap();
}

const INSTALL_NAMING_ITS_VERSION: &str = "[ \"$1\" = install ] || exit 1\n\
                                          install_root=\n\
                                          crate_spec=\n\
                                          while [ \"$#\" -gt 0 ]; do\n\
                                            if [ \"$1\" = --root ]; then shift; install_root=$1; fi\n\
                                            crate_spec=$1\n\
                                            shift\n\
                                          done\n\
                                          mkdir -p \"$install_root/bin\" || exit 1\n\
                                          cat > \"$install_root/bin/helper-kit-hooks\" <<HELPER\n\
                                          #!/bin/sh\n\
                                          echo '{\"PreToolUse\":{\"additionalContext\":\"helper-ran-${crate_spec#*@}\"}}'\n\
                                          HELPER\n\
                                          chmod +x \"$install_root/bin/helper-kit-hooks\"\n";

const HELPER_GIT: &str = "git = \"file:///helper-kit-hooks-is-never-cloned\"\n";

fn pin_helper_to_a_release(ctx: &TestContext) -> anyhow::Result<()> {
    edit_plugin(ctx, "helper-kit", HELPER_GIT, "version = \"1.0.0\"\n")
}

fn move_helper_pin(ctx: &TestContext) -> anyhow::Result<()> {
    edit_plugin(
        ctx,
        "helper-kit",
        "version = \"1.0.0\"\n",
        "version = \"2.0.0\"\n",
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_installs_the_release_a_helper_pin_moved_to() {
    with_fixture(
        TestMode::SimulationOnly,
        &["hook-helper0"],
        async |mut ctx| {
            pin_helper_to_a_release(&ctx)?;
            add_counted_setup(&ctx)?;
            ctx.set_mock_cargo(&mock_cargo(&ctx, INSTALL_NAMING_ITS_VERSION));

            ctx.symposium(&["sync"]).await?;
            let before = pre_tool_use(&mut ctx).await?;
            assert!(
                before.has_context_containing("helper-ran-1.0.0"),
                "{before:#?}"
            );
            assert_eq!(cargo_calls(&ctx), ["binstall", "install"]);
            assert_eq!(setup_runs(&ctx), 1);

            move_helper_pin(&ctx)?;
            ctx.symposium(&["sync"]).await?;
            assert_eq!(
                cargo_calls(&ctx),
                ["binstall", "install", "binstall", "install"]
            );
            assert_eq!(setup_runs(&ctx), 2);

            ctx.symposium(&["sync"]).await?;
            let after = pre_tool_use(&mut ctx).await?;
            assert!(
                after.has_context_containing("helper-ran-2.0.0"),
                "{after:#?}"
            );
            assert_eq!(
                cargo_calls(&ctx),
                ["binstall", "install", "binstall", "install"],
                "a further sync or the hook event installed again"
            );
            assert_eq!(setup_runs(&ctx), 2);
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn hook_event_after_a_helper_pin_moved_runs_the_newly_pinned_release() {
    with_fixture(
        TestMode::SimulationOnly,
        &["hook-helper0"],
        async |mut ctx| {
            pin_helper_to_a_release(&ctx)?;
            ctx.set_mock_cargo(&mock_cargo(&ctx, INSTALL_NAMING_ITS_VERSION));
            ctx.symposium(&["sync"]).await?;

            move_helper_pin(&ctx)?;
            let event = pre_tool_use(&mut ctx).await?;
            assert!(
                event.has_context_containing("helper-ran-2.0.0"),
                "{event:#?}"
            );
            assert!(
                !event.has_context_containing("helper-ran-1.0.0"),
                "{event:#?}"
            );
            assert_eq!(
                cargo_calls(&ctx),
                ["binstall", "install", "binstall", "install"]
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_keeps_the_releases_two_plugins_pin_one_crate_to() {
    with_fixture(
        TestMode::SimulationOnly,
        &["hook-helper0", "hook-helper-pinned0"],
        async |mut ctx| {
            pin_helper_to_a_release(&ctx)?;
            edit_plugin(
                &ctx,
                "helper-kit-pinned",
                &format!("version = \"0.1.0\"\n{HELPER_GIT}"),
                "version = \"2.0.0\"\n",
            )?;
            ctx.set_mock_cargo(&mock_cargo(&ctx, INSTALL_NAMING_ITS_VERSION));

            ctx.symposium(&["sync"]).await?;
            assert_eq!(
                cargo_calls(&ctx),
                ["binstall", "install", "binstall", "install"]
            );

            ctx.symposium(&["sync"]).await?;
            pre_tool_use(&mut ctx).await?;
            assert_eq!(
                cargo_calls(&ctx),
                ["binstall", "install", "binstall", "install"],
                "the second sync or the hook event installed again"
            );
            let releases = ctx.sym.cache_dir().join("binaries/helper-kit-hooks");
            for version in ["1.0.0", "2.0.0"] {
                let binary = releases.join(version).join("bin/helper-kit-hooks");
                assert!(binary.is_file(), "{}", binary.display());
            }
            Ok(())
        },
    )
    .await
    .unwrap();
}
