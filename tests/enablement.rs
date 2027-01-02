//! The enablement commands: `symposium use`, `search`, and `status`,
//! plus the discovery consent prompt they share a config section with.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use symposium::config::{PluginRef, UseEntry};
use symposium::output::Output;
use symposium::pm::PackageId;
use symposium::status_command::StatusState;
use symposium_testlib::{HookStep, TestContext, TestMode, with_fixture};

/// Every installed skill directory under `parent` named `<skill_name>` or
/// `<skill_name>-<hash>`, including skills delivered inside compiled plugins.
fn find_installed_skills(parent: &Path, skill_name: &str) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let matches = name == skill_name
            || (name.starts_with(skill_name)
                && name.as_bytes().get(skill_name.len()) == Some(&b'-'));
        if matches && path.join("SKILL.md").is_file() {
            out.push(path.clone());
        }
        if path.join(".claude-plugin/plugin.json").is_file() {
            out.extend(find_installed_skills(&path.join("skills"), skill_name));
        }
    }
    out.sort();
    out
}

/// The unique installed skill directory with this name. Panics on 0 or >1.
fn find_installed_skill(parent: &Path, skill_name: &str) -> PathBuf {
    let mut hits = find_installed_skills(parent, skill_name);
    assert_eq!(
        hits.len(),
        1,
        "expected exactly one installed skill named `{skill_name}` under {}, found {hits:?}",
        parent.display(),
    );
    hits.pop().unwrap()
}

fn read_config(ctx: &TestContext) -> String {
    std::fs::read_to_string(ctx.sym.config_dir().join("config.toml")).unwrap()
}

fn snapshot(ctx: &TestContext) -> BTreeMap<PathBuf, Option<String>> {
    let mut entries = BTreeMap::new();
    let mut pending = vec![ctx.tempdir.clone()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path == ctx.sym.cache_dir() {
                continue;
            }
            let relative = path.strip_prefix(&ctx.tempdir).unwrap().to_path_buf();
            if path.is_dir() {
                entries.insert(relative, None);
                pending.push(path);
            } else {
                entries.insert(relative, Some(std::fs::read_to_string(&path).unwrap()));
            }
        }
    }
    entries
}

fn record_git_fetch(ctx: &TestContext, url: &str) -> PathBuf {
    let cached =
        symposium_install::git::GitCacheManager::new(&ctx.sym.install_context(), "plugins")
            .cache_path_for_url(url)
            .unwrap();
    std::fs::create_dir_all(&cached).unwrap();
    std::fs::write(
        cached.join(symposium_install::git::CACHE_META_FILENAME),
        serde_json::json!({
            "commit_sha": "0000000000000000000000000000000000000000",
            "fetched_at": chrono::Utc::now().to_rfc3339(),
            "source_url": url,
        })
        .to_string(),
    )
    .unwrap();
    cached
}

fn fetch_facet_review(ctx: &TestContext) {
    let url = "https://github.com/example/facet-skills/tree/main/facet-review";
    std::fs::write(
        record_git_fetch(ctx, url).join("SKILL.md"),
        "---\nname: facet-review\ndescription: Review guidance fetched by facet-kit\n---\n\nReview guidance.\n",
    )
    .unwrap();
}

/// Run `f` with a JSON report layer installed and return the drained events.
async fn with_report<F>(f: F) -> Vec<serde_json::Value>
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
    handle.drain()
}

// ── use ──────────────────────────────────────────────────────────────

/// `use <dep>` records a workspace-scoped entry and installs the
/// dependency's embedded skills right away; running it again changes
/// nothing.
#[tokio::test]
async fn use_records_workspace_entry_and_installs() {
    with_fixture(
        TestMode::SimulationOnly,
        &["auto-enable0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;
            let skills_dir = ctx.workspace_root.clone().unwrap().join(".agents/skills");

            // Unconsented, the dependency's skills stay out.
            ctx.symposium(&["sync"]).await?;
            assert!(find_installed_skills(&skills_dir, "a-guidance").is_empty());

            ctx.symposium(&["use", "crate-a"]).await?;
            find_installed_skill(&skills_dir, "a-guidance");

            let config = read_config(&ctx);
            assert!(config.contains("crate-a"), "entry recorded: {config}");
            assert!(
                config.contains("workspace") || config.contains("repository"),
                "entry is workspace-scoped: {config}"
            );

            ctx.symposium(&["use", "crate-a"]).await?;
            assert_eq!(config, read_config(&ctx), "re-using must not duplicate");
            ctx.symposium(&["use", "crate_a"]).await?;
            assert_eq!(
                config,
                read_config(&ctx),
                "another spelling must not duplicate"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

fn git(dir: &Path, args: &[&str]) -> anyhow::Result<()> {
    let out = std::process::Command::new("git")
        .args([
            "-c",
            "core.excludesFile=/dev/null",
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .current_dir(dir)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .output()?;
    anyhow::ensure!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(())
}

#[tokio::test]
async fn use_applies_in_every_worktree_of_the_repository() {
    with_fixture(
        TestMode::SimulationOnly,
        &["auto-enable0"],
        async |mut ctx| {
            let main = ctx.workspace_root.clone().unwrap();
            let siblings = tempfile::tempdir()?;
            let task = siblings.path().join("task");
            let old = siblings.path().join("old");
            std::fs::write(main.join(".gitignore"), "dot-symposium/\nCargo.lock\n")?;
            git(&main, &["init", "--quiet", "--initial-branch=main"])?;
            git(&main, &["add", "."])?;
            git(&main, &["commit", "--quiet", "-m", "initial"])?;
            for (branch, dir) in [("task", &task), ("old", &old)] {
                let dir = dir.to_str().unwrap();
                git(&main, &["worktree", "add", "--quiet", "-b", branch, dir])?;
            }
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;

            ctx.sym.config.plugins.used.push(UseEntry::scoped(
                PluginRef::new("cargo", "crate-a"),
                old.clone(),
            ));
            ctx.sym.save_config()?;
            ctx.workspace_root = Some(task.clone());
            ctx.symposium(&["use", "crate-a"]).await?;
            let config = read_config(&ctx);
            assert!(config.contains("repository"), "{config}");
            assert!(config.contains(r#"pm = "cargo""#), "{config}");
            assert!(!config.contains(old.to_str().unwrap()), "{config}");

            git(
                &main,
                &["worktree", "remove", "--force", old.to_str().unwrap()],
            )?;
            ctx.workspace_root = Some(main.clone());
            ctx.symposium(&["sync"]).await?;
            find_installed_skill(&main.join(".agents/skills"), "a-guidance");

            ctx.workspace_root = Some(task.clone());
            ctx.symposium(&["use", "--remove", "crate-a"]).await?;
            assert!(find_installed_skills(&task.join(".agents/skills"), "a-guidance").is_empty());
            ctx.workspace_root = Some(main.clone());
            ctx.symposium(&["sync"]).await?;
            assert!(find_installed_skills(&main.join(".agents/skills"), "a-guidance").is_empty());

            ctx.workspace_root = Some(task.clone());
            ctx.symposium(&["use", "crate-a"]).await?;
            git(
                &main,
                &["worktree", "remove", "--force", task.to_str().unwrap()],
            )?;
            ctx.workspace_root = Some(main.clone());
            ctx.symposium(&["sync"]).await?;
            find_installed_skill(&main.join(".agents/skills"), "a-guidance");
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// `--global` records an entry with no workspace scope.
#[tokio::test]
async fn use_global_records_unscoped_entry() {
    with_fixture(
        TestMode::SimulationOnly,
        &["auto-enable0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            ctx.symposium(&["use", "--global", "crate-a"]).await?;

            let config = read_config(&ctx);
            // Written precisely, naming its package manager.
            assert!(
                config.contains(r#"pm = "cargo""#) && config.contains(r#"name = "crate-a""#),
                "global entry names its package manager: {config}"
            );
            assert!(
                !config.contains("workspace ="),
                "a global entry carries no workspace scope: {config}"
            );
            ctx.symposium(&["use", "--global", "crate_a"]).await?;
            assert_eq!(
                config,
                read_config(&ctx),
                "another spelling must not duplicate"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// A name that is neither a workspace dependency nor a registry hit is
/// rejected instead of recorded.
#[tokio::test]
async fn use_unknown_name_errors() {
    with_fixture(
        TestMode::SimulationOnly,
        &["auto-enable0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            let err = ctx
                .symposium(&["use", "no-such-plugin"])
                .await
                .expect_err("unknown name should be rejected");
            assert!(
                err.to_string()
                    .contains("no package named `no-such-plugin`"),
                "{err}"
            );
            assert!(
                !read_config(&ctx).contains("no-such-plugin"),
                "nothing recorded"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// A registry is a trust root, so `use`-ing something it already offers is a
/// no-op rather than a recorded entry.
#[tokio::test]
async fn use_registry_content_is_a_noop() {
    with_fixture(TestMode::SimulationOnly, &["plugins0"], async |mut ctx| {
        ctx.symposium(&["init", "--add-agent", "claude"]).await?;
        ctx.symposium(&["use", "serde-guidance"]).await?;
        assert!(
            !read_config(&ctx).contains("serde-guidance"),
            "{}",
            read_config(&ctx)
        );
        Ok(())
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn use_matches_registry_plugin_names_exactly() {
    with_fixture(
        TestMode::SimulationOnly,
        &["dormant-plugin0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            let err = ctx
                .symposium(&["use", "gateless_plugin"])
                .await
                .expect_err("a registry plugin name is not a crate name");
            assert!(
                err.to_string()
                    .contains("no package named `gateless_plugin`"),
                "{err}"
            );
            assert!(!read_config(&ctx).contains("gateless_plugin"));
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// A crate name matches the way cargo matches it, so `crate_a` names the
/// dependency `crate-a` in `auto-enable`, `use` and `disable` alike.
#[tokio::test]
async fn plugins_entries_match_crate_names_like_cargo() {
    with_fixture(
        TestMode::SimulationOnly,
        &["auto-enable0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            let project_plugin = ctx
                .workspace_root
                .clone()
                .unwrap()
                .join(".claude/skills/crate-a/skills/a-guidance/SKILL.md");
            let installed = || project_plugin.is_file();

            ctx.sym.config.plugins.auto_enable = vec![PluginRef::new("cargo", "crate_a")];
            ctx.symposium(&["sync"]).await?;
            assert!(installed(), "auto-enable");

            ctx.sym.config.plugins.auto_enable.clear();
            ctx.sym.config.plugins.used =
                vec![UseEntry::global(PluginRef::new("cargo", "crate_a"))];
            ctx.symposium(&["sync"]).await?;
            let user_plugin = ctx.sym.home_dir().join(".claude/skills/crate-a");
            assert!(
                user_plugin.join("skills/a-guidance/SKILL.md").is_file(),
                "use"
            );

            ctx.sym.config.plugins.used.clear();
            ctx.sym.config.plugins.auto_enable = vec!["*".into()];
            ctx.sym.config.plugins.disable = vec!["crate_a".into()];
            ctx.symposium(&["sync"]).await?;
            assert!(!installed(), "disable");
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// A registry plugin's name matches exactly: using `gateless_plugin`
/// neither wakes the dormant `gateless-plugin` nor is taken for a crate, and
/// `disable = ["gateless_plugin"]` does not block it. `auto-enable` is consent
/// for dependencies, so it wakes no registry plugin whatever the spelling.
#[tokio::test]
async fn plugins_entries_match_registry_plugin_names_exactly() {
    with_fixture(
        TestMode::SimulationOnly,
        &["dormant-plugin0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;
            let skills_dir = ctx.workspace_root.clone().unwrap().join(".agents/skills");
            let woken = || !find_installed_skills(&skills_dir, "gateless-guidance").is_empty();

            ctx.sym.config.plugins.auto_enable =
                vec![PluginRef::new("user-plugins", "gateless-plugin")];
            ctx.sym.config.plugins.used = vec![UseEntry::global(PluginRef::new(
                "user-plugins",
                "gateless_plugin",
            ))];
            ctx.symposium(&["sync"]).await?;
            assert!(!woken(), "auto-enable and a folded `use` spelling");

            ctx.sym.config.plugins.auto_enable.clear();
            ctx.sym.config.plugins.used.clear();
            ctx.sym.config.plugins.disable = vec!["gateless_plugin".into()];
            ctx.symposium(&["use", "gateless-plugin"]).await?;
            assert!(woken(), "a folded `disable` spelling");

            ctx.symposium(&["use", "--remove", "gateless-plugin"])
                .await?;
            ctx.sym.config.plugins.disable = vec!["gateless-plugin".into()];
            let err = ctx
                .symposium(&["use", "gateless-plugin"])
                .await
                .expect_err("the exact `disable` spelling blocks it");
            assert!(err.to_string().contains("[plugins] disable"), "{err}");
            assert!(!woken());
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn use_global_installs_registry_content_for_the_user() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            ctx.symposium(&["use", "--global", "serde-guidance"])
                .await?;
            assert!(
                read_config(&ctx).contains("serde-guidance"),
                "{}",
                read_config(&ctx)
            );
            let plugin = ctx.sym.home_dir().join(".claude/skills/serde-guidance");
            assert!(plugin.join("skills/serde-guidance/SKILL.md").is_file());

            // Global compilation also visits inactive registry plugins. It must
            // honor disable rather than reinstalling the now-inactive plugin.
            ctx.sym
                .config
                .plugins
                .disable
                .push(symposium::config::PluginRef::new(
                    "user-plugins",
                    "serde-guidance",
                ));
            ctx.sym.save_config()?;
            ctx.symposium(&["sync"]).await?;
            assert!(!plugin.exists());
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn a_global_package_reaches_a_workspace_it_does_not_match() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            ctx.symposium(&["use", "--global", "serde-guidance"])
                .await?;
            let plugin = ctx.sym.home_dir().join(".claude/skills/serde-guidance");
            std::fs::remove_dir_all(&plugin)?;

            let other = ctx.tempdir.join("other-workspace");
            std::fs::create_dir_all(other.join("src"))?;
            std::fs::write(
                other.join("Cargo.toml"),
                "[package]\nname = \"other-workspace\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
            )?;
            std::fs::write(other.join("src/lib.rs"), "")?;
            ctx.workspace_root = Some(other);

            ctx.prompt_or_hook(
                "hello",
                &[HookStep::session_start()],
                symposium::hook_schema::HookAgent::Claude,
            )
            .await?;
            assert!(plugin.join("skills/serde-guidance/SKILL.md").is_file());
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// A workspace missing a crate plugin's required dependency still installs
/// its global skills for every workspace. Its other facets stay inactive here.
#[tokio::test(flavor = "multi_thread")]
async fn use_global_installs_skills_of_a_gated_crate() {
    with_fixture(
        TestMode::SimulationOnly,
        &["consent-facets0"],
        async |mut ctx| {
            let root = ctx.workspace_root.as_ref().unwrap();
            let manifest = root.join("crate-d/Symposium.toml");
            let contents = std::fs::read_to_string(&manifest)?;
            std::fs::write(
                &manifest,
                format!("depends-on = [\"cargo:missing\"]\n{contents}"),
            )?;

            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            ctx.symposium(&["use", "--global", "crate-d"]).await?;
            let plugin = ctx.sym.home_dir().join(".claude/skills/crate-d");
            assert!(plugin.join("skills/d-guidance/SKILL.md").is_file());
            assert!(active_crate_d_facets(&mut ctx).await?.is_empty());
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn use_global_installs_a_crate_under_its_version() {
    with_fixture(
        TestMode::SimulationOnly,
        &["auto-enable0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;
            ctx.symposium(&["use", "--global", "crate-a"]).await?;

            let plugin = ctx
                .sym
                .home_dir()
                .join(".codex/plugins/cache/symposium/crate-a");
            let versions: Vec<_> = std::fs::read_dir(&plugin)?
                .flatten()
                .filter(|entry| entry.path().is_dir())
                .map(|entry| entry.file_name())
                .collect();
            assert_eq!(versions, ["0.1.0"]);
            assert!(plugin.join("0.1.0/skills/a-guidance/SKILL.md").is_file());
            let manifest: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(plugin.join("0.1.0/plugin.json"))?)?;
            assert_eq!(manifest["version"], "0.1.0");
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn use_global_again_changes_nothing() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugin-facets0", "workspace-empty0"],
        async |mut ctx| {
            let home = ctx.sym.home_dir().to_path_buf();
            let project = ctx.workspace_root.clone().unwrap();
            let agents = [
                (
                    "claude",
                    home.join(".claude/skills/facet-kit"),
                    project.join(".mcp.json"),
                ),
                (
                    "codex",
                    home.join(".codex/plugins/cache/symposium/facet-kit/0.0.0"),
                    home.join(".codex/config.toml"),
                ),
                (
                    "copilot",
                    ctx.sym.config_dir().join("installed/facet-kit"),
                    home.join(".copilot/mcp-config.json"),
                ),
                (
                    "antigravity",
                    home.join(".gemini/config/plugins/facet-kit"),
                    project.join(".agents/mcp_config.json"),
                ),
                (
                    "goose",
                    home.join(".agents/plugins/facet-kit"),
                    home.join(".config/goose/config.yaml"),
                ),
                (
                    "kiro",
                    project.join(".kiro"),
                    project.join(".kiro/settings/mcp.json"),
                ),
                (
                    "opencode",
                    project.join(".opencode"),
                    project.join("opencode.json"),
                ),
            ];
            let mut init = vec!["init"];
            for (agent, ..) in &agents {
                init.extend(["--add-agent", *agent]);
            }
            ctx.sym.config.sync_debounce_secs = 0;
            ctx.symposium(&init).await?;

            fetch_facet_review(&ctx);
            ctx.symposium(&["use", "--global", "facet-kit"]).await?;
            let installed = snapshot(&ctx);
            fetch_facet_review(&ctx);
            ctx.symposium(&["use", "--global", "facet-kit"]).await?;
            let reinstalled = snapshot(&ctx);

            let changed: BTreeMap<_, _> = installed
                .keys()
                .chain(reinstalled.keys())
                .filter(|path| installed.get(*path) != reinstalled.get(*path))
                .map(|path| (path, (installed.get(path), reinstalled.get(path))))
                .collect();
            assert!(
                changed.is_empty(),
                "the second run changed (before, after): {changed:#?}"
            );

            assert_eq!(
                ctx.sym.config.plugins.used,
                [symposium::config::UseEntry::global(
                    symposium::config::PluginRef::new("user-plugins", "facet-kit",)
                )],
            );

            let bookkeeping: Vec<_> = installed
                .keys()
                .filter(|path| path.ends_with(symposium_install::git::CACHE_META_FILENAME))
                .collect();
            assert!(bookkeeping.is_empty(), "installed: {bookkeeping:#?}");

            for (agent, skills_root, mcp_config) in &agents {
                for skill in ["facet-guidance", "facet-review"] {
                    assert!(
                        skills_root
                            .join("skills")
                            .join(skill)
                            .join("SKILL.md")
                            .is_file(),
                        "{agent} has no {skill} under {}",
                        skills_root.display()
                    );
                }
                let mcp_config = std::fs::read_to_string(mcp_config)?;
                assert_eq!(
                    mcp_config.matches("--facet-kit-stdio").count(),
                    1,
                    "{agent} MCP servers: {mcp_config}"
                );
            }

            for hooks in [
                ".claude/settings.json",
                ".codex/hooks.json",
                ".github/hooks/symposium.json",
                ".agents/hooks.json",
                ".kiro/agents/symposium.json",
            ] {
                let registered = std::fs::read_to_string(project.join(hooks))?;
                let commands: Vec<&str> = registered
                    .split('"')
                    .filter(|value| value.starts_with("symposium hook"))
                    .collect();
                let distinct: BTreeSet<&str> = commands.iter().copied().collect();
                assert!(
                    !commands.is_empty() && commands.len() == distinct.len(),
                    "{hooks}: {commands:?}"
                );
            }

            let fired = ctx
                .prompt_or_hook(
                    "ignored",
                    &[HookStep::PreToolUse {
                        tool_name: "Bash".to_string(),
                        tool_input: serde_json::json!({ "command": "ls" }),
                    }],
                    symposium::hook_schema::HookAgent::Claude,
                )
                .await?;
            let context = fired.hooks[0].output["hookSpecificOutput"]["additionalContext"]
                .as_str()
                .unwrap_or_default();
            assert_eq!(
                context.matches("facet-kit-hook-fired").count(),
                1,
                "{:#?}",
                fired.hooks
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn use_global_outside_a_workspace_installs_for_the_user() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugin-facets0"],
        async |mut ctx| {
            assert!(ctx.workspace_root.is_none());
            let home = ctx.sym.home_dir().to_path_buf();
            let installed = [
                (
                    "claude",
                    "Claude Code",
                    home.join(".claude/skills/facet-kit"),
                ),
                (
                    "codex",
                    "Codex CLI",
                    home.join(".codex/plugins/cache/symposium/facet-kit/0.0.0"),
                ),
                (
                    "copilot",
                    "GitHub Copilot",
                    ctx.sym.config_dir().join("installed/facet-kit"),
                ),
                (
                    "antigravity",
                    "Antigravity CLI",
                    home.join(".gemini/config/plugins/facet-kit"),
                ),
                ("goose", "Goose", home.join(".agents/plugins/facet-kit")),
            ];
            let mut init = vec!["init", "--add-agent", "kiro", "--add-agent", "opencode"];
            for (agent, ..) in &installed {
                init.extend(["--add-agent", *agent]);
            }
            ctx.symposium(&init).await?;
            fetch_facet_review(&ctx);

            let reported = with_report(async || {
                ctx.symposium(&["use", "--global", "facet-kit"])
                    .await
                    .unwrap();
            })
            .await;

            for (agent, _, plugin) in &installed {
                for skill in ["facet-guidance", "facet-review"] {
                    assert!(
                        plugin.join("skills").join(skill).join("SKILL.md").is_file(),
                        "{agent} has no {skill} under {}",
                        plugin.display()
                    );
                }
            }
            for registered in [".codex/config.toml", ".copilot/settings.json"] {
                let registered = std::fs::read_to_string(home.join(registered))?;
                assert!(registered.contains("facet-kit@symposium"), "{registered}");
            }
            let not_installed: Vec<&str> = reported
                .iter()
                .filter(|event| event["kind"] == "info")
                .filter_map(|event| event["message"].as_str())
                .filter(|message| message.contains("Kiro") && message.contains("OpenCode"))
                .collect();
            assert_eq!(not_installed.len(), 1, "{reported:#?}");
            for (_, name, _) in &installed {
                assert!(!not_installed[0].contains(name), "{not_installed:?}");
            }
            let not_registered = reported
                .iter()
                .filter_map(|event| event["message"].as_str())
                .filter(|message| message.contains("MCP"))
                .count();
            assert_eq!(not_registered, 1, "{reported:#?}");
            for (agent, file) in user_mcp_files(&ctx) {
                let registered = std::fs::read_to_string(&file).unwrap_or_default();
                assert!(
                    !registered.contains("--facet-kit-stdio"),
                    "{agent}: {registered}"
                );
            }

            ctx.symposium(&["use", "--global", "--remove", "facet-kit"])
                .await?;
            for (agent, _, plugin) in &installed {
                assert!(!plugin.exists(), "{agent} keeps {}", plugin.display());
            }
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn use_global_outside_a_workspace_evaluates_custom_predicates() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugin-facets0"],
        async |mut ctx| {
            let kit = ctx.sym.config_dir().join("plugins/checked-kit");
            std::fs::create_dir_all(&kit)?;
            std::fs::write(kit.join("check.sh"), "exit 0\n")?;
            let mut manifest = String::from(
                "name = \"checked-kit\"\n\n\
                 [[installations]]\nname = \"check\"\nscript = \"check.sh\"\n\n\
                 [[predicate]]\nname = \"checked\"\ncommand = \"check\"\n",
            );
            for (server, gate) in [("passing", "checked(on)"), ("failing", "not(checked(on))")] {
                manifest.push_str(&format!(
                    "\n[[mcp_servers]]\nname = \"checked-kit-{server}\"\n\
                     command = \"/usr/bin/true\"\nargs = []\nenv = []\npredicates = [\"{gate}\"]\n"
                ));
            }
            std::fs::write(kit.join("Symposium.toml"), manifest)?;
            ctx.symposium(&["init", "--hook-scope", "global", "--add-agent", "claude"])
                .await?;

            ctx.symposium(&["use", "--global", "checked-kit"]).await?;

            let registered = std::fs::read_to_string(ctx.sym.home_dir().join(".claude.json"))?;
            assert!(registered.contains("checked-kit-passing"), "{registered}");
            assert!(!registered.contains("checked-kit-failing"), "{registered}");
            Ok(())
        },
    )
    .await
    .unwrap();
}

fn user_mcp_files(ctx: &TestContext) -> [(&'static str, PathBuf); 7] {
    let home = ctx.sym.home_dir();
    [
        ("claude", home.join(".claude.json")),
        ("codex", home.join(".codex/config.toml")),
        ("copilot", home.join(".copilot/mcp-config.json")),
        ("antigravity", home.join(".gemini/config/mcp_config.json")),
        ("goose", home.join(".config/goose/config.yaml")),
        ("kiro", home.join(".kiro/settings/mcp.json")),
        ("opencode", home.join(".config/opencode/opencode.json")),
    ]
}

fn registrations_of_facet_kit(ctx: &TestContext) -> Vec<(&'static str, usize)> {
    user_mcp_files(ctx)
        .into_iter()
        .map(|(agent, file)| {
            let registered = std::fs::read_to_string(file).unwrap_or_default();
            (agent, registered.matches("--facet-kit-stdio").count())
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn use_global_outside_a_workspace_registers_mcp_servers_for_the_user() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugin-facets0"],
        async |mut ctx| {
            let mut init = vec!["init", "--hook-scope", "global"];
            for (agent, _) in user_mcp_files(&ctx) {
                init.extend(["--add-agent", agent]);
            }
            ctx.sym.config.sync_debounce_secs = 0;
            ctx.symposium(&init).await?;
            fetch_facet_review(&ctx);

            ctx.symposium(&["use", "--global", "facet-kit"]).await?;
            for (agent, count) in registrations_of_facet_kit(&ctx) {
                assert_eq!(count, 1, "{agent}");
            }

            let installed = snapshot(&ctx);
            fetch_facet_review(&ctx);
            ctx.symposium(&["use", "--global", "facet-kit"]).await?;
            let reinstalled = snapshot(&ctx);
            let changed: Vec<_> = installed
                .keys()
                .chain(reinstalled.keys())
                .filter(|path| installed.get(*path) != reinstalled.get(*path))
                .collect();
            assert!(changed.is_empty(), "the second run changed {changed:#?}");

            ctx.symposium(&["use", "--global", "--remove", "facet-kit"])
                .await?;
            for (agent, count) in registrations_of_facet_kit(&ctx) {
                assert_eq!(count, 0, "{agent}");
            }
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn use_remove_unregisters_the_mcp_servers_of_the_plugin() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugin-facets0", "workspace-empty0"],
        async |mut ctx| {
            let own_entry = project_mcp_entry(&ctx);
            let mut init = vec!["init", "--hook-scope", "global"];
            for (agent, _) in user_mcp_files(&ctx) {
                init.extend(["--add-agent", agent]);
            }
            ctx.symposium(&init).await?;
            fetch_facet_review(&ctx);

            for scope in [&[][..], &["--global"]] {
                ctx.symposium(&[&["use", "facet-kit"][..], scope].concat())
                    .await?;
                for (agent, count) in registrations_of_facet_kit(&ctx) {
                    assert_eq!(count, 1, "{agent} {scope:?}");
                }
                ctx.symposium(&[&["use", "--remove", "facet-kit"][..], scope].concat())
                    .await?;
                for (agent, count) in registrations_of_facet_kit(&ctx) {
                    assert_eq!(count, 0, "{agent} {scope:?}");
                }
            }
            assert_eq!(project_mcp_entry(&ctx), own_entry);
            Ok(())
        },
    )
    .await
    .unwrap();
}

fn project_mcp_entry(ctx: &TestContext) -> String {
    let file = ctx.workspace_root.as_ref().unwrap().join(".mcp.json");
    if !file.exists() {
        std::fs::write(
            &file,
            r#"{"mcpServers":{"facet-kit-server":{"command":"mine"}}}"#,
        )
        .unwrap();
    }
    std::fs::read_to_string(file).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn use_remove_unregisters_the_mcp_servers_of_a_nested_registry_entry() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugin-facets0"],
        async |mut ctx| {
            let entry = ctx.sym.config_dir().join("plugins/tools/widget");
            std::fs::create_dir_all(&entry)?;
            std::fs::write(
                entry.join("Symposium.toml"),
                "name = \"widget\"\n\n[[mcp_servers]]\nname = \"widget-server\"\n\
                 command = \"/usr/bin/true\"\nargs = []\nenv = []\n",
            )?;
            ctx.symposium(&["init", "--hook-scope", "global", "--add-agent", "claude"])
                .await?;
            let claude = ctx.sym.home_dir().join(".claude.json");
            let registered = || std::fs::read_to_string(&claude).unwrap_or_default();

            ctx.symposium(&["use", "--global", "widget"]).await?;
            assert!(registered().contains("widget-server"), "{}", registered());
            ctx.symposium(&["use", "--global", "--remove", "widget"])
                .await?;

            assert!(!registered().contains("widget-server"), "{}", registered());
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// `use` wakes a dormant registry plugin (one no dependency gates), and
/// `--remove` puts it back to sleep, reaping its skills.
#[tokio::test]
async fn use_wakes_and_remove_sleeps_a_dormant_plugin() {
    with_fixture(
        TestMode::SimulationOnly,
        &["dormant-plugin0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;
            let skills_dir = ctx.workspace_root.clone().unwrap().join(".agents/skills");

            ctx.symposium(&["sync"]).await?;
            assert!(find_installed_skills(&skills_dir, "gateless-guidance").is_empty());

            ctx.symposium(&["use", "gateless-plugin"]).await?;
            find_installed_skill(&skills_dir, "gateless-guidance");
            // Written precisely, naming the registry.
            let config = read_config(&ctx);
            assert!(
                config.contains(r#"pm = "user-plugins""#)
                    && config.contains(r#"name = "gateless-plugin""#),
                "{config}"
            );

            ctx.symposium(&["use", "--remove", "gateless-plugin"])
                .await?;
            assert!(find_installed_skills(&skills_dir, "gateless-guidance").is_empty());
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// The recorded `use` entries, as `pm:name`.
fn used_names(ctx: &TestContext) -> Vec<String> {
    ctx.sym
        .config
        .plugins
        .used
        .iter()
        .map(|e| e.plugin().to_string())
        .collect()
}

/// Configure a package manager named `other` whose search finds every name it
/// is asked about, as crates.io does for many a recommendation's name.
fn add_pm_that_finds_everything(ctx: &mut TestContext) {
    let script = ctx.sym.config_dir().join("pm-other.sh");
    std::fs::write(
        &script,
        r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed 's/.*"id":\([0-9]*\),"method".*/\1/')
  case "$line" in
    *'"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocol_version":1,"name":"other"}}\n' "$id" ;;
    *'"canonical_names"'*)
      names=$(printf '%s' "$line" | sed 's/.*"names":\(\[[^]]*\]\).*/\1/')
      printf '{"jsonrpc":"2.0","id":%s,"result":{"names":%s}}\n' "$id" "$names" ;;
    *'"search"'*)
      q=$(printf '%s' "$line" | sed 's/.*"query":"\([^"]*\)".*/\1/')
      printf '{"jsonrpc":"2.0","id":%s,"result":{"plugins":[{"id":{"pm":"other","name":"%s","version":"*"}}]}}\n' "$id" "$q" ;;
    *)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"plugins":[],"deps":[]}}\n' "$id" ;;
  esac
done
"#,
    )
    .unwrap();
    ctx.sym
        .config
        .package_managers
        .push(symposium::config::PackageManagerConfig {
            name: "other".to_string(),
            command: "sh".to_string(),
            args: vec![script.display().to_string()],
        });
}

/// A registry plugin answers its name before any package manager is searched,
/// so a package elsewhere that shares a dormant recommendation's name does not
/// make `use` ambiguous.
#[tokio::test]
async fn use_prefers_a_registry_plugin_over_a_search_hit() {
    with_fixture(
        TestMode::SimulationOnly,
        &["dormant-plugin0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            add_pm_that_finds_everything(&mut ctx);
            let skills_dir = ctx.workspace_root.clone().unwrap().join(".claude/skills");

            ctx.symposium(&["use", "gateless-plugin"]).await?;
            find_installed_skill(&skills_dir, "gateless-guidance");
            assert_eq!(used_names(&ctx), vec!["user-plugins:gateless-plugin"]);

            // Naming the package manager still reaches the search hit.
            ctx.symposium(&["use", "gateless-plugin", "--pm", "other"])
                .await?;
            assert_eq!(
                used_names(&ctx),
                vec!["user-plugins:gateless-plugin", "other:gateless-plugin"]
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// `--remove --pm` drops only that package manager's entry for a name.
#[tokio::test]
async fn use_remove_with_pm_leaves_other_pms_entries() {
    with_fixture(
        TestMode::SimulationOnly,
        &["auto-enable0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            add_pm_that_finds_everything(&mut ctx);
            ctx.symposium(&["use", "crate-a", "--global"]).await?;
            ctx.symposium(&["use", "crate-a", "--global", "--pm", "other"])
                .await?;

            ctx.symposium(&["use", "--remove", "crate-a", "--global", "--pm", "other"])
                .await?;
            assert_eq!(used_names(&ctx), vec!["cargo:crate-a"]);
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// A failed lookup can hide a registry match or an ambiguous dependency.
/// Never grant the remaining package consent unless the user selects its PM.
#[tokio::test]
async fn use_does_not_redirect_a_grant_when_a_source_fails() {
    with_fixture(
        TestMode::SimulationOnly,
        &["auto-enable0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            ctx.sym
                .config
                .registries
                .push(symposium::config::RegistryConfig {
                    name: "other".into(),
                    git: None,
                    path: Some("missing-registry".into()),
                    auto_update: false,
                });
            let error = ctx.symposium(&["use", "crate-a"]).await.unwrap_err();
            assert!(error.to_string().contains("--pm"), "{error:#}");
            assert!(used_names(&ctx).is_empty());

            ctx.sym.config.registries.clear();
            ctx.sym
                .config
                .package_managers
                .push(symposium::config::PackageManagerConfig {
                    name: "other".into(),
                    command: "symposium-test-missing-pm".into(),
                    args: vec![],
                });
            let error = ctx.symposium(&["use", "crate-a"]).await.unwrap_err();
            assert!(error.to_string().contains("--pm"), "{error:#}");
            assert!(used_names(&ctx).is_empty());

            ctx.symposium(&["use", "crate-a", "--pm", "cargo"]).await?;
            assert_eq!(used_names(&ctx), vec!["cargo:crate-a"]);
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// An ambiguous CLI query must leave both plugins dormant. Selecting a
/// registry records the full name and enables just that registry's plugin.
#[tokio::test]
async fn an_ambiguous_use_query_requires_a_pm() {
    with_fixture(
        TestMode::SimulationOnly,
        &["dormant-plugin0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            let workspace_root = ctx.workspace_root.clone().unwrap();
            let skills_dir = ctx.sym.home_dir().join(".claude/skills");

            // A second registry offering a dormant plugin of the same name.
            let other = workspace_root.join("other-registry/gateless-plugin");
            std::fs::create_dir_all(other.join("skills/other-guidance"))?;
            std::fs::write(
                other.join("Symposium.toml"),
                "name = \"gateless-plugin\"\n\n[[skills]]\nsource.path = \"skills\"\n",
            )?;
            std::fs::write(
                other.join("skills/other-guidance/SKILL.md"),
                "---\nname: other-guidance\ndescription: d\n---\nBody.\n",
            )?;
            ctx.sym
                .config
                .registries
                .push(symposium::config::RegistryConfig {
                    name: "other".to_string(),
                    git: None,
                    path: Some(workspace_root.join("other-registry").display().to_string()),
                    auto_update: false,
                });
            ctx.sym.save_config()?;
            let error = ctx
                .symposium(&["use", "gateless-plugin", "--global"])
                .await
                .unwrap_err();
            assert!(error.to_string().contains("--pm"), "{error}");
            assert!(ctx.sym.config.plugins.used.is_empty());
            ctx.symposium(&["sync"]).await?;
            assert!(find_installed_skills(&skills_dir, "gateless-guidance").is_empty());
            assert!(find_installed_skills(&skills_dir, "other-guidance").is_empty());

            ctx.symposium(&["use", "gateless-plugin", "--global", "--pm", "other"])
                .await?;
            let saved = symposium::config::Symposium::from_dir(ctx.sym.config_dir());
            assert_eq!(
                saved.config.plugins.used,
                [symposium::config::UseEntry::global(
                    symposium::config::PluginRef::new("other", "gateless-plugin"),
                )]
            );
            find_installed_skill(&skills_dir, "other-guidance");
            assert!(find_installed_skills(&skills_dir, "gateless-guidance").is_empty());
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// `--remove` drops the entry, reaps the installed skills, and errors when
/// there is nothing left to remove.
#[tokio::test]
async fn use_remove_reaps_and_then_errors() {
    with_fixture(
        TestMode::SimulationOnly,
        &["auto-enable0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;
            let skills_dir = ctx.workspace_root.clone().unwrap().join(".agents/skills");

            ctx.symposium(&["use", "crate-a"]).await?;
            find_installed_skill(&skills_dir, "a-guidance");

            ctx.symposium(&["use", "--remove", "crate-a"]).await?;
            assert!(
                !read_config(&ctx).contains("crate-a"),
                "entry removed: {}",
                read_config(&ctx)
            );
            assert!(
                find_installed_skills(&skills_dir, "a-guidance").is_empty(),
                "skills reaped after removal"
            );

            let err = ctx
                .symposium(&["use", "--remove", "crate-a"])
                .await
                .expect_err("nothing left to remove");
            assert!(err.to_string().contains("no `use` entry"), "{err}");
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// `--remove --global` targets only the global entry, leaving a
/// workspace-scoped one alone.
#[tokio::test]
async fn use_remove_respects_scope() {
    with_fixture(
        TestMode::SimulationOnly,
        &["auto-enable0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            ctx.symposium(&["use", "crate-a"]).await?;

            let err = ctx
                .symposium(&["use", "--remove", "--global", "crate-a"])
                .await
                .expect_err("no global entry to remove");
            assert!(err.to_string().contains("no `use` entry"), "{err}");
            assert!(
                read_config(&ctx).contains("crate-a"),
                "workspace entry untouched"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// `--remove` also forgets the consent prompt's answer: an approval, so the
/// dependency is offered again, and a decline, which `use` refuses to
/// override and points at `--remove` for. A `"*"` entry is left alone.
#[tokio::test]
async fn use_remove_forgets_a_consent_answer() {
    with_fixture(
        TestMode::SimulationOnly,
        &["auto-enable0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;
            let workspace_root = ctx.workspace_root.clone().unwrap();
            let skills_dir = workspace_root.join(".agents/skills");

            ctx.sym.config.plugins.auto_enable = vec![PluginRef::new("cargo", "crate_a")];
            ctx.symposium(&["sync"]).await?;
            find_installed_skill(&skills_dir, "a-guidance");
            ctx.symposium(&["use", "--remove", "crate-a"]).await?;
            assert!(ctx.sym.config.plugins.auto_enable.is_empty());
            assert!(find_installed_skills(&skills_dir, "a-guidance").is_empty());
            let deps = ctx.sym.workspace(&workspace_root);
            let pending = symposium::discovery::pending_candidates(&ctx.sym, &deps).await;
            assert!(
                pending.iter().any(|c| c.id.name == "crate-a"),
                "offered again: {pending:?}"
            );

            ctx.sym.config.plugins.auto_enable = vec!["*".into()];
            ctx.sym.config.plugins.disable = vec!["crate_a".into()];
            let err = ctx
                .symposium(&["use", "crate-a"])
                .await
                .expect_err("a declined name is refused");
            assert!(
                err.to_string().contains("symposium use crate-a --remove"),
                "{err}"
            );
            ctx.symposium(&["use", "--remove", "crate-a"]).await?;
            assert!(ctx.sym.config.plugins.disable.is_empty());
            assert_eq!(
                ctx.sym.config.plugins.auto_enable,
                [symposium::config::PluginRef::bare("*")]
            );
            find_installed_skill(&skills_dir, "a-guidance");

            ctx.sym.config.plugins.disable = vec!["*".into()];
            let err = ctx
                .symposium(&["use", "crate-a"])
                .await
                .expect_err("`*` disables it");
            assert!(err.to_string().contains("remove that entry"), "{err}");
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// A registry plugin sharing the dependency's name does not hide the
/// approval from `--remove`, which also withdraws the dependency's MCP server.
#[tokio::test(flavor = "multi_thread")]
async fn use_remove_forgets_an_approval_a_registry_plugin_shares_a_name_with() {
    with_fixture(
        TestMode::SimulationOnly,
        &["consent-facets0"],
        async |mut ctx| {
            ctx.sym.config.auto_update = symposium::config::AutoUpdate::Off;
            ctx.symposium(&["init", "--add-agent", "claude", "--hook-scope", "global"])
                .await?;
            decide_crate_d(&mut ctx, true).await?;
            ctx.sym.config.plugins.auto_enable = vec![PluginRef::new("cargo", "crate_d")];
            ctx.symposium(&["sync"]).await?;
            let user_mcp = ctx.sym.home_dir().join(".claude.json");
            let registered = || std::fs::read_to_string(&user_mcp).unwrap_or_default();
            assert!(registered().contains("d-server"), "{}", registered());

            let entry = ctx.sym.config_dir().join("plugins/crate-d");
            std::fs::create_dir_all(&entry)?;
            std::fs::write(
                entry.join("Symposium.toml"),
                "name = \"crate-d\"\ndepends-on = [\"crate-d\"]\n",
            )?;
            ctx.sym.config.defaults.user_plugins = true;
            ctx.symposium(&["use", "--remove", "crate-d"]).await?;
            assert!(ctx.sym.config.plugins.auto_enable.is_empty());
            assert!(!registered().contains("d-server"), "{}", registered());
            Ok(())
        },
    )
    .await
    .unwrap();
}

// ── search ───────────────────────────────────────────────────────────

/// Search finds both a registry's standalone skills and its plugin entries,
/// tagged with the instance they came from.
#[tokio::test]
async fn search_finds_registry_content_tagged_by_origin() {
    with_fixture(TestMode::SimulationOnly, &["plugins0"], async |mut ctx| {
        let matches = symposium::search_command::find_matches(&ctx.sym, "SERDE-gui").await;
        assert!(
            matches.iter().any(|m| m.name == "serde-guidance"),
            "case-insensitive substring match: {matches:?}"
        );

        let matches = symposium::search_command::find_matches(&ctx.sym, "my-skill").await;
        assert!(
            matches
                .iter()
                .any(|m| m.origin == "user-plugins" && m.name == "my-skill"),
            "registry entry tagged with its instance name: {matches:?}"
        );

        let matches = symposium::search_command::find_matches(&ctx.sym, "MY-SKILL").await;
        assert!(
            matches
                .iter()
                .any(|m| m.origin == "user-plugins" && m.name == "my-skill"),
            "registry entries match case-insensitively: {matches:?}"
        );

        // A query nothing matches finds nothing (and does not fail).
        assert!(
            symposium::search_command::find_matches(&ctx.sym, "zzz-nothing")
                .await
                .is_empty()
        );

        ctx.symposium(&["search", "serde"]).await?;
        Ok(())
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn search_lists_a_registry_entry_once() {
    with_fixture(TestMode::SimulationOnly, &["plugins0"], async |ctx| {
        let entry = ctx.sym.config_dir().join("plugins/tokio-guidance");
        std::fs::create_dir_all(&entry)?;
        std::fs::write(
            entry.join("SKILL.md"),
            "---\nname: tokio-guidance\ndescription: Guidance for tokio\ndepends-on: tokio\n---\n",
        )?;
        let matches = symposium::search_command::find_matches(&ctx.sym, "tokio-guidance").await;
        let hits: Vec<_> = matches
            .iter()
            .filter(|m| m.origin == "user-plugins" && m.name == "tokio-guidance")
            .collect();
        assert_eq!(hits.len(), 1, "{matches:#?}");
        Ok(())
    })
    .await
    .unwrap();
}

/// The rendered report groups hits under their origin and carries the
/// per-hit detail.
#[tokio::test]
async fn search_renders_grouped_by_origin() {
    with_fixture(TestMode::SimulationOnly, &["plugins0"], async |ctx| {
        let events = with_report(async || {
            symposium::search_command::search(&ctx.sym, "serde")
                .await
                .unwrap();
        })
        .await;

        let kinds: Vec<&str> = events
            .iter()
            .filter_map(|e| e["kind"].as_str())
            .collect::<Vec<_>>();
        assert!(
            kinds.contains(&"search_origin") && kinds.contains(&"search_match"),
            "a group heading plus at least one hit: {events:?}"
        );

        // The bare skill is searched as the plugin it now is: matched by its
        // name, tagged with its registry origin. Plugins carry no per-skill
        // description in search (only a dormancy hint, and this one is active).
        let hit = events
            .iter()
            .find(|e| e["kind"] == "search_match")
            .expect("a search_match event");
        assert_eq!(hit["name"], "serde-guidance");
        assert_eq!(hit["origin"], "user-plugins");

        let events = with_report(async || {
            symposium::search_command::search(&ctx.sym, "zzz-nothing")
                .await
                .unwrap();
        })
        .await;
        assert_eq!(events.len(), 1, "just the nothing-found notice: {events:?}");
        assert_eq!(events[0]["kind"], "info");
        Ok(())
    })
    .await
    .unwrap();
}

/// `disable` is the last word, so `use` on a declined plugin is refused
/// rather than recorded. Recording it would report success and then install
/// nothing, since activation refuses the plugin too.
#[tokio::test]
async fn use_on_a_disabled_plugin_errors() {
    with_fixture(
        TestMode::SimulationOnly,
        &["auto-enable0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            symposium::discovery::apply_consent(
                &mut ctx.sym,
                &[],
                &[symposium::pm::PackageId::any_version("cargo", "crate-a")],
            )?;

            let err = ctx
                .symposium(&["use", "crate-a"])
                .await
                .expect_err("a disabled plugin cannot be enabled by name");
            assert!(
                err.to_string().contains("disabled in `[plugins] disable`"),
                "{err}"
            );
            let config = read_config(&ctx);
            assert!(!config.contains("use = "), "nothing recorded: {config}");
            Ok(())
        },
    )
    .await
    .unwrap();
}

// ── status ───────────────────────────────────────────────────────────

/// `status` reports an undecided dependency plugin as a candidate, then as
/// active with its `use` root once enabled — and names declined entries.
#[tokio::test]
async fn status_reports_candidate_then_used() {
    with_fixture(
        TestMode::SimulationOnly,
        &["auto-enable0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            let workspace_root = ctx.workspace_root.clone().unwrap();

            let deps = ctx.sym.workspace(&workspace_root);
            let entries = symposium::status_command::workspace_status(&ctx.sym, &deps).await?;
            let candidate = entries
                .iter()
                .find(|e| e.name == "crate-a")
                .expect("crate-a discovered");
            assert_eq!(candidate.state, StatusState::Candidate);
            assert!(candidate.root.contains("awaiting consent"), "{candidate:?}");

            ctx.symposium(&["use", "crate-a"]).await?;
            symposium::discovery::apply_consent(
                &mut ctx.sym,
                &[],
                &[symposium::pm::PackageId::any_version(
                    "cargo",
                    "noisy-crate",
                )],
            )?;

            let deps = ctx.sym.workspace(&workspace_root);
            let entries = symposium::status_command::workspace_status(&ctx.sym, &deps).await?;
            let used = entries
                .iter()
                .find(|e| e.name == "crate-a")
                .expect("crate-a present");
            assert_eq!(used.state, StatusState::Active);
            assert_eq!(used.root, "`[plugins] use`");
            assert_eq!(used.version.as_deref(), Some("0.1.0"));

            let declined = entries
                .iter()
                .find(|e| e.name == "noisy-crate")
                .expect("declined entry present");
            assert_eq!(declined.state, StatusState::Declined);

            // CLI wiring, and the rendered report.
            let events = with_report(async || {
                symposium::status_command::status(&ctx.sym, &workspace_root)
                    .await
                    .unwrap();
            })
            .await;
            assert!(
                events
                    .iter()
                    .any(|e| e["kind"] == "plugin_status" && e["state"] == "active"),
                "{events:?}"
            );
            ctx.symposium(&["status"]).await?;
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn status_reports_a_chained_dependency_as_active_through_its_plugin() {
    with_fixture(
        TestMode::SimulationOnly,
        &["chained-dependency0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            let workspace_root = ctx.workspace_root.clone().unwrap();

            let deps = ctx.sym.workspace(&workspace_root);
            let entries = symposium::status_command::workspace_status(&ctx.sym, &deps).await?;
            let chained = entries
                .iter()
                .find(|e| e.name == "crate-a")
                .expect("crate-a listed");
            assert_eq!(chained.state, StatusState::Active);
            assert_eq!(chained.root, "chained by `a-recs`");
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// Granting consent does not satisfy a plugin's dependency predicates.
/// Status must agree with sync even when the dependency offers a plugin.
#[tokio::test]
async fn status_reports_an_enabled_package_with_an_unmet_gate_as_dormant() {
    with_fixture(
        TestMode::SimulationOnly,
        &["auto-enable0"],
        async |mut ctx| {
            let root = ctx.workspace_root.clone().unwrap();
            std::fs::write(
                root.join("crate-a/Symposium.toml"),
                r#"depends-on = ["npm:crate-a"]"#,
            )?;
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            ctx.symposium(&["use", "crate-a"]).await?;
            assert!(find_installed_skills(&root.join(".claude/skills"), "a-guidance").is_empty());

            let ws = ctx.sym.workspace(&root);
            let entries = symposium::status_command::workspace_status(&ctx.sym, &ws).await?;
            let entry = entries.iter().find(|e| e.name == "crate-a").unwrap();
            assert_eq!(entry.state, StatusState::Dormant);
            assert_eq!(entry.root, "`[plugins] use`");
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// A registry plugin nothing gates is reported dormant until `use` names it.
#[tokio::test]
async fn status_reports_dormant_registry_plugin() {
    with_fixture(
        TestMode::SimulationOnly,
        &["dormant-plugin0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            let workspace_root = ctx.workspace_root.clone().unwrap();

            let deps = ctx.sym.workspace(&workspace_root);
            let entries = symposium::status_command::workspace_status(&ctx.sym, &deps).await?;
            let dormant = entries
                .iter()
                .find(|e| e.name == "gateless-plugin")
                .expect("gateless-plugin present");
            assert_eq!(dormant.state, StatusState::Dormant);
            assert!(dormant.root.contains("awaiting `symposium use`"));

            // And `search` finds it, tagged with the registry it came from
            // and flagged as needing `use`.
            let hit = symposium::search_command::find_matches(&ctx.sym, "gateless")
                .await
                .into_iter()
                .find(|m| m.name == "gateless-plugin")
                .expect("search finds the manifest plugin");
            assert_eq!(hit.origin, "user-plugins");
            assert!(
                hit.description
                    .as_deref()
                    .is_some_and(|d| d.contains("dormant")),
                "{hit:?}"
            );

            ctx.symposium(&["use", "gateless-plugin"]).await?;
            let deps = ctx.sym.workspace(&workspace_root);
            let entries = symposium::status_command::workspace_status(&ctx.sym, &deps).await?;
            let awake = entries
                .iter()
                .find(|e| e.name == "gateless-plugin")
                .expect("gateless-plugin present");
            assert_eq!(awake.state, StatusState::Active);
            assert_eq!(awake.root, "`[plugins] use`");
            Ok(())
        },
    )
    .await
    .unwrap();
}

// ── consent ──────────────────────────────────────────────────────────

/// The names of the dependency plugins awaiting consent.
async fn pending_names(
    sym: &symposium::config::Symposium,
    deps: &std::sync::Arc<symposium::pm::Workspace>,
) -> Vec<String> {
    symposium::discovery::pending_candidates(sym, deps)
        .await
        .into_iter()
        .map(|c| c.id.name)
        .collect()
}

/// The consent prompt must never block on stdin outside a terminal session.
///
/// The gate is [`Output::is_interactive`], not a bare TTY check: `cargo test`
/// inherits the developer's terminal, so a stdin-only check would make this
/// test hang on an interactive machine. Quiet and capturing outputs — the
/// ones hook dispatch and the library harness use — are never interactive.
#[tokio::test]
async fn consent_prompt_never_fires_non_interactively() {
    with_fixture(
        TestMode::SimulationOnly,
        &["auto-enable0"],
        async |mut ctx| {
            assert!(!Output::quiet().is_interactive());
            assert!(!Output::capturing().is_interactive());

            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            let workspace_root = ctx.workspace_root.clone().unwrap();

            // There *is* something to ask about — so nothing below is
            // vacuous.
            let deps = ctx.sym.workspace(&workspace_root);
            assert_eq!(pending_names(&ctx.sym, &deps).await, ["crate-a"]);

            // The prompt returns without reading stdin, recording nothing.
            let deps = ctx.sym.workspace(&workspace_root);
            let out = Output::quiet();
            symposium::discovery::prompt_for_consent(&mut ctx.sym, &deps, &out).await?;
            assert!(ctx.sym.config.plugins.auto_enable.is_empty());
            assert!(ctx.sym.config.plugins.disable.is_empty());

            // Nor does the `sync` command, whose harness output captures.
            ctx.symposium(&["sync"]).await?;
            let config = read_config(&ctx);
            assert!(!config.contains("auto-enable"), "{config}");
            assert!(!config.contains("disable"), "{config}");

            // Still undecided, and still not installed.
            let deps = ctx.sym.workspace(&workspace_root);
            assert_eq!(pending_names(&ctx.sym, &deps).await, ["crate-a"]);
            assert!(
                find_installed_skills(&workspace_root.join(".claude/skills"), "a-guidance")
                    .is_empty()
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// Recorded consent is durable in both directions: approval enables and the
/// candidate stops being offered; a decline is remembered too.
#[tokio::test]
async fn apply_consent_records_both_answers() {
    with_fixture(
        TestMode::SimulationOnly,
        &["auto-enable0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;
            let workspace_root = ctx.workspace_root.clone().unwrap();

            symposium::discovery::apply_consent(
                &mut ctx.sym,
                &[symposium::pm::PackageId::any_version("cargo", "crate-a")],
                &[],
            )?;
            assert!(read_config(&ctx).contains("auto-enable"));
            // Discovery supplies canonical identities; repeated consent is idempotent.
            symposium::discovery::apply_consent(
                &mut ctx.sym,
                &[PackageId::any_version("cargo", "crate-a")],
                &[],
            )?;
            assert_eq!(
                ctx.sym.config.plugins.auto_enable,
                [symposium::config::PluginRef::new("cargo", "crate-a")]
            );

            ctx.symposium(&["sync"]).await?;
            find_installed_skill(&workspace_root.join(".agents/skills"), "a-guidance");

            let deps = ctx.sym.workspace(&workspace_root);
            assert!(
                symposium::discovery::pending_candidates(&ctx.sym, &deps)
                    .await
                    .is_empty(),
                "a decided dependency is not offered again"
            );

            symposium::discovery::apply_consent(
                &mut ctx.sym,
                &[],
                &[symposium::pm::PackageId::any_version("cargo", "other-dep")],
            )?;
            assert!(read_config(&ctx).contains("disable"));
            Ok(())
        },
    )
    .await
    .unwrap();
}

async fn decide_crate_d(ctx: &mut TestContext, approve: bool) -> anyhow::Result<()> {
    let workspace_root = ctx.workspace_root.clone().unwrap();
    let deps = ctx.sym.workspace(&workspace_root);
    let candidate = symposium::discovery::discover_for(&ctx.sym, &deps)
        .await
        .candidates
        .into_iter()
        .find(|c| c.id.name == "crate-d")
        .expect("crate-d is pending approval");
    let (approved, declined) = if approve {
        (vec![candidate.id], vec![])
    } else {
        (vec![], vec![candidate.id])
    };
    symposium::discovery::apply_consent(&mut ctx.sym, &approved, &declined)
}

async fn crate_d_is_offered(ctx: &mut TestContext) -> anyhow::Result<(bool, bool)> {
    let workspace_root = ctx.workspace_root.clone().unwrap();
    let deps = ctx.sym.workspace(&workspace_root);
    let pending = symposium::discovery::pending_candidates(&ctx.sym, &deps).await;
    let session = ctx
        .prompt_or_hook(
            "hello",
            &[HookStep::session_start()],
            symposium::hook_schema::HookAgent::Claude,
        )
        .await?;
    Ok((
        pending.iter().any(|c| c.name() == "crate-d"),
        session.has_context_containing("crate-d"),
    ))
}

async fn active_crate_d_facets(ctx: &mut TestContext) -> anyhow::Result<Vec<&'static str>> {
    let workspace_root = ctx.workspace_root.clone().unwrap();
    let mut active = Vec::new();
    if workspace_root
        .join(".claude/skills/crate-d/skills/d-guidance/SKILL.md")
        .is_file()
    {
        active.push("skill");
    }
    let mcp = std::fs::read_to_string(workspace_root.join(".mcp.json")).unwrap_or_default();
    if mcp.contains("d-server") {
        active.push("mcp server");
    }
    let hook = ctx
        .prompt_or_hook(
            "ignored",
            &[HookStep::PreToolUse {
                tool_name: "Task".to_string(),
                tool_input: serde_json::json!({}),
            }],
            symposium::hook_schema::HookAgent::Claude,
        )
        .await?;
    if hook.has_context_containing("d-hook-output") {
        active.push("hook");
    }
    if ctx
        .symposium(&["d-tool", "--version"])
        .await
        .is_ok_and(|out| out.contains("rustc"))
    {
        active.push("subcommand");
    }
    Ok(active)
}

async fn crate_d_status(ctx: &TestContext) -> anyhow::Result<StatusState> {
    let workspace_root = ctx.workspace_root.clone().unwrap();
    let deps = ctx.sym.workspace(&workspace_root);
    let entries = symposium::status_command::workspace_status(&ctx.sym, &deps).await?;
    Ok(entries
        .into_iter()
        .find(|e| e.name == "crate-d")
        .expect("crate-d listed")
        .state)
}

#[tokio::test(flavor = "multi_thread")]
async fn declined_dependency_plugin_stays_inactive() {
    with_fixture(
        TestMode::SimulationOnly,
        &["consent-facets0"],
        async |mut ctx| {
            ctx.sym.config.auto_update = symposium::config::AutoUpdate::Off;
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            assert_eq!(crate_d_is_offered(&mut ctx).await?, (true, true));

            decide_crate_d(&mut ctx, false).await?;
            assert_eq!(
                ctx.sym.config.plugins.disable,
                [symposium::config::PluginRef::new("cargo", "crate-d")]
            );
            ctx.sym.config.plugins.auto_enable = vec!["*".into()];
            ctx.symposium(&["sync"]).await?;

            assert_eq!(active_crate_d_facets(&mut ctx).await?, Vec::<&str>::new());
            assert_eq!(crate_d_status(&ctx).await?, StatusState::Declined);
            assert_eq!(crate_d_is_offered(&mut ctx).await?, (false, false));
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn approved_dependency_plugin_activates() {
    with_fixture(
        TestMode::SimulationOnly,
        &["consent-facets0"],
        async |mut ctx| {
            ctx.sym.config.auto_update = symposium::config::AutoUpdate::Off;
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            assert_eq!(crate_d_is_offered(&mut ctx).await?, (true, true));

            decide_crate_d(&mut ctx, true).await?;
            ctx.symposium(&["sync"]).await?;

            assert_eq!(
                active_crate_d_facets(&mut ctx).await?,
                ["skill", "mcp server", "hook", "subcommand"]
            );
            assert_eq!(crate_d_status(&ctx).await?, StatusState::Active);
            assert_eq!(crate_d_is_offered(&mut ctx).await?, (false, false));
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn sync_without_a_terminal_names_the_dependency_plugins_awaiting_consent() {
    with_fixture(
        TestMode::SimulationOnly,
        &["consent-facets0"],
        async |mut ctx| {
            ctx.sym.config.auto_update = symposium::config::AutoUpdate::Off;
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            let hint = "dependency plugins awaiting the user's consent: `cargo:crate-d` (1 skill group, \
                        1 hook, 1 MCP server, 1 subcommand). They stay off until the user runs \
                        `symposium sync` in a terminal, which asks about each one, or \
                        `symposium use <name> --pm <pm>`.";

            let reported = with_report(async || {
                ctx.symposium(&["sync"]).await.unwrap();
            })
            .await;
            let messages: Vec<&str> = reported
                .iter()
                .filter_map(|event| event["message"].as_str())
                .collect();
            assert!(messages.contains(&hint), "{messages:#?}");
            assert!(ctx.sym.config.plugins.auto_enable.is_empty());
            assert!(ctx.sym.config.plugins.disable.is_empty());

            decide_crate_d(&mut ctx, true).await?;
            let reported = with_report(async || {
                ctx.symposium(&["sync"]).await.unwrap();
            })
            .await;
            assert!(
                !reported.iter().any(|event| event["message"]
                    .as_str()
                    .is_some_and(|message| message.contains("dependency plugins awaiting"))),
                "{reported:#?}"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn explicit_sync_in_a_terminal_asks_about_a_dependency_added_by_hand() {
    with_fixture(
        TestMode::SimulationOnly,
        &["consent-facets0"],
        async |mut ctx| {
            ctx.sym.config.auto_update = symposium::config::AutoUpdate::Off;
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            let workspace_root = ctx.workspace_root.clone().unwrap();
            let manifest_path = workspace_root.join("Cargo.toml");
            let manifest = std::fs::read_to_string(&manifest_path)?;
            std::fs::write(
                &manifest_path,
                manifest.replace("crate-d = { path = \"crate-d\" }\n", ""),
            )?;
            ctx.symposium(&["sync"]).await?;
            std::fs::write(&manifest_path, &manifest)?;

            let skill = workspace_root.join(".claude/skills/crate-d/skills/d-guidance/SKILL.md");
            let mcp_servers = workspace_root.join(".mcp.json");
            let piped = symposium_sync(&ctx).output()?;
            let printed = String::from_utf8_lossy(&piped.stdout);
            let errors = String::from_utf8_lossy(&piped.stderr);
            assert!(piped.status.success(), "{printed}{errors}");
            assert!(
                printed.contains("dependency plugins awaiting the user's consent: `cargo:crate-d`"),
                "{printed}{errors}"
            );
            let config = read_config(&ctx);
            assert!(!config.contains("auto-enable"), "{config}");
            assert!(!config.contains("disable"), "{config}");
            assert!(!skill.exists());
            let mcp = std::fs::read_to_string(&mcp_servers).unwrap_or_default();
            assert!(!mcp.contains("d-server"), "{mcp}");

            let mut terminal = terminal::Terminal::spawn(symposium_sync(&ctx));
            terminal.wait_for("don't ask again");
            let menu = terminal.screen();
            assert!(
                menu.contains(
                    "Dependency `cargo:crate-d` provides 1 skill group, 1 hook, 1 MCP server, \
                     1 subcommand. Enable it?:"
                ),
                "{menu}"
            );
            assert!(menu.contains("> Ask me later"), "{menu}");
            assert!(menu.contains("  Enable"), "{menu}");
            terminal.press("j\r");
            let transcript = terminal.finish();
            assert!(transcript.contains("> Enable"), "{transcript}");
            assert!(transcript.contains("Enable it?: Enable"), "{transcript}");
            assert!(
                transcript.contains("enabled dependency plugins: cargo:crate-d"),
                "{transcript}"
            );

            ctx.sym = symposium::config::Symposium::from_dir(ctx.sym.config_dir());
            assert_eq!(
                ctx.sym.config.plugins.auto_enable,
                [symposium::config::PluginRef::new("cargo", "crate-d")]
            );
            assert!(ctx.sym.config.plugins.disable.is_empty());
            assert!(skill.is_file());
            let mcp = std::fs::read_to_string(&mcp_servers)?;
            assert!(mcp.contains("d-server"), "{mcp}");
            assert_eq!(crate_d_status(&ctx).await?, StatusState::Active);
            let deps = ctx.sym.workspace(&workspace_root);
            assert!(pending_names(&ctx.sym, &deps).await.is_empty());
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[cfg(unix)]
fn symposium_sync(ctx: &TestContext) -> std::process::Command {
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_symposium"));
    command
        .arg("sync")
        .current_dir(ctx.workspace_root.as_ref().unwrap())
        .env("HOME", ctx.sym.home_dir())
        .env("SYMPOSIUM_HOME", ctx.sym.config_dir());
    for var in [
        "CLAUDE_CONFIG_DIR",
        "CODEX_HOME",
        "COPILOT_HOME",
        "GOOSE_PATH_ROOT",
        "XDG_CONFIG_HOME",
        "XDG_CACHE_HOME",
        "XDG_STATE_HOME",
        "SYMPOSIUM_CARGO",
    ] {
        command.env_remove(var);
    }
    command
}

/// Non-interactively, pending candidates surface as `SessionStart` context
/// rather than a prompt — and the agent is told not to act on them itself.
#[tokio::test]
async fn session_start_hints_pending_candidates() {
    with_fixture(
        TestMode::SimulationOnly,
        &["auto-enable0"],
        async |mut ctx| {
            ctx.sym.config.auto_update = symposium::config::AutoUpdate::Off;
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;

            let result = ctx
                .prompt_or_hook(
                    "hello",
                    &[HookStep::session_start()],
                    symposium::hook_schema::HookAgent::Claude,
                )
                .await?;

            let context = result
                .hooks
                .iter()
                .filter_map(|h| {
                    h.output
                        .get("additionalContext")
                        .and_then(|v| v.as_str())
                        .or_else(|| {
                            h.output
                                .get("hookSpecificOutput")
                                .and_then(|o| o.get("additionalContext"))
                                .and_then(|v| v.as_str())
                        })
                })
                .next()
                .expect("session-start should produce additionalContext");

            // No audits list is read here, so the candidate is named with no
            // audit answer at all.
            assert!(
                context.contains(
                    "not enabled yet: cargo:crate-a. They stay off until the user consents. Tell"
                ),
                "{context}"
            );
            assert!(context.contains("symposium use"), "{context}");
            assert!(context.contains("Do not enable them yourself"), "{context}");
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// A plugin named by both `use` and `disable` is reported declined, matching
/// what activation does with it. The two must agree, or `status` says a
/// plugin is active while it never runs.
#[tokio::test]
async fn status_reports_a_used_but_disabled_plugin_as_declined() {
    with_fixture(
        TestMode::SimulationOnly,
        &["auto-enable0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            let workspace_root = ctx.workspace_root.clone().unwrap();

            ctx.symposium(&["use", "crate-a"]).await?;
            // Straight into the config: `use` itself now refuses this pairing,
            // but a hand-edited config can still hold both.
            symposium::discovery::apply_consent(
                &mut ctx.sym,
                &[],
                &[symposium::pm::PackageId::any_version("cargo", "crate-a")],
            )?;

            let deps = ctx.sym.workspace(&workspace_root);
            let entries = symposium::status_command::workspace_status(&ctx.sym, &deps).await?;
            let entry = entries
                .iter()
                .find(|e| e.name == "crate-a")
                .expect("crate-a present");
            assert_eq!(entry.state, StatusState::Declined);
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn status_lists_each_declined_name_once() {
    with_fixture(
        TestMode::SimulationOnly,
        &["auto-enable0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            let workspace_root = ctx.workspace_root.clone().unwrap();
            ctx.sym.config.plugins.disable = ["crate_a", "*", "never-seen", "never_seen"]
                .map(symposium::config::PluginRef::from)
                .to_vec();

            let deps = ctx.sym.workspace(&workspace_root);
            let entries = symposium::status_command::workspace_status(&ctx.sym, &deps).await?;
            let named = |name: &str| {
                entries
                    .iter()
                    .filter(|e| e.name.replace('_', "-") == name)
                    .collect::<Vec<_>>()
            };

            let crate_a = named("crate-a");
            assert_eq!(crate_a.len(), 1, "{entries:?}");
            assert_eq!(crate_a[0].state, StatusState::Declined);
            assert_eq!(crate_a[0].version.as_deref(), Some("0.1.0"));
            assert!(named("*").is_empty(), "{entries:?}");
            // No package manager has `never-seen`, so nothing says the two
            // spellings are one package.
            let never_seen = named("never-seen");
            assert_eq!(never_seen.len(), 2, "{entries:?}");
            assert!(never_seen.iter().all(|e| e.state == StatusState::Declined));
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn status_reports_a_pluginless_dependency_only_when_used() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plain-dep0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            let workspace_root = ctx.workspace_root.clone().unwrap();
            ctx.sym.config.plugins.auto_enable = vec!["*".into()];
            ctx.sym.config.defaults.user_plugins = true;
            std::fs::create_dir_all(ctx.sym.config_dir().join("plugins"))?;
            for pm in ["cargo", "missing-pm", "user-plugins"] {
                ctx.sym
                    .config
                    .plugins
                    .used
                    .push(symposium::config::UseEntry::global(
                        symposium::config::PluginRef::new(pm, format!("unavailable-{pm}")),
                    ));
            }

            let deps = ctx.sym.workspace(&workspace_root);
            let entries = symposium::status_command::workspace_status(&ctx.sym, &deps).await?;
            assert!(
                !entries.iter().any(|e| e.name == "plain-dep"),
                "{entries:?}"
            );
            let crate_a = entries
                .iter()
                .find(|e| e.name == "crate-a")
                .expect("crate-a present");
            assert_eq!(crate_a.state, StatusState::Active);
            assert_eq!(crate_a.root, "`[plugins] auto-enable`");
            // A configured grant alone does not show that a package was
            // available to the agent, even when the grant names a PM.
            for name in [
                "unavailable-cargo",
                "unavailable-missing-pm",
                "unavailable-user-plugins",
            ] {
                assert!(
                    entries
                        .iter()
                        .any(|e| e.name == name && e.state == StatusState::Dormant),
                    "{entries:?}"
                );
            }
            ctx.sym.config.plugins.auto_enable.clear();
            ctx.symposium(&["use", "plain-dep"]).await?;
            let deps = ctx.sym.workspace(&workspace_root);
            let entries = symposium::status_command::workspace_status(&ctx.sym, &deps).await?;
            let plain = entries
                .iter()
                .find(|e| e.name == "plain-dep")
                .expect("plain-dep present once used");
            assert_eq!(plain.state, StatusState::Dormant);
            assert!(!plain.root.contains("not a dependency"), "{plain:?}");
            Ok(())
        },
    )
    .await
    .unwrap();
}

// A registry plugin wins name resolution over a same-named dependency.
// Choosing it must not also grant consent to the dependency's embedded plugin.

#[tokio::test]
async fn choosing_registry_plugin_does_not_enable_same_named_dependency() {
    with_fixture(TestMode::SimulationOnly, &["auto-enable0"], async |mut ctx| {
        ctx.symposium(&["init", "--add-agent", "claude"]).await?;
        ctx.sym.config.defaults.user_plugins = true;
        let plugin_dir = ctx.sym.config_dir().join("plugins/registry-choice");
        std::fs::create_dir_all(&plugin_dir)?;
        std::fs::write(plugin_dir.join("Symposium.toml"), "name = \"crate-a\"\n")?;
        let registry = symposium::plugins::load_registry(&ctx.sym).await;
        assert!(registry.plugins.iter().any(|plugin|
            plugin.manifest.name == "crate-a" && plugin.manifest.requires_use));
        ctx.symposium(&["use", "crate-a"]).await?;
        let skills = ctx.workspace_root.as_ref().unwrap().join(".claude/skills");
        let installed = find_installed_skills(&skills, "a-guidance");
        assert!(installed.is_empty(),
            "enabling the registry plugin also installed the unconsented dependency: {installed:?}");
        Ok(())
    }).await.unwrap();
}

#[cfg(unix)]
mod terminal {
    use std::io::{ErrorKind, Read, Write};
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::process::{Child, Command, Stdio};
    use std::sync::{Arc, Mutex};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    pub struct Terminal {
        child: Child,
        keyboard: std::fs::File,
        screen: Arc<Mutex<Vec<u8>>>,
        reader: JoinHandle<()>,
        deadline: Instant,
    }

    impl Terminal {
        pub fn spawn(mut command: Command) -> Terminal {
            let (mut master, mut slave) = (0, 0);
            let mut size = libc::winsize {
                ws_row: 50,
                ws_col: 500,
                ws_xpixel: 0,
                ws_ypixel: 0,
            };
            let opened = unsafe {
                libc::openpty(
                    &mut master,
                    &mut slave,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut size,
                )
            };
            assert_eq!(opened, 0, "openpty: {}", std::io::Error::last_os_error());
            let (master, slave) =
                unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
            for fd in [&master, &slave] {
                let set = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) };
                assert_eq!(set, 0, "fcntl: {}", std::io::Error::last_os_error());
            }
            command
                .stdin(Stdio::from(slave.try_clone().unwrap()))
                .stdout(Stdio::from(slave.try_clone().unwrap()))
                .stderr(Stdio::from(slave));
            let child = command.spawn().unwrap();
            drop(command);

            let keyboard = std::fs::File::from(master.try_clone().unwrap());
            let mut display = std::fs::File::from(master);
            let screen = Arc::new(Mutex::new(Vec::new()));
            let shown = screen.clone();
            let reader = thread::spawn(move || {
                let mut buf = [0; 4096];
                loop {
                    match display.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => shown.lock().unwrap().extend_from_slice(&buf[..n]),
                        Err(e) if e.kind() == ErrorKind::Interrupted => {}
                        Err(e) => {
                            if e.raw_os_error() != Some(libc::EIO) {
                                let failure = format!("\n[reading the terminal failed: {e}]");
                                shown.lock().unwrap().extend_from_slice(failure.as_bytes());
                            }
                            break;
                        }
                    }
                }
            });
            Terminal {
                child,
                keyboard,
                screen,
                reader,
                deadline: Instant::now() + Duration::from_secs(60),
            }
        }

        pub fn screen(&self) -> String {
            String::from_utf8_lossy(&self.screen.lock().unwrap()).into_owned()
        }

        pub fn wait_for(&mut self, text: &str) {
            self.poll(text, |t| t.screen().contains(text) || t.exited());
            if !self.screen().contains(text) {
                self.poll("the terminal to close", |t| t.reader.is_finished());
                assert!(
                    self.screen().contains(text),
                    "exited without showing {text:?}:\n{}",
                    self.screen()
                );
            }
        }

        pub fn press(&mut self, keys: &str) {
            self.keyboard.write_all(keys.as_bytes()).unwrap();
        }

        pub fn finish(mut self) -> String {
            self.poll("exit", Self::exited);
            self.poll("the terminal to close", |t| t.reader.is_finished());
            let status = self.child.wait().unwrap();
            assert!(status.success(), "exited with {status}:\n{}", self.screen());
            self.screen()
        }

        fn exited(&mut self) -> bool {
            self.child.try_wait().unwrap().is_some()
        }

        fn poll(&mut self, what: &str, mut ready: impl FnMut(&mut Self) -> bool) {
            while !ready(self) {
                assert!(
                    Instant::now() < self.deadline,
                    "timed out waiting for {what}:\n{}",
                    self.screen()
                );
                thread::sleep(Duration::from_millis(20));
            }
        }
    }

    impl Drop for Terminal {
        fn drop(&mut self) {
            if !matches!(self.child.try_wait(), Ok(Some(_))) {
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
        }
    }
}

/// A recommendation is named after the crate it advises. Consenting to the
/// crate's own plugin still loads it beside the recommendation: the two share a
/// name, not an identity.
#[tokio::test]
async fn a_consented_crate_loads_beside_a_recommendation_of_the_same_name() {
    with_fixture(
        TestMode::SimulationOnly,
        &["auto-enable0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            ctx.sym.config.defaults.user_plugins = true;
            let advice = ctx.sym.config_dir().join("plugins/crate-a");
            std::fs::create_dir_all(advice.join("skills/crate-a-advice"))?;
            std::fs::write(
                advice.join("Symposium.toml"),
                "name = \"crate-a\"\ndepends-on = [\"crate-a\"]\n\n[[skills]]\nsource.path = \"skills\"\n",
            )?;
            std::fs::write(
                advice.join("skills/crate-a-advice/SKILL.md"),
                "---\nname: crate-a-advice\ndescription: A recommendation about crate-a\n---\nAdvice.\n",
            )?;
            let skills_dir = ctx.workspace_root.clone().unwrap().join(".claude/skills");

            ctx.symposium(&["sync"]).await?;
            find_installed_skill(&skills_dir, "crate-a-advice");
            assert!(find_installed_skills(&skills_dir, "a-guidance").is_empty());

            symposium::discovery::apply_consent(
                &mut ctx.sym,
                &[symposium::pm::PackageId::any_version("cargo", "crate-a")],
                &[],
            )?;
            ctx.symposium(&["sync"]).await?;
            find_installed_skill(&skills_dir, "crate-a-advice");
            find_installed_skill(&skills_dir, "a-guidance");
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// A name that no package manager offers is rejected before anything is
/// recorded, and `--pm` narrows to one that does not offer it either.
#[tokio::test]
async fn use_with_an_unknown_pm_errors() {
    with_fixture(
        TestMode::SimulationOnly,
        &["auto-enable0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            let err = ctx
                .symposium(&["use", "crate-a", "--pm", "npm"])
                .await
                .expect_err("no npm package manager is configured");
            assert!(
                err.to_string().contains("no package manager `npm`"),
                "{err}"
            );
            assert!(!read_config(&ctx).contains("crate-a"), "nothing recorded");
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// `disable` turns off a registry plugin too: a trusted source is what lets a
/// plugin activate without being asked about, not a claim the user cannot
/// change their mind.
#[tokio::test]
async fn disable_turns_off_a_registry_plugin() {
    with_fixture(
        TestMode::SimulationOnly,
        &["auto-enable0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            ctx.sym.config.defaults.user_plugins = true;
            let advice = ctx.sym.config_dir().join("plugins/advice");
            std::fs::create_dir_all(advice.join("skills/advice"))?;
            std::fs::write(
                advice.join("Symposium.toml"),
                "name = \"advice\"\ndepends-on = [\"*\"]\n\n[[skills]]\nsource.path = \"skills\"\n",
            )?;
            std::fs::write(
                advice.join("skills/advice/SKILL.md"),
                "---\nname: advice\ndescription: Advice\n---\nAdvice.\n",
            )?;
            let skills_dir = ctx.workspace_root.clone().unwrap().join(".claude/skills");
            ctx.symposium(&["sync"]).await?;
            find_installed_skill(&skills_dir, "advice");

            ctx.sym
                .config
                .plugins
                .disable
                .push(symposium::config::PluginRef::new("user-plugins", "advice"));
            ctx.symposium(&["sync"]).await?;
            assert!(find_installed_skills(&skills_dir, "advice").is_empty());
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn disable_turns_off_a_crate_reached_through_a_chain() {
    with_fixture(
        TestMode::SimulationOnly,
        &["crate-facets0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            let mcp = ctx.workspace_root.clone().unwrap().join(".mcp.json");
            let registered = || {
                std::fs::read_to_string(&mcp)
                    .unwrap_or_default()
                    .contains("facet-server")
            };
            ctx.symposium(&["sync"]).await?;
            assert!(registered(), "chained crate before disable");

            ctx.sym.config.plugins.disable = vec![symposium::config::PluginRef::bare("crate-f")];
            ctx.symposium(&["sync"]).await?;
            assert!(!registered(), "chained crate after disable");
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn disable_naming_an_unknown_pm_does_not_leave_the_plugin_on() {
    with_fixture(
        TestMode::SimulationOnly,
        &["auto-enable0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            ctx.sym.config.defaults.user_plugins = true;
            let advice = ctx.sym.config_dir().join("plugins/advice");
            std::fs::create_dir_all(advice.join("skills/advice"))?;
            std::fs::write(
                advice.join("Symposium.toml"),
                "name = \"advice\"\ndepends-on = [\"*\"]\n\n[[skills]]\nsource.path = \"skills\"\n",
            )?;
            std::fs::write(
                advice.join("skills/advice/SKILL.md"),
                "---\nname: advice\ndescription: Advice\n---\nAdvice.\n",
            )?;
            let skills_dir = ctx.workspace_root.clone().unwrap().join(".claude/skills");
            ctx.symposium(&["sync"]).await?;
            find_installed_skill(&skills_dir, "advice");

            ctx.sym
                .config
                .plugins
                .disable
                .push(symposium::config::PluginRef::new("user-plugin", "advice"));
            ctx.sym.save_config()?;
            ctx.sym = symposium::config::Symposium::from_dir(ctx.sym.config_dir());

            let ws = ctx.sym.workspace(ctx.workspace_root.as_ref().unwrap());
            symposium::status_command::workspace_status(&ctx.sym, &ws)
                .await
                .expect_err("status must reject an unknown disable PM before evaluating plugins");
            let error = ctx
                .symposium(&["sync"])
                .await
                .expect_err("unknown disable PM must be reported");
            assert!(
                error
                    .to_string()
                    .contains("unknown package manager or registry `user-plugin`"),
                "{error:#}"
            );

            Ok(())
        },
    )
    .await
    .unwrap();
}

/// An enabled user registry may be empty after removing the last trial.
/// Its disable entries must keep working when a plugin is added again.
#[tokio::test]
async fn an_empty_user_registry_is_a_valid_disable_target() {
    with_fixture(
        TestMode::SimulationOnly,
        &["auto-enable0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            ctx.sym.config.defaults.user_plugins = true;
            ctx.sym
                .config
                .plugins
                .disable
                .push(PluginRef::new("user-plugins", "advice"));
            assert!(!ctx.sym.config_dir().join("plugins").exists());
            ctx.symposium(&["sync"]).await?;
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// An approval outlives the workspace in which it was made. Either Cargo
/// spelling must revoke it without touching another PM's entry.
#[tokio::test]
async fn remove_matches_a_saved_approval_after_the_dependency_is_gone() {
    with_fixture(
        TestMode::SimulationOnly,
        &["auto-enable0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            let other = PluginRef::new("other", "widget-lib");
            ctx.sym.config.plugins.auto_enable =
                vec![PluginRef::new("cargo", "widget-lib"), other.clone()];
            ctx.symposium(&["use", "widget_lib", "--remove", "--global", "--pm", "cargo"])
                .await?;
            assert_eq!(ctx.sym.config.plugins.auto_enable, vec![other]);
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn use_remove_drops_an_exact_entry_while_its_pm_is_broken() {
    with_fixture(
        TestMode::SimulationOnly,
        &["auto-enable0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            add_pm_that_finds_everything(&mut ctx);
            ctx.symposium(&["use", "crate-a", "--global", "--pm", "other"])
                .await?;
            assert_eq!(used_names(&ctx), vec!["other:crate-a"]);

            let other = ctx
                .sym
                .config
                .package_managers
                .iter_mut()
                .find(|pm| pm.name == "other")
                .unwrap();
            other.command = "symposium-test-missing-pm".to_string();
            other.args.clear();

            ctx.symposium(&["use", "--remove", "crate-a", "--global", "--pm", "other"])
                .await?;
            assert!(used_names(&ctx).is_empty());
            Ok(())
        },
    )
    .await
    .unwrap();
}
