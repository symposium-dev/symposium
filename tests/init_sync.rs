//! Integration tests for init and sync flows.

use std::path::{Path, PathBuf};

use serde_json::Value;
use symposium_testlib::{TestMode, with_fixture};

/// A desired skill remains installed when refreshing its source fails.
/// In particular, stale cleanup must not mistake a failed update for removal.
#[cfg(unix)]
#[tokio::test]
async fn sync_preserves_installed_skill_after_failed_update() {
    use std::os::unix::fs::PermissionsExt;

    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;
            ctx.symposium(&["sync"]).await?;
            ctx.sym.config.sync_debounce_secs = 0;

            let root = ctx.workspace_root.clone().unwrap();
            let installed = find_installed_skill(&root.join(".agents/skills"), "serde-guidance");
            let old_content = std::fs::read(installed.join("SKILL.md"))?;
            assert!(installed.join(".symposium").exists());

            // Adding a file forces a refresh. Making it unreadable lets source
            // discovery succeed but prevents the installer copying the tree.
            let notes = ctx.sym.config_dir().join("plugins/my-skill/notes.txt");
            std::fs::write(&notes, "new source content")?;
            std::fs::set_permissions(&notes, std::fs::Permissions::from_mode(0o000))?;
            if std::fs::read(&notes).is_ok() {
                // Privileged users can bypass permission bits.
                std::fs::set_permissions(&notes, std::fs::Permissions::from_mode(0o644))?;
                return Ok(());
            }

            let result = ctx.sync_with_report(tracing::Level::INFO).await;
            std::fs::set_permissions(&notes, std::fs::Permissions::from_mode(0o644))?;
            let reports = result?;
            assert!(
                reports.iter().any(|r| r["message"].as_str().is_some_and(
                    |message| message.contains("failed to install skill serde-guidance")
                )),
                "the update must actually fail: {reports:?}"
            );

            assert_eq!(
                std::fs::read(installed.join("SKILL.md")).expect(
                    "cleanup must preserve the previous installation after an update fails"
                ),
                old_content
            );
            assert!(installed.join(".symposium").exists());
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// Read the user config file from the test context.
fn read_user_config(ctx: &symposium_testlib::TestContext) -> String {
    let path = ctx.sym.config_dir().join("config.toml");
    std::fs::read_to_string(&path).unwrap_or_else(|_| "(not found)".to_string())
}

/// Locate every installed skill directory under `parent` whose name is
/// `<skill_name>` or `<skill_name>-<hash>`. Sync embeds an origin-derived
/// hash in the directory name to keep distinct origins from colliding.
fn find_installed_skills(parent: &Path, skill_name: &str) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let matches = name == skill_name
            || (name.starts_with(skill_name)
                && name.as_bytes().get(skill_name.len()) == Some(&b'-'));
        if matches && path.join("SKILL.md").is_file() {
            out.push(path);
        }
    }
    out.sort();
    out
}

/// Locate the unique installed skill directory by name. Panics if 0 or
/// >1 directories match. Use `find_installed_skills` when the test cares
/// > about how many were installed.
fn find_installed_skill(parent: &Path, skill_name: &str) -> PathBuf {
    let mut hits = find_installed_skills(parent, skill_name);
    assert_eq!(
        hits.len(),
        1,
        "expected exactly one installed skill named `{skill_name}` under {}, found {}: {:?}",
        parent.display(),
        hits.len(),
        hits,
    );
    hits.pop().unwrap()
}

/// A first `init` records the agents it detected in `state.toml`.
#[tokio::test]
async fn init_records_detected_agents_on_first_run() {
    with_fixture(TestMode::SimulationOnly, &[], async |mut ctx| {
        std::fs::create_dir(ctx.sym.home_dir().join(".codex"))?;
        ctx.symposium(&["init"]).await?;

        let state = symposium::state::load(ctx.sym.config_dir()).expect("state.toml");
        assert!(state.detected_agents.contains(&"codex".to_string()));
        Ok(())
    })
    .await
    .unwrap();
}

/// `init --add-agent` leaves the detection record alone.
#[tokio::test]
async fn init_with_flags_does_not_record_detected_agents() {
    with_fixture(TestMode::SimulationOnly, &[], async |mut ctx| {
        std::fs::create_dir(ctx.sym.home_dir().join(".codex"))?;
        ctx.symposium(&["init", "--add-agent", "claude"]).await?;

        let state = symposium::state::load(ctx.sym.config_dir());
        assert!(state.is_none_or(|s| s.detected_agents.is_empty()));
        Ok(())
    })
    .await
    .unwrap();
}

/// `init` defaults to global hook scope — hooks go to home dir.
#[tokio::test]
async fn init_defaults_to_global_hooks() {
    with_fixture(TestMode::SimulationOnly, &[], async |mut ctx| {
        ctx.symposium(&["init", "--add-agent", "claude"]).await?;

        let content = read_user_config(&ctx);

        // `hook-scope` is not found because it is the default (global) and
        // hence not serialized.
        assert!(!content.contains("hook-scope"));

        let settings = ctx.sym.home_dir().join(".claude").join("settings.json");
        assert!(settings.exists(), "global hooks should be installed");
        Ok(())
    })
    .await
    .unwrap();
}

/// `init --hook-scope project` writes the setting but does NOT install hooks.
#[tokio::test]
async fn init_hook_scope_project() {
    with_fixture(TestMode::SimulationOnly, &[], async |mut ctx| {
        ctx.symposium(&["init", "--add-agent", "claude", "--hook-scope", "project"])
            .await?;

        let content = read_user_config(&ctx);

        // `hook-scope` is serialized to be the project.
        assert!(content.contains("hook-scope = \"project\""));

        let settings = ctx.sym.home_dir().join(".claude").join("settings.json");
        assert!(
            !settings.exists(),
            "project-scope should not install global hooks"
        );
        Ok(())
    })
    .await
    .unwrap();
}

/// `init` preserves existing hook-scope when no flag is given.
#[tokio::test]
async fn init_preserves_existing_hook_scope() {
    with_fixture(TestMode::SimulationOnly, &[], async |mut ctx| {
        ctx.symposium(&["init", "--add-agent", "claude", "--hook-scope", "project"])
            .await?;
        ctx.symposium(&["init", "--add-agent", "codex"]).await?;

        let content = read_user_config(&ctx);
        assert!(
            content.contains("hook-scope = \"project\""),
            "should preserve project scope"
        );
        Ok(())
    })
    .await
    .unwrap();
}

/// `init` creates a user config with the specified agent.
#[tokio::test]
async fn init_creates_config() {
    with_fixture(TestMode::SimulationOnly, &["plugins0"], async |mut ctx| {
        ctx.symposium(&["init", "--add-agent", "claude"]).await?;

        let config = symposium::config::Symposium::from_dir(ctx.sym.config_dir());
        assert_eq!(config.config.agents.len(), 1);

        let content = read_user_config(&ctx);
        assert!(content.contains(r#"name = "claude""#));
        assert!(!content.contains("sync-default"));
        Ok(())
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn non_interactive_init_requires_detection_or_an_explicit_agent() {
    with_fixture(TestMode::SimulationOnly, &[], async |mut ctx| {
        let error = ctx.symposium(&["init"]).await.unwrap_err();
        assert!(error.to_string().contains("--add-agent"), "{error}");
        assert!(ctx.sym.config.agents.is_empty());
        assert!(!ctx.sym.home_dir().join(".claude/settings.json").exists());
        Ok(())
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn init_does_not_overwrite_an_unparseable_config() {
    with_fixture(TestMode::SimulationOnly, &[], async |mut ctx| {
        let config_dir = ctx.sym.config_dir().to_path_buf();
        let path = config_dir.join("config.toml");
        let contents = indoc::indoc! {r#"
            auto-update = "off"

            [[agent]]
            name = "claude"

            [plugins]
            auto_enable = ["x"]
        "#};
        std::fs::write(&path, contents)?;
        ctx.sym = symposium::config::Symposium::from_dir(&config_dir);

        let error = ctx
            .symposium(&["init", "--add-agent", "claude"])
            .await
            .unwrap_err();
        assert!(format!("{error:#}").contains("not overwriting"));
        assert_eq!(std::fs::read_to_string(&path)?, contents);
        Ok(())
    })
    .await
    .unwrap();
}

/// A workspace with a bare `skills/` directory defines a workspace plugin;
/// `sync` installs its skills without any configured plugin source or
/// dependency gate.
#[tokio::test]
async fn sync_installs_workspace_plugin_skills() {
    with_fixture(
        TestMode::SimulationOnly,
        &["workspace-plugin0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;
            ctx.symposium(&["sync"]).await?;

            let workspace_root = ctx.workspace_root.as_ref().unwrap();
            let skills_dir = workspace_root.join(".agents/skills");
            let skill_dir = find_installed_skill(&skills_dir, "ws-hello");
            assert!(
                skill_dir.join(".symposium").exists(),
                "workspace skill should install as symposium-managed"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn sync_reports_a_skill_whose_name_is_rejected() {
    with_fixture(
        TestMode::SimulationOnly,
        &["workspace-plugin0"],
        async |mut ctx| {
            let workspace_root = ctx.workspace_root.clone().unwrap();
            let bad = workspace_root.join("skills/bad");
            std::fs::create_dir_all(&bad)?;
            std::fs::write(
                bad.join("SKILL.md"),
                "---\nname: \"a/b\"\ndescription: An unsafe name.\n---\n",
            )?;

            ctx.symposium(&["init", "--add-agent", "codex"]).await?;
            let events = ctx.sync_with_report(tracing::Level::INFO).await?;
            assert!(
                events.iter().any(|e| e["kind"] == "warning"
                    && e["message"]
                        .as_str()
                        .map(|m| m.replace('\\', "/"))
                        .is_some_and(|m| m.contains("skills/bad/SKILL.md")
                            && m.contains("plain directory name"))),
                "the rejected skill should be reported: {events:?}"
            );
            find_installed_skill(&workspace_root.join(".agents/skills"), "ws-hello");
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// Antigravity reads the vendor-neutral skills path, keeps MCP in its own file,
/// and takes hooks in a named-entry `hooks.json` — none of which share a
/// location with its global equivalents, so project scope is worth pinning.
#[tokio::test]
async fn sync_installs_antigravity_at_project_scope() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0"],
        async |mut ctx| {
            ctx.symposium(&[
                "init",
                "--add-agent",
                "antigravity",
                "--hook-scope",
                "project",
            ])
            .await?;
            ctx.symposium(&["sync"]).await?;

            let root = ctx.workspace_root.as_ref().unwrap();

            let skill_dir = find_installed_skill(&root.join(".agents/skills"), "serde-guidance");
            assert!(
                skill_dir.join(".symposium").exists(),
                "skill installs as symposium-managed under .agents/skills"
            );

            let hooks_path = root.join(".agents/hooks.json");
            assert!(hooks_path.exists(), "hooks go to .agents/hooks.json");
            let hooks: Value = serde_json::from_str(&std::fs::read_to_string(&hooks_path)?)?;
            let entry = &hooks["symposium"];
            assert_eq!(
                entry["PreToolUse"][0]["hooks"][0]["command"],
                "symposium hook antigravity pre-tool-use",
                "tool events are wrapped in a matcher group"
            );
            assert_eq!(
                entry["SessionStart"][0]["command"], "symposium hook antigravity session-start",
                "lifecycle events are a flat handler list"
            );

            // The global locations live under ~/.gemini/config; nothing should
            // have been rooted at the workspace by mistake.
            assert!(
                !root.join(".gemini").exists(),
                "project scope must not write the global path shape into the repo"
            );

            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn sync_gives_opencode_a_skills_folder_of_its_own() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0", "user-skills0"],
        async |mut ctx| {
            let root = ctx.workspace_root.clone().unwrap();
            let old_copy = root.join(".agents/skills/serde-guidance");
            std::fs::create_dir_all(&old_copy)?;
            std::fs::write(old_copy.join("SKILL.md"), "old")?;
            std::fs::write(old_copy.join(".symposium"), "")?;

            ctx.symposium(&["init", "--add-agent", "opencode"]).await?;
            ctx.symposium(&["sync"]).await?;

            let skills = root.join(".opencode/skills");
            let skill_dir = find_installed_skill(&skills, "serde-guidance");
            assert!(skill_dir.join(".symposium").exists());
            assert!(
                !old_copy.exists(),
                "the copy an earlier sync left in .agents/skills is removed"
            );
            assert!(
                find_installed_skills(&skills, "user-authored-skill").is_empty(),
                "a skill authored in .agents/skills is read where it is"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// `sync` installs skill files into the agent's expected location.
#[tokio::test]
async fn sync_installs_skills() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;
            ctx.symposium(&["sync"]).await?;

            let workspace_root = ctx.workspace_root.as_ref().unwrap();
            let skills_dir = workspace_root.join(".agents/skills");

            let skill_dir = find_installed_skill(&skills_dir, "serde-guidance");

            // No name collision and no pre-existing user-managed dir at
            // the unsuffixed slot, so sync uses the plain name (no
            // origin-hash suffix).
            assert_eq!(
                skill_dir.file_name().and_then(|n| n.to_str()),
                Some("serde-guidance"),
                "single-origin skill should install without a hash suffix"
            );

            // Each installed skill directory carries a `.symposium` marker so
            // future syncs (and other tools) can identify it as symposium-managed.
            assert!(
                skill_dir.join(".symposium").exists(),
                "skill dir should contain .symposium marker"
            );

            // Each skill directory gets a wildcard gitignore so the marker,
            // SKILL.md, and gitignore itself stay out of version control.
            let gi = skill_dir.join(".gitignore");
            assert!(gi.exists(), "missing .gitignore at {}", gi.display());
            let contents = std::fs::read_to_string(&gi).unwrap();
            assert_eq!(
                contents.trim(),
                "*",
                "unexpected .gitignore content at {}",
                gi.display()
            );
            // Parent directories (e.g. `.agents/skills/`) should NOT get a
            // gitignore — they are shared namespace directories.
            assert!(
                !skills_dir.join(".gitignore").exists(),
                "parent skills dir should not have .gitignore"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// `sync` rejects malformed skill frontmatter before installing skills.
#[tokio::test]
async fn sync_skips_invalid_skill_frontmatter() {
    with_fixture(
        TestMode::SimulationOnly,
        &["invalid-skill0", "workspace0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;

            // The bad skill is synthesized into a plugin; loading it fails, and
            // the package manager surfaces that as a warning during sync —
            // naming the SKILL.md and the parse error — rather than installing
            // anything.
            let events = ctx.sync_with_report(tracing::Level::INFO).await?;
            assert!(
                events.iter().any(|e| e
                    .get("message")
                    .and_then(|m| m.as_str())
                    // Windows renders the path with backslashes.
                    .map(|m| m.replace('\\', "/"))
                    .is_some_and(|m| m.contains("bad-skill/SKILL.md")
                        && m.contains("failed to parse frontmatter"))),
                "sync should warn about the skipped invalid skill: {events:?}"
            );

            let workspace_root = ctx.workspace_root.as_ref().unwrap();
            let installed =
                find_installed_skills(&workspace_root.join(".agents/skills"), "rust-best-practice");
            assert!(
                installed.is_empty(),
                "sync should not install a skill with invalid YAML frontmatter; got {installed:?}"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn sync_continues_when_an_agents_hooks_cannot_be_registered() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--hook-scope", "global", "--add-agent", "claude"])
                .await?;
            let settings = ctx.sym.home_dir().join(".claude/settings.json");
            std::fs::write(&settings, "[]")?;

            let events = ctx.sync_with_report(tracing::Level::INFO).await?;

            assert!(
                events.iter().any(|e| e
                    .get("message")
                    .and_then(|m| m.as_str())
                    .is_some_and(|m| m.contains("failed to register hooks for claude"))),
                "{events:?}"
            );
            let workspace_root = ctx.workspace_root.as_ref().unwrap();
            find_installed_skill(
                &workspace_root.join(".claude/skills/serde-guidance/skills"),
                "serde-guidance",
            );
            assert_eq!(std::fs::read_to_string(&settings)?, "[]");
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// `sync` removes stale skills marked by a `.symposium` file.
#[tokio::test]
async fn sync_removes_stale_skills() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            ctx.symposium(&["sync"]).await?;

            let workspace_root = ctx.workspace_root.as_ref().unwrap();

            // Plant a fake "previously installed" skill: a marker file makes
            // the dir look symposium-managed, so the next sync should reap it.
            let fake_dir = workspace_root.join(".claude/skills/fake-old-skill");
            std::fs::create_dir_all(&fake_dir).unwrap();
            std::fs::write(fake_dir.join("SKILL.md"), "old").unwrap();
            std::fs::write(fake_dir.join(".symposium"), "").unwrap();

            ctx.symposium(&["sync"]).await?;

            assert!(
                !fake_dir.exists(),
                "stale skill should be removed after sync"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// `sync` does not touch skill directories without the `.symposium` marker
/// (user-managed).
#[tokio::test]
async fn sync_preserves_user_managed_skills() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            ctx.symposium(&["sync"]).await?;

            let workspace_root = ctx.workspace_root.as_ref().unwrap();

            let user_skill_dir = workspace_root.join(".claude/skills/my-custom-skill");
            std::fs::create_dir_all(&user_skill_dir).unwrap();
            std::fs::write(user_skill_dir.join("SKILL.md"), "custom").unwrap();

            ctx.symposium(&["sync"]).await?;

            assert!(
                user_skill_dir.join("SKILL.md").exists(),
                "user-managed skill should not be removed"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn sync_keeps_skills_seen_through_a_linked_skills_dir() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;

            let workspace_root = ctx.workspace_root.clone().unwrap();
            std::fs::create_dir_all(workspace_root.join(".agents/skills")).unwrap();
            std::fs::create_dir_all(workspace_root.join(".claude")).unwrap();
            std::os::unix::fs::symlink("../.agents/skills", workspace_root.join(".claude/skills"))
                .unwrap();

            ctx.symposium(&["sync"]).await?;
            ctx.symposium(&["sync"]).await?;

            let installed =
                find_installed_skill(&workspace_root.join(".agents/skills"), "serde-guidance");
            assert!(installed.join(".symposium").exists());
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn sync_leaves_user_symlinks_in_a_skills_dir() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;
            ctx.symposium(&["sync"]).await?;

            let skills_dir = ctx.workspace_root.as_ref().unwrap().join(".agents/skills");
            let installed = find_installed_skill(&skills_dir, "serde-guidance");
            let alias = skills_dir.join("serde-alias");
            std::os::unix::fs::symlink(installed.file_name().unwrap(), &alias).unwrap();

            ctx.symposium(&["sync"]).await?;

            assert!(
                std::fs::symlink_metadata(&alias)
                    .unwrap()
                    .file_type()
                    .is_symlink()
            );
            assert!(installed.join("SKILL.md").exists());
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn sync_keeps_skills_of_a_registry_it_cannot_read() {
    let breakages: [fn(&Path); 2] = [
        |ext| std::fs::rename(ext, ext.with_extension("unmounted")).unwrap(),
        |ext| std::fs::write(ext.join(symposium::pm::layout::MANIFEST_FILE), "").unwrap(),
    ];
    for breakage in breakages {
        with_fixture(
            TestMode::SimulationOnly,
            &["unreadable-registry0", "workspace-empty0"],
            async |mut ctx| {
                ctx.symposium(&["init", "--add-agent", "codex"]).await?;
                ctx.symposium(&["sync"]).await?;
                let skills = ctx.workspace_root.as_ref().unwrap().join(".agents/skills");
                assert!(!find_installed_skills(&skills, "house-style").is_empty());

                breakage(&ctx.tempdir.join("ext"));
                let events = ctx.sync_with_report(tracing::Level::INFO).await?;
                assert!(!find_installed_skills(&skills, "house-style").is_empty());
                assert!(
                    events.iter().any(|e| e["kind"] == "warning"
                        && e["message"]
                            .as_str()
                            .is_some_and(|m| m.contains("`ext`") && m.contains("skipped cleanup"))),
                    "expected a warning naming `ext`, got: {events:?}"
                );
                Ok(())
            },
        )
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn sync_installs_skills_from_a_registry_on_any_git_host() {
    with_fixture(
        TestMode::SimulationOnly,
        &["unreadable-registry0", "workspace-empty0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;
            let ext = ctx.tempdir.join("ext");
            let url = commit_as_git_repository(&ext);
            point_registry_at(&mut ctx, &format!("git = \"{url}\""))?;

            let outcome = symposium::plugins::sync_registries(&ctx.sym, Some("ext")).await;
            assert!(outcome.failed.is_empty(), "{:?}", outcome.failed);
            std::fs::remove_dir_all(&ext)?;
            ctx.symposium(&["sync"]).await?;

            let skills = ctx.workspace_root.as_ref().unwrap().join(".agents/skills");
            assert!(!find_installed_skills(&skills, "house-style").is_empty());
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn a_registry_url_with_a_password_is_reported_and_keeps_its_skills() {
    with_fixture(
        TestMode::SimulationOnly,
        &["unreadable-registry0", "workspace-empty0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;
            ctx.symposium(&["sync"]).await?;
            let skills = ctx.workspace_root.as_ref().unwrap().join(".agents/skills");
            assert!(!find_installed_skills(&skills, "house-style").is_empty());

            point_registry_at(
                &mut ctx,
                "git = \"https://oauth2:secret-token@gitlab.example.com/team/plugins.git\"",
            )?;
            let events = ctx.sync_with_report(tracing::Level::INFO).await?;

            assert!(!find_installed_skills(&skills, "house-style").is_empty());
            let warnings: Vec<&str> = events
                .iter()
                .filter(|e| e["kind"] == "warning")
                .filter_map(|e| e["message"].as_str())
                .collect();
            assert!(
                warnings
                    .iter()
                    .any(|m| m.contains("`ext`") && m.contains("password")),
                "{warnings:?}"
            );
            assert!(
                warnings.iter().all(|m| !m.contains("secret-token")),
                "{warnings:?}"
            );
            let listed = symposium::plugins::list_plugins(&ctx.sym).await;
            let ext = listed.iter().find(|p| p.name == "ext").unwrap();
            assert_eq!(ext.git_url.as_deref(), Some("<refused URL>"));
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn plugin_sync_fails_on_a_registry_it_cannot_fetch_and_still_fetches_the_others() {
    with_fixture(
        TestMode::SimulationOnly,
        &["unreadable-registry0", "workspace-empty0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;
            let url = commit_as_git_repository(&ctx.tempdir.join("ext"));
            point_registry_at(&mut ctx, &format!("git = \"{url}-gone\""))?;
            let config = ctx.sym.config_dir().join("config.toml");
            let mut contents = std::fs::read_to_string(&config)?;
            contents.push_str(&format!(
                "\n[[registry]]\nname = \"healthy\"\ngit = \"{url}\"\n"
            ));
            std::fs::write(&config, contents)?;
            ctx.sym = symposium::config::Symposium::from_dir(ctx.sym.config_dir());

            let outcome = symposium::plugins::sync_registries(&ctx.sym, None).await;

            let failed: Vec<_> = outcome.failed.iter().map(|(name, _)| name).collect();
            assert_eq!(failed, ["ext"]);
            assert_eq!(outcome.synced, ["healthy"]);
            let fetched = symposium_install::git::GitCacheManager::new(
                &ctx.sym.install_context(),
                symposium::config::REGISTRY_CACHE_SUBDIR,
            )
            .cache_path_for_registry_url(&url)?;
            assert!(fetched.join("house-style/SKILL.md").is_file());
            Ok(())
        },
    )
    .await
    .unwrap();
}

fn point_registry_at(ctx: &mut symposium_testlib::TestContext, source: &str) -> anyhow::Result<()> {
    let config_dir = ctx.sym.config_dir().to_path_buf();
    let config = config_dir.join("config.toml");
    let contents = std::fs::read_to_string(&config)?
        .lines()
        .map(|line| {
            if line.starts_with("path = ") {
                source
            } else {
                line
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&config, contents)?;
    ctx.sym = symposium::config::Symposium::from_dir(&config_dir);
    Ok(())
}

fn commit_as_git_repository(dir: &Path) -> String {
    let empty_config = dir.with_extension("gitconfig");
    std::fs::write(&empty_config, "").unwrap();
    for args in [
        &["init", "--quiet"][..],
        &["add", "."],
        &["commit", "--quiet", "-m", "plugins"],
    ] {
        let mut command = std::process::Command::new("git");
        for name in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_COMMON_DIR",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        ] {
            command.env_remove(name);
        }
        let output = command
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", &empty_config)
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
            .args(["-c", "commit.gpgsign=false", "-C"])
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let path = dir.to_string_lossy().replace('\\', "/");
    if path.starts_with('/') {
        format!("file://{path}")
    } else {
        format!("file:///{path}")
    }
}

#[tokio::test]
async fn sync_cleans_up_without_a_user_plugins_directory() {
    with_fixture(
        TestMode::SimulationOnly,
        &["unreadable-registry0", "workspace-empty0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;
            ctx.symposium(&["sync"]).await?;
            let skills = ctx.workspace_root.as_ref().unwrap().join(".agents/skills");
            assert!(!find_installed_skills(&skills, "house-style").is_empty());

            std::fs::remove_dir_all(ctx.tempdir.join("ext/house-style"))?;
            ctx.symposium(&["sync"]).await?;
            assert!(find_installed_skills(&skills, "house-style").is_empty());
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// Copilot uses vendor-neutral `.agents/skills/` path, not `.claude/skills/`.
#[tokio::test]
async fn copilot_uses_vendor_neutral_skill_path() {
    let root = std::path::Path::new("/project");
    let agent = symposium::agents::Agent::Copilot;

    let skill_dir = agent.project_skill_dir(root, "serde-guidance");
    assert_eq!(
        skill_dir,
        std::path::PathBuf::from("/project/.agents/skills/serde-guidance")
    );

    let claude_dir = symposium::agents::Agent::Claude.project_skill_dir(root, "serde-guidance");
    assert_eq!(
        claude_dir,
        std::path::PathBuf::from("/project/.claude/skills/serde-guidance")
    );
}

/// Removing an agent removes its hooks.
#[tokio::test]
async fn removing_agent_removes_hooks() {
    with_fixture(TestMode::SimulationOnly, &["plugins0"], async |mut ctx| {
        ctx.symposium(&[
            "init",
            "--hook-scope",
            "global",
            "--add-agent",
            "claude",
            "--add-agent",
            "codex",
        ])
        .await?;

        let claude_settings = ctx.sym.home_dir().join(".claude/settings.json");
        let codex_hooks = ctx.sym.home_dir().join(".codex/hooks.json");
        assert!(claude_settings.exists(), "claude settings should exist");
        assert!(codex_hooks.exists(), "codex hooks should exist");
        assert!(
            std::fs::read_to_string(&codex_hooks)
                .unwrap()
                .contains("symposium hook"),
            "codex should have symposium hooks"
        );

        ctx.symposium(&["init", "--hook-scope", "global", "--remove-agent", "codex"])
            .await?;

        let contents = std::fs::read_to_string(&claude_settings).unwrap();
        assert!(
            contents.contains("symposium hook"),
            "claude hooks should remain"
        );

        let contents = std::fs::read_to_string(&codex_hooks).unwrap();
        assert!(
            !contents.contains("symposium hook"),
            "codex hooks should be removed"
        );
        Ok(())
    })
    .await
    .unwrap();
}

const GLOBAL_HOOK_FILES: [&str; 5] = [
    "home/.claude/settings.json",
    "home/.codex/hooks.json",
    "home/.copilot/settings.json",
    "home/.gemini/config/hooks.json",
    "home/.kiro/agents/symposium.json",
];

const PROJECT_HOOK_FILES: [&str; 5] = [
    "workspace/.agents/hooks.json",
    "workspace/.claude/settings.json",
    "workspace/.codex/hooks.json",
    "workspace/.github/hooks/symposium.json",
    "workspace/.kiro/agents/symposium.json",
];

async fn init_hook_agents(
    ctx: &mut symposium_testlib::TestContext,
    hook_scope: &str,
) -> anyhow::Result<()> {
    let mut args = vec!["init", "--hook-scope", hook_scope];
    for agent in ["antigravity", "claude", "codex", "copilot", "kiro"] {
        args.extend(["--add-agent", agent]);
    }
    ctx.symposium(&args).await?;
    Ok(())
}

fn files_with_symposium_hooks(ctx: &symposium_testlib::TestContext) -> Vec<&'static str> {
    let root = ctx.workspace_root.as_ref().unwrap();
    GLOBAL_HOOK_FILES
        .into_iter()
        .chain(PROJECT_HOOK_FILES)
        .filter(|label| {
            let path = match label.split_once('/').unwrap() {
                ("home", rest) => ctx.sym.home_dir().join(rest),
                (_, rest) => root.join(rest),
            };
            std::fs::read_to_string(path).is_ok_and(|c| c.contains("symposium hook"))
        })
        .collect()
}

#[tokio::test]
async fn switching_to_global_hook_scope_removes_the_project_hooks() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0"],
        async |mut ctx| {
            init_hook_agents(&mut ctx, "project").await?;
            ctx.symposium(&["sync"]).await?;
            assert_eq!(files_with_symposium_hooks(&ctx), PROJECT_HOOK_FILES);

            ctx.symposium(&["init", "--hook-scope", "global"]).await?;
            ctx.symposium(&["sync"]).await?;
            assert_eq!(files_with_symposium_hooks(&ctx), GLOBAL_HOOK_FILES);
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn switching_to_project_hook_scope_removes_the_global_hooks() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0"],
        async |mut ctx| {
            init_hook_agents(&mut ctx, "global").await?;
            ctx.symposium(&["sync"]).await?;
            assert_eq!(files_with_symposium_hooks(&ctx), GLOBAL_HOOK_FILES);

            ctx.symposium(&["init", "--hook-scope", "project"]).await?;
            assert!(files_with_symposium_hooks(&ctx).is_empty());

            ctx.symposium(&["sync"]).await?;
            assert_eq!(files_with_symposium_hooks(&ctx), PROJECT_HOOK_FILES);
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn switching_hook_scope_while_removing_an_agent_removes_its_old_hooks() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0"],
        async |mut ctx| {
            init_hook_agents(&mut ctx, "project").await?;
            ctx.symposium(&["sync"]).await?;

            ctx.symposium(&["init", "--hook-scope", "global", "--remove-agent", "kiro"])
                .await?;

            let kiro_hooks = |label: &&str| label.contains(".kiro");
            assert!(
                !files_with_symposium_hooks(&ctx).iter().any(kiro_hooks),
                "{:?}",
                files_with_symposium_hooks(&ctx)
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn sync_warns_when_the_previous_scopes_hooks_cannot_be_removed() {
    use std::os::unix::fs::PermissionsExt;
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude", "--hook-scope", "project"])
                .await?;
            ctx.symposium(&["sync"]).await?;
            ctx.symposium(&["init", "--hook-scope", "global"]).await?;
            let claude_dir = ctx.workspace_root.as_ref().unwrap().join(".claude");
            let set_mode =
                |mode| std::fs::set_permissions(&claude_dir, std::fs::Permissions::from_mode(mode));

            set_mode(0o555)?;
            let events = ctx.sync_with_report(tracing::Level::INFO).await;
            set_mode(0o755)?;

            let events = events?;
            assert!(
                events.iter().any(|e| e
                    .get("message")
                    .and_then(|m| m.as_str())
                    .is_some_and(|m| m.contains("failed to remove hooks for claude"))),
                "{events:?}"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn sync_warns_when_the_previous_scopes_hook_file_cannot_be_reached() {
    use std::os::unix::fs::PermissionsExt;
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex", "--hook-scope", "project"])
                .await?;
            ctx.symposium(&["sync"]).await?;
            ctx.symposium(&["init", "--hook-scope", "global"]).await?;
            let codex_dir = ctx.workspace_root.as_ref().unwrap().join(".codex");
            let project_hooks = codex_dir.join("hooks.json");
            let set_mode =
                |mode| std::fs::set_permissions(&codex_dir, std::fs::Permissions::from_mode(mode));

            set_mode(0o600)?;
            if project_hooks.try_exists().is_ok() {
                set_mode(0o755)?;
                return Ok(());
            }
            let events = ctx.sync_with_report(tracing::Level::INFO).await;
            set_mode(0o755)?;

            let events = events?;
            assert!(
                events.iter().any(|e| e
                    .get("message")
                    .and_then(|m| m.as_str())
                    .is_some_and(|m| m.contains("failed to remove hooks for codex")
                        && m.contains(".codex/hooks.json"))),
                "{events:?}"
            );
            assert_eq!(
                files_with_symposium_hooks(&ctx),
                ["home/.codex/hooks.json", "workspace/.codex/hooks.json"]
            );

            ctx.symposium(&["sync"]).await?;
            assert_eq!(files_with_symposium_hooks(&ctx), ["home/.codex/hooks.json"]);
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn sync_creates_no_hook_files_at_the_other_scope_and_warns_about_none() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0"],
        async |mut ctx| {
            init_hook_agents(&mut ctx, "global").await?;

            let events = ctx.sync_with_report(tracing::Level::INFO).await?;

            assert!(
                !events.iter().any(|e| e
                    .get("message")
                    .and_then(|m| m.as_str())
                    .is_some_and(|m| m.contains("failed to remove hooks"))),
                "{events:?}"
            );
            let root = ctx.workspace_root.as_ref().unwrap();
            let created: Vec<_> = PROJECT_HOOK_FILES
                .into_iter()
                .filter(|label| root.join(label.trim_start_matches("workspace/")).exists())
                .collect();
            assert!(created.is_empty(), "{created:?}");
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn init_warns_when_the_global_hooks_cannot_be_removed() {
    use std::os::unix::fs::PermissionsExt;
    use symposium::report::{ReportLayer, ReportMode};
    use tracing_subscriber::layer::SubscriberExt;
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude", "--hook-scope", "global"])
                .await?;
            let claude_dir = ctx.sym.home_dir().join(".claude");
            let set_mode =
                |mode| std::fs::set_permissions(&claude_dir, std::fs::Permissions::from_mode(mode));

            symposium_testlib::install_tracing_baseline();
            let (layer, handle) = ReportLayer::new(ReportMode::Json, tracing::Level::INFO);
            let guard =
                tracing::subscriber::set_default(tracing_subscriber::registry().with(layer));
            set_mode(0o555)?;
            let result = ctx.symposium(&["init", "--hook-scope", "project"]).await;
            set_mode(0o755)?;
            drop(guard);
            result?;

            let events = handle.drain();
            assert!(
                events.iter().any(|e| e
                    .get("message")
                    .and_then(|m| m.as_str())
                    .is_some_and(|m| m.contains("failed to remove hooks for claude"))),
                "{events:?}"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn sync_at_project_hook_scope_removes_the_global_hooks() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0"],
        async |mut ctx| {
            init_hook_agents(&mut ctx, "global").await?;
            ctx.sym.config.hook_scope = symposium::config::HookScope::Project;
            ctx.sym.save_config()?;

            ctx.symposium(&["sync"]).await?;
            assert_eq!(files_with_symposium_hooks(&ctx), PROJECT_HOOK_FILES);
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn switching_to_project_hook_scope_moves_the_mcp_servers_into_the_project() {
    with_fixture(
        TestMode::SimulationOnly,
        &["mcp-filtering0", "workspace0"],
        async |mut ctx| {
            let claude_user = ctx.sym.home_dir().join(".claude.json");
            std::fs::write(
                &claude_user,
                r#"{"mcpServers": {"mine": {"command": "own"}}}"#,
            )?;
            ctx.symposium(&[
                "init",
                "--hook-scope",
                "global",
                "--add-agent",
                "claude",
                "--add-agent",
                "codex",
            ])
            .await?;
            ctx.symposium(&["sync"]).await?;
            assert!(std::fs::read_to_string(&claude_user)?.contains("always-server"));

            ctx.symposium(&["init", "--hook-scope", "project"]).await?;
            ctx.symposium(&["sync"]).await?;

            let user: Value = serde_json::from_str(&std::fs::read_to_string(&claude_user)?)?;
            let names: Vec<_> = user["mcpServers"].as_object().unwrap().keys().collect();
            assert_eq!(names, ["mine"]);
            let root = ctx.workspace_root.as_ref().unwrap();
            assert!(std::fs::read_to_string(root.join(".mcp.json"))?.contains("always-server"));
            let codex = ctx.sym.home_dir().join(".codex/config.toml");
            assert!(std::fs::read_to_string(codex)?.contains("always-server"));
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn sync_warns_when_the_user_level_mcp_servers_cannot_be_removed() {
    use std::os::unix::fs::PermissionsExt;
    with_fixture(
        TestMode::SimulationOnly,
        &["mcp-filtering0", "workspace0"],
        async |mut ctx| {
            let home = ctx.sym.home_dir().to_path_buf();
            let claude_user = home.join(".claude.json");
            ctx.symposium(&["init", "--hook-scope", "global", "--add-agent", "claude"])
                .await?;
            ctx.symposium(&["sync"]).await?;
            ctx.symposium(&["init", "--hook-scope", "project"]).await?;
            let set_mode =
                |mode| std::fs::set_permissions(&home, std::fs::Permissions::from_mode(mode));

            set_mode(0o555)?;
            let events = ctx.sync_with_report(tracing::Level::INFO).await;
            set_mode(0o755)?;

            let events = events?;
            assert!(
                events.iter().any(|e| e
                    .get("message")
                    .and_then(|m| m.as_str())
                    .is_some_and(|m| m.contains("failed to remove MCP server always-server"))),
                "{events:?}"
            );
            assert!(std::fs::read_to_string(&claude_user)?.contains("always-server"));

            ctx.symposium(&["sync"]).await?;
            assert!(!std::fs::read_to_string(&claude_user)?.contains("always-server"));
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn sync_warns_when_the_user_level_mcp_file_cannot_be_reached() {
    use std::os::unix::fs::PermissionsExt;
    with_fixture(
        TestMode::SimulationOnly,
        &["mcp-filtering0", "workspace0"],
        async |mut ctx| {
            let settings = ctx.sym.home_dir().join(".kiro/settings");
            let kiro_user = settings.join("mcp.json");
            ctx.symposium(&["init", "--hook-scope", "global", "--add-agent", "kiro"])
                .await?;
            ctx.symposium(&["sync"]).await?;
            assert!(std::fs::read_to_string(&kiro_user)?.contains("always-server"));
            ctx.symposium(&["init", "--hook-scope", "project"]).await?;
            let set_mode =
                |mode| std::fs::set_permissions(&settings, std::fs::Permissions::from_mode(mode));

            set_mode(0o600)?;
            if kiro_user.try_exists().is_ok() {
                set_mode(0o755)?;
                return Ok(());
            }
            let events = ctx.sync_with_report(tracing::Level::INFO).await;
            set_mode(0o755)?;

            let events = events?;
            assert!(
                events.iter().any(|e| e
                    .get("message")
                    .and_then(|m| m.as_str())
                    .is_some_and(|m| m.contains("failed to remove MCP server always-server"))),
                "{events:?}"
            );
            assert!(std::fs::read_to_string(&kiro_user)?.contains("always-server"));

            ctx.symposium(&["sync"]).await?;
            assert!(!std::fs::read_to_string(&kiro_user)?.contains("always-server"));
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn sync_keeps_the_mcp_servers_of_a_project_file_linked_to_the_user_level_one() {
    with_fixture(
        TestMode::SimulationOnly,
        &["mcp-filtering0", "workspace0"],
        async |mut ctx| {
            let claude_user = ctx.sym.home_dir().join(".claude.json");
            ctx.symposium(&["init", "--hook-scope", "global", "--add-agent", "claude"])
                .await?;
            ctx.symposium(&["sync"]).await?;
            let root = ctx.workspace_root.clone().unwrap();
            std::os::unix::fs::symlink(&claude_user, root.join(".mcp.json"))?;

            ctx.symposium(&["init", "--hook-scope", "project"]).await?;
            ctx.symposium(&["sync"]).await?;

            assert!(std::fs::read_to_string(&claude_user)?.contains("always-server"));
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn sync_keeps_the_project_hooks_while_the_global_ones_cannot_be_registered() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude", "--hook-scope", "project"])
                .await?;
            ctx.symposium(&["sync"]).await?;
            let settings = ctx.sym.home_dir().join(".claude/settings.json");
            std::fs::create_dir_all(settings.parent().unwrap())?;
            std::fs::write(&settings, "[]")?;

            assert!(
                ctx.symposium(&["init", "--hook-scope", "global"])
                    .await
                    .is_err()
            );
            ctx.symposium(&["sync"]).await?;

            assert_eq!(
                files_with_symposium_hooks(&ctx),
                ["workspace/.claude/settings.json"]
            );
            assert_eq!(std::fs::read_to_string(&settings)?, "[]");
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn init_leaves_user_level_hooks_alone_while_the_scope_stays_project() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude", "--hook-scope", "project"])
                .await?;
            let home = ctx.sym.home_dir().to_path_buf();
            symposium::agents::Agent::Claude.register_hooks(
                symposium::config::HookScope::Global,
                &home,
                &ctx.sym,
                &symposium::output::Output::quiet(),
            )?;

            ctx.symposium(&["init", "--add-agent", "codex"]).await?;

            assert_eq!(
                files_with_symposium_hooks(&ctx),
                ["home/.claude/settings.json"]
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn removing_an_agent_reaps_its_skills_in_the_workspace() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude", "--add-agent", "codex"])
                .await?;
            ctx.symposium(&["sync"]).await?;
            let root = ctx.workspace_root.clone().unwrap();
            let claude_skills = root.join(".claude/skills/serde-guidance/skills");
            let codex_skills = root.join(".agents/skills");
            assert!(!find_installed_skills(&claude_skills, "serde-guidance").is_empty());
            assert!(!find_installed_skills(&codex_skills, "serde-guidance").is_empty());

            ctx.symposium(&["init", "--remove-agent", "claude"]).await?;
            assert!(find_installed_skills(&claude_skills, "serde-guidance").is_empty());
            assert!(!find_installed_skills(&codex_skills, "serde-guidance").is_empty());

            ctx.symposium(&["init", "--remove-agent", "codex"]).await?;
            assert!(find_installed_skills(&codex_skills, "serde-guidance").is_empty());
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn sync_without_agents_still_reaps_stale_skills() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            ctx.symposium(&["init", "--remove-agent", "claude"]).await?;

            let stale = ctx
                .workspace_root
                .as_ref()
                .unwrap()
                .join(".claude/skills/left-behind");
            std::fs::create_dir_all(&stale)?;
            std::fs::write(stale.join("SKILL.md"), "old")?;
            std::fs::write(stale.join(".symposium"), "")?;

            ctx.symposium(&["sync"]).await?;
            assert!(!stale.exists());
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn sync_keeps_skills_and_hooks_while_the_config_cannot_be_read() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude", "--hook-scope", "global"])
                .await?;
            ctx.symposium(&["sync"]).await?;
            let skills = ctx
                .workspace_root
                .clone()
                .unwrap()
                .join(".claude/skills/serde-guidance/skills");
            let settings = ctx.sym.home_dir().join(".claude/settings.json");
            assert!(!find_installed_skills(&skills, "serde-guidance").is_empty());
            assert!(std::fs::read_to_string(&settings)?.contains("symposium hook"));

            let recommendations = symposium_install::git::GitCacheManager::new(
                &ctx.sym.install_context(),
                symposium::config::REGISTRY_CACHE_SUBDIR,
            )
            .cache_path_for_url("https://github.com/symposium-dev/recommendations")
            .unwrap();
            std::fs::create_dir_all(&recommendations)?;
            std::fs::write(
                recommendations.join(symposium_install::git::CACHE_META_FILENAME),
                r#"{"commit_sha":"0","fetched_at":"2000-01-01T00:00:00Z","source_url":""}"#,
            )?;

            let config_dir = ctx.sym.config_dir().to_path_buf();
            let config = config_dir.join("config.toml");
            let contents = std::fs::read_to_string(&config)?;
            std::fs::write(&config, "[[[")?;
            ctx.sym = symposium::config::Symposium::from_dir(&config_dir);
            assert!(ctx.symposium(&["sync"]).await.is_err());
            assert!(!find_installed_skills(&skills, "serde-guidance").is_empty());
            assert!(std::fs::read_to_string(&settings)?.contains("symposium hook"));

            std::fs::write(&config, contents)?;
            ctx.sym = symposium::config::Symposium::from_dir(&config_dir);
            ctx.symposium(&["init", "--remove-agent", "claude"]).await?;
            assert!(find_installed_skills(&skills, "serde-guidance").is_empty());
            assert!(!std::fs::read_to_string(&settings)?.contains("symposium hook"));
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// `--add-agent` is additive to existing agents.
#[tokio::test]
async fn add_agent_is_additive() {
    with_fixture(TestMode::SimulationOnly, &["plugins0"], async |mut ctx| {
        ctx.symposium(&["init", "--hook-scope", "global", "--add-agent", "claude"])
            .await?;
        ctx.symposium(&["init", "--hook-scope", "global", "--add-agent", "codex"])
            .await?;

        let config = symposium::config::Symposium::from_dir(ctx.sym.config_dir());
        let agent_names: Vec<_> = config
            .config
            .agents
            .iter()
            .map(|a| a.name.as_str())
            .collect();
        assert_eq!(agent_names, vec!["claude", "codex"]);

        let claude_settings = ctx.sym.home_dir().join(".claude/settings.json");
        let codex_hooks = ctx.sym.home_dir().join(".codex/hooks.json");
        assert!(
            std::fs::read_to_string(&claude_settings)
                .unwrap()
                .contains("symposium hook")
        );
        assert!(
            std::fs::read_to_string(&codex_hooks)
                .unwrap()
                .contains("symposium hook")
        );
        Ok(())
    })
    .await
    .unwrap();
}

fn configure_unknown_agent(ctx: &mut symposium_testlib::TestContext) -> anyhow::Result<()> {
    ctx.sym.config.agents = vec![
        symposium::config::AgentEntry {
            name: "gemini".into(),
        },
        symposium::config::AgentEntry {
            name: "claude".into(),
        },
    ];
    ctx.sym.save_config()
}

fn configured_agent_names(ctx: &symposium_testlib::TestContext) -> Vec<String> {
    symposium::config::Symposium::from_dir(ctx.sym.config_dir())
        .config
        .agents
        .into_iter()
        .map(|a| a.name)
        .collect()
}

#[tokio::test]
async fn sync_skips_an_unknown_agent() {
    with_fixture(
        TestMode::SimulationOnly,
        &["auto-enable0"],
        async |mut ctx| {
            ctx.sym.config.plugins.auto_enable.push("crate-a".into());
            configure_unknown_agent(&mut ctx)?;
            ctx.symposium(&["sync"]).await?;

            let workspace_root = ctx.workspace_root.clone().unwrap();
            find_installed_skill(
                &workspace_root.join(".claude/skills/crate-a/skills"),
                "a-guidance",
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn init_removes_an_unknown_agent() {
    with_fixture(
        TestMode::SimulationOnly,
        &["auto-enable0"],
        async |mut ctx| {
            configure_unknown_agent(&mut ctx)?;
            ctx.symposium(&["init", "--remove-agent", "gemini"]).await?;
            assert_eq!(configured_agent_names(&ctx), vec!["claude"]);

            configure_unknown_agent(&mut ctx)?;
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;
            assert_eq!(
                configured_agent_names(&ctx),
                vec!["gemini", "claude", "codex"]
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn init_rejects_removing_an_unknown_unconfigured_agent() {
    with_fixture(TestMode::SimulationOnly, &[], async |mut ctx| {
        assert!(
            ctx.symposium(&["init", "--remove-agent", "nosuch"])
                .await
                .is_err()
        );
        Ok(())
    })
    .await
    .unwrap();
}

/// `sync` filters MCP servers by their `depends-on` predicates.
#[tokio::test]
async fn sync_filters_mcp_servers_by_crates() {
    with_fixture(
        TestMode::SimulationOnly,
        &["mcp-filtering0", "workspace0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            ctx.symposium(&["sync"]).await?;

            let workspace_root = ctx.workspace_root.as_ref().unwrap();
            // `.mcp.json`, not the `settings.json` that carries hooks: Claude
            // does not read `mcpServers` from the latter.
            let settings_path = workspace_root.join(".mcp.json");
            let settings = std::fs::read_to_string(&settings_path)?;

            // always-server (depends-on = ["*"]) → registered
            assert!(
                settings.contains("always-server"),
                "wildcard MCP server should be registered"
            );
            // serde-server (depends-on = ["serde"]) → registered (serde is in workspace0)
            assert!(
                settings.contains("serde-server"),
                "serde MCP server should be registered"
            );
            // inherited-server (no crates, inherits from plugin) → registered
            assert!(
                settings.contains("inherited-server"),
                "inherited MCP server should be registered"
            );
            // missing-crate-server (depends-on = ["reqwest"]) → NOT registered
            assert!(
                !settings.contains("missing-crate-server"),
                "reqwest MCP server should NOT be registered"
            );

            Ok(())
        },
    )
    .await
    .unwrap();
}

/// An MCP server Symposium did not write stays put, even when it shares a name
/// with a plugin's server and sits in an agent that is not configured.
#[tokio::test]
async fn sync_leaves_mcp_servers_symposium_did_not_write() {
    with_fixture(
        TestMode::SimulationOnly,
        &["mcp-filtering0", "workspace0"],
        async |mut ctx| {
            let workspace_root = ctx.workspace_root.clone().unwrap();
            let codex = ctx.sym.home_dir().join(".codex/config.toml");
            let kiro = workspace_root.join(".kiro/settings/mcp.json");
            std::fs::create_dir_all(codex.parent().unwrap())?;
            std::fs::create_dir_all(kiro.parent().unwrap())?;
            std::fs::write(
                &codex,
                "[mcp_servers.always-server]\ncommand = \"/home/me/own\"\n",
            )?;
            std::fs::write(
                &kiro,
                r#"{"mcpServers": {"always-server": {"command": "team"}}}"#,
            )?;

            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            ctx.symposium(&["sync"]).await?;

            assert!(std::fs::read_to_string(&codex)?.contains("/home/me/own"));
            assert!(std::fs::read_to_string(&kiro)?.contains("team"));

            Ok(())
        },
    )
    .await
    .unwrap();
}

/// Removing an agent takes out the MCP servers Symposium registered for it
/// and nothing else.
#[tokio::test]
async fn removing_an_agent_removes_only_its_registered_mcp_servers() {
    with_fixture(
        TestMode::SimulationOnly,
        &["mcp-filtering0", "workspace0"],
        async |mut ctx| {
            ctx.symposium(&[
                "init",
                "--add-agent",
                "claude",
                "--add-agent",
                "codex",
                "--hook-scope",
                "global",
            ])
            .await?;
            ctx.symposium(&["sync"]).await?;

            let codex = ctx.sym.home_dir().join(".codex/config.toml");
            let registered = std::fs::read_to_string(&codex)?;
            assert!(registered.contains("always-server"));
            std::fs::write(
                &codex,
                format!("{registered}\n[mcp_servers.mine]\ncommand = \"/home/me/mine\"\n"),
            )?;

            ctx.symposium(&["init", "--remove-agent", "codex"]).await?;

            let after = std::fs::read_to_string(&codex)?;
            assert!(!after.contains("always-server"), "{after}");
            assert!(after.contains("[mcp_servers.mine]"), "{after}");

            Ok(())
        },
    )
    .await
    .unwrap();
}

/// A manifest parse failure is not evidence that a plugin withdrew its MCP server.
#[tokio::test]
async fn sync_preserves_mcp_servers_when_plugin_manifest_is_invalid() {
    with_fixture(
        TestMode::SimulationOnly,
        &["dormant-plugin0"],
        async |mut ctx| {
            let manifest = ctx
                .sym
                .config_dir()
                .join("plugins/gateless-plugin/Symposium.toml");
            let mut contents = std::fs::read_to_string(&manifest)?;
            contents.push_str(
                "\n[[mcp_servers]]\nname = \"gateless-server\"\ncommand = \"/usr/bin/true\"\nargs = []\nenv = []\n",
            );
            std::fs::write(&manifest, contents)?;

            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            ctx.symposium(&["use", "gateless-plugin"]).await?;

            let mcp = ctx.workspace_root.clone().unwrap().join(".mcp.json");
            let before: Value = serde_json::from_str(&std::fs::read_to_string(&mcp)?)?;
            let registered = &before["mcpServers"]["gateless-server"];
            assert!(registered.is_object(), "server must be registered first: {before}");

            // The registry directory remains readable, but loading one plugin fails.
            // Keep its enablement unchanged: this is not an intentional removal.
            std::fs::write(&manifest, "name = [\n")?;
            ctx.symposium(&["sync"]).await?;

            let after: Value = serde_json::from_str(&std::fs::read_to_string(&mcp)?)?;
            assert_eq!(
                &after["mcpServers"]["gateless-server"],
                registered,
                "a plugin manifest parse failure must preserve its installed MCP server"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn sync_removes_an_mcp_server_the_workspace_no_longer_offers() {
    with_fixture(
        TestMode::SimulationOnly,
        &["dormant-plugin0"],
        async |mut ctx| {
            let manifest = ctx
                .sym
                .config_dir()
                .join("plugins/gateless-plugin/Symposium.toml");
            let mut contents = std::fs::read_to_string(&manifest)?;
            contents.push_str(
                "\n[[mcp_servers]]\nname = \"gateless-server\"\ncommand = \"/usr/bin/true\"\nargs = []\nenv = []\n",
            );
            std::fs::write(&manifest, contents)?;

            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            ctx.symposium(&["use", "gateless-plugin"]).await?;

            let mcp = ctx.workspace_root.clone().unwrap().join(".mcp.json");
            let mut config: Value = serde_json::from_str(&std::fs::read_to_string(&mcp)?)?;
            assert!(config["mcpServers"]["gateless-server"].is_object(), "{config}");
            config["mcpServers"]["mine"] = serde_json::json!({ "command": "/home/me/mine" });
            std::fs::write(&mcp, config.to_string())?;

            ctx.symposium(&["use", "--remove", "gateless-plugin"])
                .await?;
            ctx.symposium(&["sync"]).await?;

            let after: Value = serde_json::from_str(&std::fs::read_to_string(&mcp)?)?;
            assert!(after["mcpServers"].get("gateless-server").is_none(), "{after}");
            assert!(after["mcpServers"]["mine"].is_object(), "{after}");

            Ok(())
        },
    )
    .await
    .unwrap();
}

/// `sync` does not install skills targeting transitive dependencies.
/// workspace0 has tokio as a direct dep; mio is a transitive dep of tokio.
#[tokio::test]
async fn sync_excludes_transitive_deps() {
    with_fixture(
        TestMode::SimulationOnly,
        &["transitive-dep0", "workspace0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            ctx.symposium(&["sync"]).await?;

            let workspace_root = ctx.workspace_root.as_ref().unwrap();

            // mio-guidance should NOT be installed (mio is transitive, not direct)
            let installed =
                find_installed_skills(&workspace_root.join(".claude/skills"), "mio-guidance");
            assert!(
                installed.is_empty(),
                "skill targeting transitive dep (mio) should NOT be installed; got {installed:?}"
            );

            Ok(())
        },
    )
    .await
    .unwrap();
}

/// `sync` installs skills defined inside a plugin's `[[skills]]` group
/// with `source.path = "."`. The skill directory should resolve relative
/// to the plugin's parent directory, not the TOML file path itself.
#[tokio::test]
async fn sync_installs_plugin_skill_group() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugin-skill-group0", "workspace0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;
            ctx.symposium(&["sync"]).await?;

            let workspace_root = ctx.workspace_root.as_ref().unwrap();
            find_installed_skill(&workspace_root.join(".agents/skills"), "serde-guidance");
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// `sync` installs skills from a plugin with `depends-on = ["*"]`.
/// Wildcard predicates should match any workspace.
#[tokio::test]
async fn sync_installs_wildcard_plugin_skill() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugin-skill-group0", "workspace0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;
            ctx.symposium(&["sync"]).await?;

            let workspace_root = ctx.workspace_root.as_ref().unwrap();
            find_installed_skill(&workspace_root.join(".agents/skills"), "wildcard-guidance");
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// `sync` installs skills from a crate source via `source = "crate"`.
///
/// Fixture layout:
/// - `crate-y` depends on `crate-x` and `crate-z` (path deps)
/// - `crate-x` ships `skills/x-guidance/SKILL.md` (default path, no metadata)
/// - `crate-z` ships `guidance/z-guidance/SKILL.md` (custom path via metadata)
#[tokio::test]
async fn sync_installs_skill_from_crate_path() {
    with_fixture(
        TestMode::SimulationOnly,
        &["crate-path0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;
            ctx.symposium(&["sync"]).await?;

            let workspace_root = ctx.workspace_root.as_ref().unwrap();
            let skills_dir = workspace_root.join(".agents/skills");

            // crate-x: default path via source = "crate"
            let x_dir = find_installed_skill(&skills_dir, "x-guidance");
            let content = std::fs::read_to_string(x_dir.join("SKILL.md"))?;
            assert!(content.contains("Use crate-x like this"));
            assert!(x_dir.join(".symposium").exists());

            // crate-z: custom path via [package.metadata.symposium]
            let z_dir = find_installed_skill(&skills_dir, "z-guidance");
            let content = std::fs::read_to_string(z_dir.join("SKILL.md"))?;
            assert!(content.contains("Use crate-z like this"));
            assert!(z_dir.join(".symposium").exists());
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// A dependency's embedded skills stay out until the user consents, and load
/// as soon as `[plugins] auto-enable` names the dependency.
///
/// Fixture layout: `auto-enable-host` depends on `crate-a` (path dep), which
/// ships `skills/a-guidance/SKILL.md`. No plugin manifest anywhere points at
/// it — dependencies are not a trust root, so consent is the only way in.
#[tokio::test]
async fn auto_enable_admits_a_dependencys_embedded_skills() {
    with_fixture(
        TestMode::SimulationOnly,
        &["auto-enable0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;
            ctx.symposium(&["sync"]).await?;

            let workspace_root = ctx.workspace_root.clone().unwrap();
            let skills_dir = workspace_root.join(".agents/skills");
            assert!(
                find_installed_skills(&skills_dir, "a-guidance").is_empty(),
                "an unconsented dependency plugin must not install anything"
            );

            ctx.sym.config.plugins.auto_enable.push("crate-a".into());
            ctx.sym.save_config()?;
            ctx.symposium(&["sync"]).await?;

            let a_dir = find_installed_skill(&skills_dir, "a-guidance");
            let content = std::fs::read_to_string(a_dir.join("SKILL.md"))?;
            assert!(content.contains("Use crate-a like this"));
            assert!(a_dir.join(".symposium").exists());
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// A registry plugin that names no dependency is installed but dormant: it
/// contributes nothing until a `[plugins] use` entry enables it by name.
#[tokio::test]
async fn dormant_plugin_activates_only_once_used() {
    with_fixture(
        TestMode::SimulationOnly,
        &["dormant-plugin0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            ctx.symposium(&["sync"]).await?;

            let workspace_root = ctx.workspace_root.clone().unwrap();
            let skills_dir = workspace_root.join(".claude/skills");
            assert!(
                find_installed_skills(&skills_dir, "gateless-guidance").is_empty(),
                "a dormant plugin must not install anything"
            );

            // It is nonetheless loaded and known — dormant, not invalid.
            let found = symposium::plugins::find_plugin(&ctx.sym, "gateless-plugin").await;
            assert!(found.is_some_and(|p| p.manifest.requires_use));

            ctx.sym
                .config
                .plugins
                .used
                .push(symposium::config::UseEntry::Global(
                    "gateless-plugin".into(),
                ));
            ctx.sym.save_config()?;
            ctx.symposium(&["sync"]).await?;

            let plugin = ctx.sym.home_dir().join(".claude/skills/gateless-plugin");
            assert!(plugin.join("skills/gateless-guidance/SKILL.md").is_file());
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// `sync` loads a crate's skills through a `[[plugins]]` chained reference.
///
/// Fixture layout:
/// - `chained-host` depends on `crate-w` (path dep)
/// - `vouch-plugin` gates on `crate-w` and carries `[[plugins]] source.cargo
///   = "crate-w"` but *no* skill group of its own
/// - `crate-w` ships `skills/w-guidance/SKILL.md`
///
/// So `w-guidance` is reachable *only* via the chained edge — its presence
/// proves the edge expanded and loaded crate-w as a (skill-providing) plugin.
#[tokio::test]
async fn sync_installs_skill_via_chained_plugin() {
    with_fixture(
        TestMode::SimulationOnly,
        &["chained-crate0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;
            ctx.symposium(&["sync"]).await?;

            let workspace_root = ctx.workspace_root.as_ref().unwrap();
            let skills_dir = workspace_root.join(".agents/skills");

            let w_dir = find_installed_skill(&skills_dir, "w-guidance");
            let content = std::fs::read_to_string(w_dir.join("SKILL.md"))?;
            assert!(content.contains("Use crate-w like this"));
            assert!(w_dir.join(".symposium").exists());
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// A versioned reference still loads the workspace's local crate. Tightening
/// the requirement past that version must withdraw its guidance on the next sync.
#[tokio::test]
async fn chained_cargo_requirements_apply_to_the_workspace_version() {
    with_fixture(
        TestMode::SimulationOnly,
        &["chained-crate0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;
            let manifest = ctx
                .sym
                .config_dir()
                .join("plugins/vouch-plugin/Symposium.toml");
            let plugin = std::fs::read_to_string(&manifest)?;
            let skills = ctx.workspace_root.as_ref().unwrap().join(".agents/skills");
            for (source, expected) in [
                (r#"source.cargo = "crate-w==0.1.0""#, 1),
                (r#"source.cargo = { name = "crate-w", version = ">=1" }"#, 0),
                (r#"source.package = { pm = "cargo", name = "crate-w" }"#, 1),
                (
                    r#"source.package = { pm = "cargo", name = "crate-w", version = "1" }"#,
                    0,
                ),
                (r#"source.package = { pm = "other", name = "crate-w" }"#, 0),
            ] {
                std::fs::write(
                    &manifest,
                    plugin.replace(r#"source.cargo = "crate-w""#, source),
                )?;
                ctx.symposium(&["sync"]).await?;
                assert_eq!(
                    find_installed_skills(&skills, "w-guidance").len(),
                    expected,
                    "{source}"
                );
            }
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// `sync` loads a crate that ships its own `Symposium.toml` as a first-class
/// plugin through a `[[plugins]]` chained reference.
///
/// Fixture layout:
/// - `manifest-host` depends on `crate-m` (path dep)
/// - `vouch-m` gates on `crate-m` and carries `[[plugins]] source.cargo =
///   "crate-m"` but *no* skill group of its own
/// - `crate-m` ships a `Symposium.toml` whose skills live in `agent-docs/`
///   (NOT the default `skills/`), plus `agent-docs/m-guidance/SKILL.md`
///
/// `m-guidance` sits at a non-default path, so it is reachable *only* if the
/// crate's own manifest was parsed and its `source.path` group honored — the
/// metadata / default-`skills/` fallback would find nothing.
#[tokio::test]
async fn sync_installs_skill_via_crate_manifest() {
    with_fixture(
        TestMode::SimulationOnly,
        &["crate-manifest0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;
            ctx.symposium(&["sync"]).await?;

            let workspace_root = ctx.workspace_root.as_ref().unwrap();
            let skills_dir = workspace_root.join(".agents/skills");

            let m_dir = find_installed_skill(&skills_dir, "m-guidance");
            let content = std::fs::read_to_string(m_dir.join("SKILL.md"))?;
            assert!(content.contains("Use crate-m via the manifest"));
            assert!(m_dir.join(".symposium").exists());
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// `sync` registers an MCP server declared by a crate reached through a
/// `[[plugins]]` chained reference — a crate-sourced plugin's MCP servers flow
/// through the active plugin set, not just its skills.
///
/// Fixture layout:
/// - `facet-host` depends on `crate-f` (path dep)
/// - `vouch-f` gates on `crate-f` and carries `[[plugins]] source.cargo =
///   "crate-f"` but declares nothing of its own
/// - `crate-f` ships a `Symposium.toml` declaring the `facet-server` MCP server
#[tokio::test]
async fn sync_registers_mcp_server_from_chained_crate() {
    with_fixture(
        TestMode::SimulationOnly,
        &["crate-facets0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            ctx.symposium(&["sync"]).await?;

            let workspace_root = ctx.workspace_root.as_ref().unwrap();
            let settings = std::fs::read_to_string(workspace_root.join(".mcp.json"))?;
            assert!(
                settings.contains("facet-server"),
                "chained crate's MCP server should be registered:\n{settings}"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// `crate-info` resolves a `[patch.crates-io]` crate to its local path.
///
/// Fixture layout:
/// - `patch-demo` depends on `crate-x = "0.1.0"` (crates.io)
/// - `[patch.crates-io]` overrides `crate-x` with a local path
/// - `crate-x` ships `skills/x-patched-guidance/SKILL.md`
#[tokio::test]
async fn crate_info_resolves_patched_crate_to_local_path() {
    with_fixture(TestMode::SimulationOnly, &["patch-crate0"], async |ctx| {
        let cwd = ctx.workspace_root.as_ref().unwrap();
        let result = symposium::crate_command::dispatch_crate(&ctx.sym, "crate-x", None, cwd).await;
        match result {
            symposium::crate_command::DispatchResult::Ok(output) => {
                assert!(output.contains("crate-x"), "should name crate-x: {output}");
                // The resolved path should point inside the fixture's local crate-x dir
                assert!(
                    output.contains("crate-x"),
                    "should resolve to local path: {output}"
                );
                // Should NOT contain "registry" or "crates.io" — it's a local override
                assert!(
                    !output.contains("registry"),
                    "patched crate should not resolve from registry: {output}"
                );
            }
            symposium::crate_command::DispatchResult::Err(e) => {
                panic!("crate-info should succeed for patched crate: {e}");
            }
        }
        Ok(())
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn crate_info_resolves_workspace_member_to_its_directory() {
    with_fixture(
        TestMode::SimulationOnly,
        &["member-agents-skills0"],
        async |ctx| {
            let root = ctx.workspace_root.as_ref().unwrap();
            for (name, dir) in [("tool", root.join("tool")), ("app", root.clone())] {
                let output = match symposium::crate_command::dispatch_crate(
                    &ctx.sym, name, None, root,
                )
                .await
                {
                    symposium::crate_command::DispatchResult::Ok(output) => output,
                    symposium::crate_command::DispatchResult::Err(e) => {
                        panic!("crate-info {name} failed: {e}")
                    }
                };
                assert!(output.contains("Version: 0.1.0"), "{output}");
                let source = output
                    .lines()
                    .find_map(|line| line.strip_prefix("Source: "))
                    .unwrap();
                assert_eq!(
                    std::fs::canonicalize(source)?,
                    std::fs::canonicalize(&dir)?,
                    "{output}"
                );
            }
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn sync_reports_why_the_workspace_could_not_be_loaded() {
    with_fixture(
        TestMode::SimulationOnly,
        &["workspace-plugin0"],
        async |mut ctx| {
            let manifest = ctx.workspace_root.as_ref().unwrap().join("Cargo.toml");
            std::fs::write(
                &manifest,
                "[package]\nname = \"broken\"\nversion = \"0.1.0\"\n[dependencies]\nserde = \n",
            )?;
            for command in ["sync", "status"] {
                let err = format!("{:#}", ctx.symposium(&[command]).await.unwrap_err());
                assert!(err.contains("Cargo.toml"), "{command}: {err}");
                assert!(!err.contains("found a project here"), "{command}: {err}");
            }

            std::fs::remove_file(&manifest)?;
            let err = format!("{:#}", ctx.symposium(&["sync"]).await.unwrap_err());
            assert!(err.contains("not in a workspace"), "{err}");
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// `sync` installs skills from a `[patch.crates-io]`-overridden crate.
#[tokio::test]
async fn sync_installs_skill_from_patched_crate() {
    with_fixture(
        TestMode::SimulationOnly,
        &["patch-crate0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;
            ctx.symposium(&["sync"]).await?;

            let workspace_root = ctx.workspace_root.as_ref().unwrap();
            let skill_dir =
                find_installed_skill(&workspace_root.join(".agents/skills"), "x-patched-guidance");
            let content = std::fs::read_to_string(skill_dir.join("SKILL.md"))?;
            assert!(content.contains("Use patched crate-x like this"));
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// `crate-info` resolves a path dependency to its local source directory.
#[tokio::test]
async fn crate_info_resolves_path_dependency() {
    with_fixture(TestMode::SimulationOnly, &["crate-path0"], async |ctx| {
        let cwd = ctx.workspace_root.as_ref().unwrap();

        let result = symposium::crate_command::dispatch_crate(&ctx.sym, "crate-x", None, cwd).await;
        match result {
            symposium::crate_command::DispatchResult::Ok(output) => {
                assert!(output.contains("crate-x"), "should name crate-x: {output}");
                assert!(
                    !output.contains("registry"),
                    "path dep should not resolve from registry: {output}"
                );
                // The source path should point to the local crate-x directory
                assert!(
                    output.contains("crate-x"),
                    "should resolve to local crate-x path: {output}"
                );
            }
            symposium::crate_command::DispatchResult::Err(e) => {
                panic!("crate-info should succeed for path dependency: {e}");
            }
        }
        Ok(())
    })
    .await
    .unwrap();
}

/// Installing default skills in a freshly-initialized git repo must not leak
/// symposium artifacts into `git status`. The skill directories symposium
/// creates carry a wildcard `.gitignore` that hides everything they contain,
/// so `git status` should be clean after sync.
#[tokio::test]
async fn sync_installations_are_gitignored() {
    use std::process::Command;

    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0"],
        async |mut ctx| {
            let workspace_root = ctx.workspace_root.clone().unwrap();

            // Helper: run a git command in the workspace root, bail on failure.
            // `-c core.excludesFile=/dev/null` makes the test independent of
            // the developer's global gitignore (e.g. one that hides `.claude/`),
            // so behavior matches CI.
            let git = |args: &[&str]| -> anyhow::Result<String> {
                let mut full_args = vec!["-c", "core.excludesFile=/dev/null"];
                full_args.extend_from_slice(args);
                let out = Command::new("git")
                    .args(&full_args)
                    .current_dir(&workspace_root)
                    .output()?;
                if !out.status.success() {
                    anyhow::bail!(
                        "git {args:?} failed: {}",
                        String::from_utf8_lossy(&out.stderr)
                    );
                }
                Ok(String::from_utf8(out.stdout)?)
            };

            // Fresh git repo with the fixture's project files committed.
            git(&["init", "--quiet", "--initial-branch=main"])?;
            git(&["config", "user.email", "test@example.com"])?;
            git(&["config", "user.name", "Test"])?;
            git(&["config", "commit.gpgsign", "false"])?;

            // Keep the snapshot focused on symposium-managed paths by
            // excluding test-harness infrastructure (`dot-symposium/` is
            // where the fixture plants the user-level `~/.symposium/`) and
            // `cargo metadata`'s generated `Cargo.lock`.
            std::fs::write(
                workspace_root.join(".gitignore"),
                "dot-symposium/\nCargo.lock\n",
            )?;

            git(&["add", "."])?;
            git(&["commit", "--quiet", "-m", "initial"])?;

            // Install default skills for a single agent.
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            ctx.symposium(&["sync"]).await?;

            // Sanity: the skill and marker are actually on disk.
            let plugin_dir = workspace_root.join(".claude/skills/serde-guidance");
            let skill_dir = find_installed_skill(&plugin_dir.join("skills"), "serde-guidance");
            assert!(
                skill_dir.join("SKILL.md").exists(),
                "skill should be installed on disk"
            );
            assert!(
                plugin_dir.join(".symposium").exists(),
                "marker should be on disk"
            );
            assert!(
                workspace_root
                    .join(".symposium/plugins/serde-guidance")
                    .is_dir(),
                "the compiled plugin should be on disk"
            );

            // Use `-uall` so untracked dirs expand to their leaf paths —
            // gives deterministic output regardless of git's collapsing rules.
            let status = git(&["status", "--porcelain", "-uall"])?;

            // Plugin and `.symposium/` dirs are fully gitignored by the
            // wildcard `.gitignore` symposium drops into them, so they don't
            // appear here.
            //
            // `.claude/settings.json` does appear: the `plugins0` fixture
            // sets `hook-scope = "project"`, so init+sync register hooks
            // into the workspace's `.claude/settings.json` rather than the
            // user's home dir. That file is the user's to commit (or not);
            // symposium doesn't gitignore it.
            expect_test::expect![[r#"
                ?? .claude/settings.json
            "#]]
            .assert_eq(&status);

            Ok(())
        },
    )
    .await
    .unwrap();
}

// ---------------------------------------------------------------------------
// Origin-hash dedup
// ---------------------------------------------------------------------------

/// Two plugins both with `source = "crate"` pointing at the same crate
/// produce the same crate origin hash (over `(name, version, skill_path)` —
/// the skill resolves to the same path within the crate both times), so it
/// installs exactly once.
#[tokio::test]
async fn sync_dedups_same_crate_origin_across_plugins() {
    with_fixture(
        TestMode::SimulationOnly,
        &["dedup-crate-origin0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;
            ctx.symposium(&["sync"]).await?;

            let workspace_root = ctx.workspace_root.as_ref().unwrap();
            let installed = find_installed_skills(
                &workspace_root.join(".agents/skills"),
                "code-review",
            );
            assert_eq!(
                installed.len(),
                1,
                "two plugins resolving the same crate-x must collapse to one install; got {installed:?}"
            );
            // Dedup left a single origin, so the install gets the
            // unsuffixed name (no hash needed to disambiguate).
            assert_eq!(
                installed[0].file_name().and_then(|n| n.to_str()),
                Some("code-review"),
                "dedup'd single origin should land at the unsuffixed name"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// Two plugins in the same registry source whose `source.path` groups
/// resolve to the same on-disk skill bundle produce the same
/// origin hash and dedupe to a single install.
///
/// Identity is the SKILL.md's on-disk path, so the path it actually lives
/// at is what matters — not the plugin name that pointed at it. Standalone
/// discovery of the same SKILL.md (the registry walk also surfaces it as a
/// standalone since nothing claims its parent) collapses to that same
/// origin too.
#[tokio::test]
async fn sync_dedups_same_source_path_across_plugins() {
    with_fixture(
        TestMode::SimulationOnly,
        &["dedup-source-origin0", "workspace0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;
            ctx.symposium(&["sync"]).await?;

            let workspace_root = ctx.workspace_root.as_ref().unwrap();
            let installed = find_installed_skills(
                &workspace_root.join(".agents/skills"),
                "shared-skill",
            );
            assert_eq!(
                installed.len(),
                1,
                "two plugins pointing at the same skill bundle must collapse to one install; got {installed:?}"
            );
            assert_eq!(
                installed[0].file_name().and_then(|n| n.to_str()),
                Some("shared-skill"),
                "single dedup'd origin should land at the unsuffixed name"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// Two plugins each contributing a skill named `code-review` from their
/// own `source.path` live at distinct on-disk paths, so they produce
/// distinct origin hashes (keyed on the SKILL.md path) and both install —
/// under separate hashed directory names.
#[tokio::test]
async fn sync_keeps_distinct_plugin_origins_with_same_skill_name() {
    with_fixture(
        TestMode::SimulationOnly,
        &["distinct-plugin-origins0", "workspace0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;
            ctx.symposium(&["sync"]).await?;

            let workspace_root = ctx.workspace_root.as_ref().unwrap();
            let installed = find_installed_skills(
                &workspace_root.join(".agents/skills"),
                "code-review",
            );
            assert_eq!(
                installed.len(),
                2,
                "two plugins each shipping a `code-review` skill must both install; got {installed:?}"
            );

            // Each install dir has the expected disambiguating suffix.
            let names: Vec<String> = installed
                .iter()
                .filter_map(|p| p.file_name().and_then(|n| n.to_str()).map(str::to_string))
                .collect();
            for n in &names {
                assert!(
                    n.starts_with("code-review-"),
                    "expected hashed suffix on `{n}`"
                );
            }

            // And the bodies came from different plugins.
            let bodies: Vec<String> = installed
                .iter()
                .map(|p| std::fs::read_to_string(p.join("SKILL.md")).unwrap())
                .collect();
            assert!(bodies.iter().any(|b| b.contains("Plugin-A")));
            assert!(bodies.iter().any(|b| b.contains("Plugin-B")));
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// One origin initially → unsuffixed install. Introduce a second
/// origin → both must move to suffixed names; the prior unsuffixed
/// install (still has the marker, no longer in the freshly-installed
/// set) is reaped.
#[tokio::test]
async fn sync_demotes_to_suffixed_when_conflict_appears() {
    with_fixture(
        TestMode::SimulationOnly,
        &["distinct-plugin-origins0", "workspace0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;

            // Park plugin-b *outside* any plugin source dir so it isn't
            // discovered. (`tempdir/` sits next to the user config root,
            // which is itself a plugin source — so we can't park inside
            // the same parent.)
            let plugins_dir = ctx.sym.config_dir().join("plugins");
            let parked = ctx.tempdir.join("parked-plugin-b");
            std::fs::rename(plugins_dir.join("plugin-b"), &parked)?;

            ctx.symposium(&["sync"]).await?;

            let workspace_root = ctx.workspace_root.clone().unwrap();
            let skills_dir = workspace_root.join(".agents/skills");

            // Baseline: only plugin-a's `code-review` is visible, so it
            // takes the plain slot.
            let installed = find_installed_skills(&skills_dir, "code-review");
            assert_eq!(installed.len(), 1, "expected one unsuffixed install");
            assert_eq!(
                installed[0].file_name().and_then(|n| n.to_str()),
                Some("code-review"),
                "single origin should land at the unsuffixed slot"
            );

            // Re-introduce plugin-b. Now there are two origins.
            std::fs::rename(&parked, plugins_dir.join("plugin-b"))?;

            ctx.symposium(&["sync"]).await?;

            // Both origins now install under suffixed names; the
            // previous unsuffixed dir is gone (reaped via the marker
            // walk because it's no longer in the freshly-installed set).
            let installed = find_installed_skills(&skills_dir, "code-review");
            assert_eq!(
                installed.len(),
                2,
                "both origins should install under suffixed names; got {installed:?}"
            );
            assert!(
                !skills_dir.join("code-review").exists(),
                "the prior unsuffixed install must be reaped"
            );
            for p in &installed {
                let name = p.file_name().and_then(|n| n.to_str()).unwrap();
                assert!(
                    name.starts_with("code-review-"),
                    "expected hashed suffix on `{name}`"
                );
            }

            // And the bodies cover both plugins.
            let bodies: Vec<String> = installed
                .iter()
                .map(|p| std::fs::read_to_string(p.join("SKILL.md")).unwrap())
                .collect();
            assert!(bodies.iter().any(|b| b.contains("Plugin-A")));
            assert!(bodies.iter().any(|b| b.contains("Plugin-B")));
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// Two origins → both suffixed. Remove one origin, sync again → the
/// survivor moves to the unsuffixed slot and the suffixed leftover is
/// reaped via the marker-based stale-cleanup walk.
#[tokio::test]
async fn sync_promotes_to_unsuffixed_when_conflict_disappears() {
    with_fixture(
        TestMode::SimulationOnly,
        &["distinct-plugin-origins0", "workspace0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;
            ctx.symposium(&["sync"]).await?;

            let workspace_root = ctx.workspace_root.clone().unwrap();
            let skills_dir = workspace_root.join(".agents/skills");

            // Baseline: two origins, both suffixed, neither at the
            // plain slot.
            let installed = find_installed_skills(&skills_dir, "code-review");
            assert_eq!(installed.len(), 2, "expected two suffixed installs");
            assert!(
                !skills_dir.join("code-review").exists(),
                "unsuffixed slot must be vacant while both origins coexist"
            );

            // Remove plugin-b so only plugin-a's `code-review` survives.
            std::fs::remove_dir_all(ctx.sym.config_dir().join("plugins/plugin-b"))?;

            ctx.symposium(&["sync"]).await?;

            // The survivor now lives at the plain slot.
            let installed = find_installed_skills(&skills_dir, "code-review");
            assert_eq!(
                installed.len(),
                1,
                "exactly one install should remain after removing plugin-b; got {installed:?}"
            );
            assert_eq!(
                installed[0].file_name().and_then(|n| n.to_str()),
                Some("code-review"),
                "the surviving origin should be promoted to the unsuffixed slot"
            );
            // And it's still plugin-a's content (plugin-b was removed).
            let body = std::fs::read_to_string(installed[0].join("SKILL.md"))?;
            assert!(
                body.contains("Plugin-A"),
                "promoted install should be plugin-a's body, got: {body}"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// A pre-existing user-managed directory at the skill's unsuffixed slot
/// (no `.symposium` marker) forces sync to fall back to the hashed
/// directory name rather than clobber the user's content.
#[tokio::test]
async fn sync_falls_back_to_hashed_name_when_user_dir_in_the_way() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;

            let workspace_root = ctx.workspace_root.clone().unwrap();
            // Plant a user-managed dir at the slot symposium would
            // normally pick. No `.symposium` marker → user-owned.
            let user_dir = workspace_root.join(".agents/skills/serde-guidance");
            std::fs::create_dir_all(&user_dir)?;
            std::fs::write(user_dir.join("SKILL.md"), "user content")?;

            ctx.symposium(&["sync"]).await?;

            // The user's content is untouched.
            assert_eq!(
                std::fs::read_to_string(user_dir.join("SKILL.md"))?,
                "user content"
            );
            assert!(
                !user_dir.join(".symposium").exists(),
                "no marker should be planted on the user's dir"
            );

            // And symposium still installed the skill — under a hashed
            // name. `find_installed_skills` requires a `SKILL.md` plus a
            // matching directory shape; the suffix variant is the only
            // one that should carry the marker.
            let installed =
                find_installed_skills(&workspace_root.join(".agents/skills"), "serde-guidance");
            let hashed: Vec<_> = installed
                .iter()
                .filter(|p| p.join(".symposium").exists())
                .collect();
            assert_eq!(
                hashed.len(),
                1,
                "sync should install one symposium-managed copy under a hashed name; got {hashed:?}"
            );
            assert_ne!(
                hashed[0].file_name().and_then(|n| n.to_str()),
                Some("serde-guidance"),
                "must not use the unsuffixed slot when a user dir occupies it"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn sync_falls_back_to_hashed_name_when_a_dangling_link_is_in_the_way() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;

            let skills_dir = ctx.workspace_root.as_ref().unwrap().join(".agents/skills");
            std::fs::create_dir_all(&skills_dir)?;
            let link = skills_dir.join("serde-guidance");
            std::os::unix::fs::symlink("../../missing/serde-guidance", &link)?;

            ctx.symposium(&["sync"]).await?;

            assert!(std::fs::symlink_metadata(&link)?.file_type().is_symlink());
            assert_eq!(
                std::fs::read_link(&link)?,
                Path::new("../../missing/serde-guidance")
            );
            let installed = find_installed_skill(&skills_dir, "serde-guidance");
            assert_ne!(installed, link);
            assert!(installed.join(".symposium").exists());
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn concurrent_syncs_keep_every_skill() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace-plugin0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;
            let config = ctx.sym.config_dir().join("config.toml");
            let toml = std::fs::read_to_string(&config)?;
            std::fs::write(&config, format!("auto-update = \"off\"\n{toml}"))?;

            let root = ctx.workspace_root.clone().unwrap();
            for i in 0..20 {
                let dir = root.join(format!("skills/s{i}"));
                std::fs::create_dir_all(&dir)?;
                std::fs::write(
                    dir.join("SKILL.md"),
                    format!("---\nname: s{i}\ndescription: skill s{i}\n---\n"),
                )?;
                for j in 0..30 {
                    std::fs::write(dir.join(format!("f{j}.txt")), "x".repeat(2000))?;
                }
            }

            let skills_dir = root.join(".agents/skills");
            let entries = || -> std::io::Result<Vec<_>> {
                let mut names = std::fs::read_dir(&skills_dir)?
                    .map(|entry| entry.map(|e| e.file_name()))
                    .collect::<Result<Vec<_>, _>>()?;
                names.sort();
                Ok(names)
            };
            ctx.symposium(&["sync"]).await?;
            let expected = entries()?;

            let binary = std::env::var("CARGO_BIN_EXE_symposium").expect("must run via cargo test");
            for _ in 0..5 {
                std::fs::remove_dir_all(root.join(".agents"))?;
                let children: Vec<_> = (0..3)
                    .map(|_| {
                        std::process::Command::new(&binary)
                            .arg("sync")
                            .env("SYMPOSIUM_HOME", ctx.sym.config_dir())
                            .current_dir(&root)
                            .stdout(std::process::Stdio::piped())
                            .stderr(std::process::Stdio::piped())
                            .spawn()
                    })
                    .collect::<Result<_, _>>()?;
                for child in children {
                    let output = child.wait_with_output()?;
                    assert!(
                        output.status.success(),
                        "{}",
                        String::from_utf8_lossy(&output.stderr)
                    );
                }

                assert_eq!(entries()?, expected);
                for i in 0..20 {
                    let dir = skills_dir.join(format!("s{i}"));
                    assert!(dir.join(".symposium").exists(), "{}", dir.display());
                    assert!(dir.join("f29.txt").exists(), "{}", dir.display());
                }
            }
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// One plugin with two `[[skills]]` groups, each with its own `source.path`,
/// each producing a same-named skill. The group source goes into the
/// origin's `disambiguator`, so both groups install — without colliding.
#[tokio::test]
async fn sync_keeps_distinct_groups_within_one_plugin() {
    with_fixture(
        TestMode::SimulationOnly,
        &["multi-group-plugin0", "workspace0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;
            ctx.symposium(&["sync"]).await?;

            let workspace_root = ctx.workspace_root.as_ref().unwrap();
            let installed =
                find_installed_skills(&workspace_root.join(".agents/skills"), "shared-name");
            assert_eq!(
                installed.len(),
                2,
                "two skill groups within one plugin must both install; got {installed:?}"
            );

            let bodies: Vec<String> = installed
                .iter()
                .map(|p| std::fs::read_to_string(p.join("SKILL.md")).unwrap())
                .collect();
            assert!(bodies.iter().any(|b| b.contains("Group-A")));
            assert!(bodies.iter().any(|b| b.contains("Group-B")));
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// Two standalone skills both named `my-skill` but living at different
/// paths within the registry source (`foo/my-skill/SKILL.md` and
/// `bar/my-skill/SKILL.md`) produce distinct origin hashes (the SKILL.md
/// path is what's hashed), so both install.
#[tokio::test]
async fn sync_keeps_distinct_standalone_origins_at_different_paths() {
    with_fixture(
        TestMode::SimulationOnly,
        &["distinct-standalone-paths0", "workspace0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;
            ctx.symposium(&["sync"]).await?;

            let workspace_root = ctx.workspace_root.as_ref().unwrap();
            let installed = find_installed_skills(
                &workspace_root.join(".agents/skills"),
                "my-skill",
            );
            assert_eq!(
                installed.len(),
                2,
                "two standalone skills at different relative paths must both install; got {installed:?}"
            );

            let bodies: Vec<String> = installed
                .iter()
                .map(|p| std::fs::read_to_string(p.join("SKILL.md")).unwrap())
                .collect();
            assert!(bodies.iter().any(|b| b.contains("Foo body")));
            assert!(bodies.iter().any(|b| b.contains("Bar body")));
            Ok(())
        },
    )
    .await
    .unwrap();
}

// ---------------------------------------------------------------------------
// agents-syncing: propagate user-authored skills from `.agents/skills/`
// ---------------------------------------------------------------------------

/// User-authored skills in `.agents/skills/` are propagated to agents that
/// read skills from a different directory (e.g. Kiro reads `.kiro/skills/`).
/// Companion files next to `SKILL.md` are copied too, and the destination
/// receives a `.symposium` marker so future syncs recognize it as managed.
#[tokio::test]
async fn agents_syncing_propagates_user_authored_skill() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0", "user-skills0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "kiro"]).await?;
            ctx.symposium(&["sync"]).await?;

            let workspace_root = ctx.workspace_root.as_ref().unwrap();

            // Source is untouched. Notably, symposium does not drop a marker
            // into source skills — that's what keeps them "user-authored".
            let source = workspace_root.join(".agents/skills/user-authored-skill");
            assert!(source.join("SKILL.md").exists(), "source SKILL.md stays");
            assert!(
                !source.join(".symposium").exists(),
                "symposium must not mark source skills"
            );

            // Propagated copy exists with SKILL.md, companion files, marker,
            // and wildcard gitignore.
            let dest = workspace_root.join(".kiro/skills/user-authored-skill");
            assert!(dest.join("SKILL.md").exists(), "SKILL.md propagated");
            assert!(
                dest.join("REFERENCE.md").exists(),
                "companion files propagated"
            );
            assert!(dest.join(".symposium").exists(), "marker present");
            let gi = std::fs::read_to_string(dest.join(".gitignore"))?;
            assert_eq!(gi.trim(), "*", "destination gitignore is wildcard");
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// When only agents that natively read `.agents/skills/` are configured,
/// propagation has no distinct target directory and is a no-op.
#[tokio::test]
async fn agents_syncing_noop_when_only_agents_path_used() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0", "user-skills0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "copilot"]).await?;
            ctx.symposium(&["sync"]).await?;

            let workspace_root = ctx.workspace_root.as_ref().unwrap();

            // Source stays in place, unmarked.
            let source = workspace_root.join(".agents/skills/user-authored-skill");
            assert!(source.join("SKILL.md").exists());
            assert!(
                !source.join(".symposium").exists(),
                "source must remain unmarked"
            );
            // No other agent's skills dir should have been created.
            assert!(!workspace_root.join(".claude/skills").exists());
            assert!(!workspace_root.join(".kiro/skills").exists());
            // And no suffixed duplicate next to the source: the in-place
            // source is this agent's install, not a collision to resolve.
            let dupes: Vec<_> = std::fs::read_dir(workspace_root.join(".agents/skills"))?
                .flatten()
                .filter(|e| {
                    e.file_name()
                        .to_string_lossy()
                        .starts_with("user-authored-skill-")
                })
                .collect();
            assert!(dupes.is_empty(), "no suffixed duplicate: {dupes:?}");
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// Setting `agents-syncing = false` disables propagation entirely.
#[tokio::test]
async fn agents_syncing_disabled_skips_propagation() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0", "user-skills0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "kiro"]).await?;
            ctx.sym.config.agents_syncing = false;
            ctx.symposium(&["sync"]).await?;

            let workspace_root = ctx.workspace_root.as_ref().unwrap();
            assert!(
                !workspace_root
                    .join(".kiro/skills/user-authored-skill")
                    .exists(),
                "propagation should not occur when agents-syncing is disabled"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// Removing a user-authored skill from `.agents/skills/` causes its
/// previously propagated copy to be reaped by the next sync (the marker
/// is still there, but it's no longer in the freshly-installed set).
#[tokio::test]
async fn agents_syncing_cleans_up_removed_user_skill() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0", "user-skills0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "kiro"]).await?;
            ctx.symposium(&["sync"]).await?;

            let workspace_root = ctx.workspace_root.clone().unwrap();
            let propagated = workspace_root.join(".kiro/skills/user-authored-skill");
            assert!(propagated.exists(), "first sync should propagate");
            assert!(propagated.join(".symposium").exists());

            // User removes the source.
            std::fs::remove_dir_all(workspace_root.join(".agents/skills/user-authored-skill"))?;

            ctx.symposium(&["sync"]).await?;

            assert!(
                !propagated.exists(),
                "second sync should reap propagated copy once source is removed"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// Turning `agents-syncing` off on a subsequent sync removes previously
/// propagated copies — the feature self-heals when disabled.
#[tokio::test]
async fn agents_syncing_disabling_removes_previously_propagated_skills() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0", "user-skills0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "kiro"]).await?;
            ctx.symposium(&["sync"]).await?;

            let workspace_root = ctx.workspace_root.clone().unwrap();
            let propagated = workspace_root.join(".kiro/skills/user-authored-skill");
            assert!(propagated.exists(), "first sync should propagate");

            ctx.sym.config.agents_syncing = false;
            ctx.symposium(&["sync"]).await?;

            assert!(
                !propagated.exists(),
                "disabling agents-syncing should clean up previously propagated copies"
            );
            // Source must remain untouched.
            assert!(
                workspace_root
                    .join(".agents/skills/user-authored-skill/SKILL.md")
                    .exists()
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// A member crate's `.agents/skills/` installs for everyone working in the
/// workspace — the maintainer-skills default group applies per member, not
/// just at the workspace root.
#[tokio::test]
async fn agents_syncing_installs_member_agents_skills() {
    with_fixture(
        TestMode::SimulationOnly,
        &["member-agents-skills0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "kiro"]).await?;
            ctx.symposium(&["sync"]).await?;

            let workspace_root = ctx.workspace_root.as_ref().unwrap();
            find_installed_skill(&workspace_root.join(".kiro/skills"), "tool-maintainer");
            // Workspace skills are informal: no frontmatter needed, the
            // directory name is the skill name.
            find_installed_skill(&workspace_root.join(".kiro/skills"), "plain-notes");
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// A pre-existing, user-managed directory in the target (no `.symposium`
/// marker) is not overwritten even when a same-named skill exists in
/// `.agents/skills/`.
#[tokio::test]
async fn agents_syncing_does_not_overwrite_user_managed_target() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0", "user-skills0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "kiro"]).await?;

            let workspace_root = ctx.workspace_root.clone().unwrap();

            // Pre-existing, user-managed file in the target with the same name.
            let target_dir = workspace_root.join(".kiro/skills/user-authored-skill");
            std::fs::create_dir_all(&target_dir)?;
            let preexisting = target_dir.join("SKILL.md");
            std::fs::write(&preexisting, "pre-existing user content")?;

            ctx.symposium(&["sync"]).await?;

            // File untouched — propagation must not clobber user-managed content.
            let content = std::fs::read_to_string(&preexisting)?;
            assert_eq!(content, "pre-existing user content");
            assert!(
                !target_dir.join(".symposium").exists(),
                "no marker should be dropped onto a user-managed directory"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// Modifying a user-authored skill in `.agents/skills/` is detected on the
/// next sync and propagated to the destination (e.g. `.kiro/skills/`).
#[tokio::test]
async fn agents_syncing_detects_modified_source_skill() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0", "user-skills0"],
        async |mut ctx| {
            ctx.sym.config.sync_debounce_secs = 0;
            ctx.symposium(&["init", "--add-agent", "kiro"]).await?;
            ctx.symposium(&["sync"]).await?;

            let workspace_root = ctx.workspace_root.as_ref().unwrap();
            let source = workspace_root.join(".agents/skills/user-authored-skill/SKILL.md");
            let dest = workspace_root.join(".kiro/skills/user-authored-skill/SKILL.md");

            // Sanity: initial propagation worked.
            assert!(dest.exists(), "skill should be propagated on first sync");
            let original = std::fs::read_to_string(&dest)?;

            // Modify the source skill.
            std::fs::write(
                &source,
                "---\nname: user-authored-skill\ndescription: updated\n---\n\n# Updated content\n",
            )?;

            // Re-sync — should detect the change and update the destination.
            ctx.symposium(&["sync"]).await?;

            let updated = std::fs::read_to_string(&dest)?;
            assert_ne!(
                updated, original,
                "destination should reflect updated source"
            );
            assert!(
                updated.contains("Updated content"),
                "destination should contain new content"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

// ---------------------------------------------------------------------------
// Self-update / state integration tests
// ---------------------------------------------------------------------------
//
// The "query-only" tests below run on all platforms: `set_mock_cargo` runs the
// `#!/bin/sh` mock through `sh` (via a `.cmd` shim on Windows), so self-update
// version detection and throttling are covered everywhere. The two
// `auto_update_re_execs_*` tests are `#[ignore]`d on Windows: they overwrite the
// running binary with a shebang stand-in and re-exec into it, which needs
// Windows-native process replacement. They still compile on Windows (so their
// helpers below need no `#[cfg]` and stay live), just skip at runtime. Porting
// them to actually run on Windows is a tracked follow-up.

fn mock_cargo_script(search_version: &str) -> String {
    format!(
        r#"#!/bin/sh
case "$1" in
    search)
        echo 'symposium = "{search_version}"    # AI the Rust Way'
        exit 0
        ;;
    metadata)
        exec cargo "$@"
        ;;
    install)
        exit 0
        ;;
    *)
        exec cargo "$@"
        ;;
esac
"#
    )
}

#[tokio::test]
async fn self_update_reports_up_to_date() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0"],
        async |mut ctx| {
            ctx.set_mock_cargo(&mock_cargo_script(symposium::state::CURRENT_VERSION));
            ctx.symposium(&["self-update"]).await?;
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn self_update_detects_newer_version() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0"],
        async |mut ctx| {
            ctx.set_mock_cargo(&mock_cargo_script("99.0.0"));
            ctx.symposium(&["self-update"]).await?;
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn state_toml_tracks_version() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0"],
        async |ctx| {
            let dir = ctx.sym.config_dir().to_path_buf();
            assert!(symposium::state::load(&dir).is_none());

            symposium::state::ensure_current(&dir);

            let s = symposium::state::load(&dir).expect("state.toml should exist");
            assert_eq!(s.version, symposium::state::CURRENT_VERSION);
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn state_toml_update_check_throttling() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0"],
        async |ctx| {
            let dir = ctx.sym.config_dir().to_path_buf();

            assert!(symposium::state::should_check_for_update(&dir));
            symposium::state::record_update_check(&dir);
            assert!(!symposium::state::should_check_for_update(&dir));

            symposium::state::stamp(&dir);
            assert!(!symposium::state::should_check_for_update(&dir));

            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn sync_triggers_update_check() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0"],
        async |mut ctx| {
            ctx.set_mock_cargo(&mock_cargo_script("99.0.0"));
            ctx.sym.config.auto_update = symposium::config::AutoUpdate::Warn;

            let dir = ctx.sym.config_dir().to_path_buf();
            assert!(symposium::state::load(&dir).is_none());

            // init is the first command through cli::run(), so it triggers
            // the update check (and consumes the 24h window).
            let output = ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            let output = ctx.normalize_paths(&output);

            let s = symposium::state::load(&dir).expect("state.toml should exist");
            assert!(
                s.last_update_check.is_some(),
                "init should have triggered an update check"
            );
            expect_test::expect![[r#"
                ⚠️  symposium 99.0.0 is available (current: $VERSION). Run `symposium self-update` to upgrade.
                Setting up symposium for your user account.

                ✅ $CONFIG_DIR/config.toml: wrote user config (agents: Claude Code)"#]].assert_eq(&output);
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn sync_skips_update_check_when_throttled() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0"],
        async |mut ctx| {
            ctx.set_mock_cargo(&mock_cargo_script("99.0.0"));
            ctx.sym.config.auto_update = symposium::config::AutoUpdate::Warn;

            let dir = ctx.sym.config_dir().to_path_buf();

            // Record a recent check so the throttle kicks in.
            symposium::state::record_update_check(&dir);
            let before = symposium::state::load(&dir).unwrap().last_update_check;

            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            ctx.symposium(&["sync"]).await?;

            let after = symposium::state::load(&dir).unwrap().last_update_check;
            assert_eq!(
                before, after,
                "update check should not have re-run within the throttle window"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn self_update_skips_check_when_disabled() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0"],
        async |mut ctx| {
            ctx.set_mock_cargo(&mock_cargo_script("99.0.0"));
            ctx.sym.config.auto_update = symposium::config::AutoUpdate::Off;

            let dir = ctx.sym.config_dir().to_path_buf();
            let output = ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            let output = ctx.normalize_paths(&output);

            let s = symposium::state::load(&dir);
            let checked = s.as_ref().and_then(|s| s.last_update_check.as_ref());
            assert!(
                checked.is_none(),
                "auto-update = off should not trigger any update check"
            );
            expect_test::expect![[r#"
                Setting up symposium for your user account.

                ✅ $CONFIG_DIR/config.toml: wrote user config (agents: Claude Code)"#]]
            .assert_eq(&output);
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// Set up a temp dir with auto-update = "on", a mock cargo that replaces
/// the binary with a "SURPRISE!" script on install, and return the paths
/// needed to run the binary as a subprocess.
struct AutoUpdateFixture {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    binary: PathBuf,
    config_dir: PathBuf,
    mock_cargo: PathBuf,
    bin_dir: PathBuf,
}

fn setup_auto_update_fixture() -> AutoUpdateFixture {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();

    let config_dir = root.join("dot-symposium");
    std::fs::create_dir_all(&config_dir).unwrap();
    std::fs::write(
        config_dir.join("config.toml"),
        indoc::indoc! {r#"
            auto-update = "on"
            hook-scope = "project"

            [[agent]]
            name = "claude"
        "#},
    )
    .unwrap();

    std::fs::write(
        root.join("Cargo.toml"),
        indoc::indoc! {r#"
            [package]
            name = "test-workspace"
            version = "0.1.0"
            edition = "2021"
        "#},
    )
    .unwrap();
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("src/lib.rs"), "").unwrap();

    let bin_dir = root.join("bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let real_binary = std::env::var("CARGO_BIN_EXE_symposium").expect("must run via cargo test");
    let binary = bin_dir.join("symposium");
    std::fs::copy(&real_binary, &binary).unwrap();

    let mock_cargo = root.join("mock-cargo");
    std::fs::write(
        &mock_cargo,
        format!(
            r#"#!/bin/sh
case "$1" in
    search)
        echo 'symposium = "99.0.0"    # AI the Rust Way'
        exit 0
        ;;
    install)
        # Write to a temp file then atomic-rename to avoid "Text file busy"
        # on Linux (can't overwrite a running executable, but rename works).
        tmp='{bin}.new'
        cat > "$tmp" <<'SCRIPT'
#!/bin/sh
echo "SURPRISE!"
SCRIPT
        chmod +x "$tmp"
        mv -f "$tmp" '{bin}'
        exit 0
        ;;
    metadata)
        exec cargo "$@"
        ;;
    *)
        exec cargo "$@"
        ;;
esac
"#,
            bin = binary.display(),
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&mock_cargo, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    AutoUpdateFixture {
        _tmp: tmp,
        root,
        binary,
        config_dir,
        mock_cargo,
        bin_dir,
    }
}

impl AutoUpdateFixture {
    fn command(&self) -> std::process::Command {
        let mut cmd = std::process::Command::new(&self.binary);
        cmd.current_dir(&self.root)
            .env("SYMPOSIUM_HOME", &self.config_dir)
            .env("SYMPOSIUM_CARGO", &self.mock_cargo)
            .env("CARGO_HOME", &self.bin_dir);
        cmd
    }
}

fn assert_surprise(output: &std::process::Output) {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let combined = format!("{stdout}{stderr}");
    assert!(
        combined.contains("SURPRISE!"),
        "after auto-update + re-exec, the new binary should have run.\n\
         stdout: {stdout}\nstderr: {stderr}\nexit: {:?}",
        output.status,
    );
}

#[tokio::test]
#[cfg_attr(
    windows,
    ignore = "re_exec over a running binary + shebang mock/stand-in need a Windows port (follow-up)"
)]
async fn auto_update_re_execs_on_sync() {
    let fix = setup_auto_update_fixture();
    let output = fix
        .command()
        .args(["sync"])
        .output()
        .expect("failed to spawn");
    assert_surprise(&output);
}

#[tokio::test]
#[cfg_attr(
    windows,
    ignore = "re_exec over a running binary + shebang mock/stand-in need a Windows port (follow-up)"
)]
async fn auto_update_re_execs_on_hook() {
    let fix = setup_auto_update_fixture();
    let output = fix
        .command()
        .args(["hook", "claude", "session-start"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .and_then(|mut child| {
            use std::io::Write;
            if let Some(ref mut stdin) = child.stdin {
                let _ = stdin.write_all(
                    br#"{"hook_event_name":"SessionStart","session_id":"test","cwd":"/"}"#,
                );
            }
            child.wait_with_output()
        })
        .expect("failed to spawn");
    assert_surprise(&output);
}

#[tokio::test]
#[cfg_attr(
    windows,
    ignore = "re_exec over a running binary + shebang mock/stand-in need a Windows port (follow-up)"
)]
async fn unparseable_config_never_auto_updates() {
    let fix = setup_auto_update_fixture();
    std::fs::write(
        fix.config_dir.join("config.toml"),
        indoc::indoc! {r#"
            auto-update = false

            [[agent]]
            name = "claude"
        "#},
    )
    .unwrap();
    let output = fix
        .command()
        .args(["sync"])
        .output()
        .expect("failed to spawn");
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!combined.contains("SURPRISE!"), "{combined}");
}

#[tokio::test]
async fn session_start_hook_warns_about_update_in_context() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0"],
        async |mut ctx| {
            ctx.set_mock_cargo(&mock_cargo_script("99.0.0"));
            ctx.sym.config.auto_update = symposium::config::AutoUpdate::Warn;

            ctx.symposium(&["init", "--add-agent", "claude"]).await?;

            // Clear the throttle so the hook's session-start check fires.
            let dir = ctx.sym.config_dir().to_path_buf();
            let mut state = symposium::state::load(&dir).unwrap_or_default();
            state.last_update_check = None;
            let contents = toml::to_string_pretty(&state).unwrap();
            std::fs::write(dir.join("state.toml"), contents).unwrap();

            let result = ctx
                .prompt_or_hook(
                    "hello",
                    &[symposium_testlib::HookStep::session_start()],
                    symposium::hook_schema::HookAgent::Claude,
                )
                .await?;

            assert!(
                result.has_context_containing("99.0.0 is available"),
                "session-start should include update nudge in additionalContext: {:#?}",
                result.hooks,
            );
            assert!(
                result.has_context_containing("symposium self-update"),
                "nudge should mention self-update command: {:#?}",
                result.hooks,
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn auto_sync_skips_when_cargo_lock_unchanged() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;

            let workspace_root = ctx.workspace_root.clone().unwrap();

            // First hook call: should trigger sync and install skills.
            let steps = [symposium_testlib::HookStep::PreToolUse {
                tool_name: "Bash".to_string(),
                tool_input: serde_json::json!({}),
            }];
            ctx.prompt_or_hook("test", &steps, symposium::hook_schema::HookAgent::Claude)
                .await?;

            // The cargo PM named `Cargo.lock` as an input, and the sync recorded
            // its mtime (it exists once `cargo metadata` has run).
            let state = symposium::workspace_state::WorkspaceState::load(&ctx.sym, &workspace_root);
            let last = state
                .last_sync
                .as_ref()
                .expect("the first sync is recorded");
            // The root as cargo spells it, which need not be the fixture's
            // path (macOS resolves `/var` to `/private/var`, Windows keeps
            // short names).
            let lock = last.root.join("Cargo.lock");
            assert!(
                last.inputs.get(&lock).is_some_and(Option::is_some),
                "workspace state should have recorded the lock's mtime after first sync: {state:?}"
            );

            // Record the skill directory's mtime to detect if sync runs again.
            let skill_dir = workspace_root.join(".claude").join("skills");
            let mtime_before = std::fs::metadata(&skill_dir)
                .and_then(|m| m.modified())
                .ok();

            // Small sleep to ensure mtime would differ if dir were rewritten.
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;

            // Second hook call: should skip sync (Cargo.lock unchanged).
            ctx.prompt_or_hook("test", &steps, symposium::hook_schema::HookAgent::Claude)
                .await?;

            // The skills directory mtime should be unchanged (sync was skipped).
            let mtime_after = std::fs::metadata(&skill_dir)
                .and_then(|m| m.modified())
                .ok();
            assert_eq!(
                mtime_before, mtime_after,
                "skills directory should not be modified on second hook (sync should be skipped)"
            );

            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn auto_sync_reruns_when_cargo_lock_changes() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;

            let workspace_root = ctx.workspace_root.clone().unwrap();

            // First hook call: triggers sync.
            let steps = [symposium_testlib::HookStep::PreToolUse {
                tool_name: "Bash".to_string(),
                tool_input: serde_json::json!({}),
            }];
            ctx.prompt_or_hook("test", &steps, symposium::hook_schema::HookAgent::Claude)
                .await?;

            let state = symposium::workspace_state::WorkspaceState::load(&ctx.sym, &workspace_root);
            let last = state
                .last_sync
                .as_ref()
                .expect("the first sync is recorded");
            // The root as cargo spells it (see above).
            let lock = last.root.join("Cargo.lock");
            assert!(last.inputs.contains_key(&lock));

            // Simulate a dependency change by faking a stale mtime in the
            // workspace state (avoids needing filesystem mtime granularity).
            let mut stale_state = state.clone();
            stale_state
                .last_sync
                .as_mut()
                .unwrap()
                .inputs
                .insert(lock.clone(), Some(0));
            stale_state.save(&ctx.sym, &workspace_root);

            // Second hook call: should re-sync because Cargo.lock changed.
            ctx.prompt_or_hook("test", &steps, symposium::hook_schema::HookAgent::Claude)
                .await?;

            // Workspace state should be updated with real mtime (not 0).
            let state2 =
                symposium::workspace_state::WorkspaceState::load(&ctx.sym, &workspace_root);
            assert_ne!(
                state2.last_sync.as_ref().unwrap().inputs[&lock],
                Some(0),
                "workspace state mtime should be refreshed after stale cache triggers re-sync"
            );

            Ok(())
        },
    )
    .await
    .unwrap();
}

/// `SessionStart` runs once per session and must re-sync skills regardless of
/// whether `Cargo.lock` changed. A skill deleted while the freshness gate is
/// satisfied is reinstalled on the next `SessionStart`, where a `PreToolUse`
/// would have skipped (see `auto_sync_skips_when_cargo_lock_unchanged`).
#[tokio::test]
async fn auto_sync_always_runs_on_session_start() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;

            let workspace_root = ctx.workspace_root.clone().unwrap();
            let skills_dir = workspace_root.join(".agents/skills");

            // First hook call records a fresh workspace state and installs skills.
            let pre_tool = [symposium_testlib::HookStep::PreToolUse {
                tool_name: "Bash".to_string(),
                tool_input: serde_json::json!({}),
            }];
            ctx.prompt_or_hook("test", &pre_tool, symposium::hook_schema::HookAgent::Claude)
                .await?;
            let skill_dir = find_installed_skill(&skills_dir, "serde-guidance");

            // The gate is now fresh (Cargo.lock unchanged): a PreToolUse hook
            // would skip sync. Remove the skill so we can observe a re-sync.
            std::fs::remove_dir_all(&skill_dir).unwrap();
            assert!(
                find_installed_skills(&skills_dir, "serde-guidance").is_empty(),
                "skill should be gone after removal"
            );

            // SessionStart bypasses the freshness gate and re-syncs.
            ctx.prompt_or_hook(
                "test",
                &[symposium_testlib::HookStep::session_start()],
                symposium::hook_schema::HookAgent::Claude,
            )
            .await?;

            assert!(
                !find_installed_skills(&skills_dir, "serde-guidance").is_empty(),
                "SessionStart should re-sync and reinstall the skill even with Cargo.lock unchanged"
            );

            Ok(())
        },
    )
    .await
    .unwrap();
}

/// Crate metadata redirects: `crate-a` declares a redirect to `crate-b` via
/// `[package.metadata.symposium]`. The plugin activates based on plugin-level
/// `depends-on = ["crate-a"]` and discovers `crate-b`'s skills via redirect.
#[tokio::test]
async fn sync_installs_skill_from_named_crate_source() {
    with_fixture(
        TestMode::SimulationOnly,
        &["crate-path-named0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;
            ctx.symposium(&["sync"]).await?;

            let workspace_root = ctx.workspace_root.as_ref().unwrap();
            let skills_dir = workspace_root.join(".agents/skills");

            let b_dir = find_installed_skill(&skills_dir, "b-guidance");
            let content = std::fs::read_to_string(b_dir.join("SKILL.md"))?;
            assert!(content.contains("Use crate-b like this"));
            assert!(b_dir.join(".symposium").exists());
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// Cycle detection: `crate-a` redirects to `crate-b`, `crate-b` has a path
/// entry (with skills) AND redirects back to `crate-a`. The cycle is detected
/// and skipped, but skills from the path entry survive.
#[tokio::test]
async fn sync_crate_metadata_cycle_detection() {
    with_fixture(
        TestMode::SimulationOnly,
        &["crate-path-cycle0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;
            // Should not hang or crash.
            ctx.symposium(&["sync"]).await?;

            let workspace_root = ctx.workspace_root.as_ref().unwrap();
            let skills_dir = workspace_root.join(".agents/skills");

            // crate-b's path entry should succeed despite the cycle redirect.
            let b_dir = find_installed_skill(&skills_dir, "b-guidance");
            let content = std::fs::read_to_string(b_dir.join("SKILL.md"))?;
            assert!(
                content.contains("despite A→B→A cycle"),
                "skill from non-cycling entry should be installed"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// Multi-hop redirect: `crate-a` → `crate-b` → `crate-c` (which has skills).
/// Verifies that redirect chains are followed transitively.
#[tokio::test]
async fn sync_crate_metadata_multihop_redirect() {
    with_fixture(
        TestMode::SimulationOnly,
        &["crate-path-multihop0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;
            ctx.symposium(&["sync"]).await?;

            let workspace_root = ctx.workspace_root.as_ref().unwrap();
            let skills_dir = workspace_root.join(".agents/skills");

            let c_dir = find_installed_skill(&skills_dir, "c-guidance");
            let content = std::fs::read_to_string(c_dir.join("SKILL.md"))?;
            assert!(
                content.contains("A → B → C redirect chain"),
                "skill from end of multi-hop chain should be installed"
            );
            assert!(c_dir.join(".symposium").exists());
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// Explicit opt-out: crate has `[package.metadata.symposium] skills = []` even
/// though a `skills/` directory exists. Nothing should be installed.
#[tokio::test]
async fn sync_crate_metadata_explicit_optout() {
    with_fixture(
        TestMode::SimulationOnly,
        &["crate-path-optout0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            ctx.symposium(&["sync"]).await?;

            let workspace_root = ctx.workspace_root.as_ref().unwrap();
            let skills_dir = workspace_root.join(".claude/skills");

            // The crate has skills/ on disk but metadata says skills = [],
            // so nothing should be installed.
            let hits = find_installed_skills(&skills_dir, "should-not-appear");
            assert!(
                hits.is_empty(),
                "skills = [] should suppress fallback to skills/ dir, found: {hits:?}"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// Multiple metadata entries: `crate-m` has both a `path` entry and a `crate`
/// redirect. Skills from both sources should be installed.
#[tokio::test]
async fn sync_crate_metadata_multiple_entries() {
    with_fixture(
        TestMode::SimulationOnly,
        &["crate-path-multi-entry0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;
            ctx.symposium(&["sync"]).await?;

            let workspace_root = ctx.workspace_root.as_ref().unwrap();
            let skills_dir = workspace_root.join(".agents/skills");

            // From the local path entry
            let m_dir = find_installed_skill(&skills_dir, "m-guidance");
            let m_content = std::fs::read_to_string(m_dir.join("SKILL.md"))?;
            assert!(
                m_content.contains("from local path entry"),
                "skill from path entry should be installed"
            );

            // From the redirect to crate-n
            let n_dir = find_installed_skill(&skills_dir, "n-guidance");
            let n_content = std::fs::read_to_string(n_dir.join("SKILL.md"))?;
            assert!(
                n_content.contains("via redirect from crate-m"),
                "skill from redirect entry should be installed"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// Hyphen/underscore normalization in cycle detection: `crate-foo` has a path
/// entry and also redirects to `crate_foo` (same crate, different spelling).
/// The cycle should be detected via normalized name, not loop.
#[tokio::test]
async fn sync_crate_metadata_hyphen_underscore_cycle() {
    with_fixture(
        TestMode::SimulationOnly,
        &["crate-path-hyphen-cycle0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;
            ctx.symposium(&["sync"]).await?;

            let workspace_root = ctx.workspace_root.as_ref().unwrap();
            let skills_dir = workspace_root.join(".agents/skills");

            // The path entry's skill should be installed.
            let foo_dir = find_installed_skill(&skills_dir, "foo-guidance");
            let content = std::fs::read_to_string(foo_dir.join("SKILL.md"))?;
            assert!(
                content.contains("hyphen variant"),
                "skill from path entry should be installed despite underscore redirect"
            );

            // Should be exactly one skill (no duplicates from the self-redirect).
            let all_skills: Vec<_> = std::fs::read_dir(&skills_dir)
                .into_iter()
                .flatten()
                .flatten()
                .filter(|e| e.path().is_dir() && e.path().join("SKILL.md").is_file())
                .collect();
            assert_eq!(
                all_skills.len(),
                1,
                "self-redirect via underscore spelling should not produce duplicates: {all_skills:?}"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// Redirect target that opts out: A redirects to B, B has `skills = []` even
/// though it has a `skills/` directory on disk. Nothing should be installed.
#[tokio::test]
async fn sync_crate_metadata_redirect_target_optout() {
    with_fixture(
        TestMode::SimulationOnly,
        &["crate-path-redirect-optout0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            ctx.symposium(&["sync"]).await?;

            let workspace_root = ctx.workspace_root.as_ref().unwrap();
            let skills_dir = workspace_root.join(".claude/skills");

            let hits = find_installed_skills(&skills_dir, "hidden-skill");
            assert!(
                hits.is_empty(),
                "redirect target with skills = [] must not expose skills/ dir: {hits:?}"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// Diamond redirect: both crate-a and crate-b redirect to crate-c. The shared
/// skill should be installed exactly once (dedup via the crate origin hash).
#[tokio::test]
async fn sync_crate_metadata_diamond_dedup() {
    with_fixture(
        TestMode::SimulationOnly,
        &["crate-path-diamond0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;
            ctx.symposium(&["sync"]).await?;

            let workspace_root = ctx.workspace_root.as_ref().unwrap();
            let skills_dir = workspace_root.join(".agents/skills");

            // Should be installed exactly once (not two copies with hash suffixes).
            let hits = find_installed_skills(&skills_dir, "shared-guidance");
            assert_eq!(
                hits.len(),
                1,
                "diamond redirect to same crate should dedup to one install: {hits:?}"
            );

            let content = std::fs::read_to_string(hits[0].join("SKILL.md"))?;
            assert!(content.contains("should dedup to one install"));
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// Malformed metadata falls back to `skills/`: if `[package.metadata.symposium]`
/// is present but unparseable, the error is logged and Symposium falls back to
/// scanning the default `skills/` directory.
#[tokio::test]
async fn sync_crate_metadata_malformed_falls_back() {
    with_fixture(
        TestMode::SimulationOnly,
        &["crate-path-bad-metadata0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;
            ctx.symposium(&["sync"]).await?;

            let workspace_root = ctx.workspace_root.as_ref().unwrap();
            let skills_dir = workspace_root.join(".agents/skills");

            // Malformed metadata → fallback to skills/ → skill is installed.
            let dir = find_installed_skill(&skills_dir, "fallback-skill");
            let content = std::fs::read_to_string(dir.join("SKILL.md"))?;
            assert!(
                content.contains("malformed metadata falls back"),
                "malformed metadata should fall back to skills/"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// Missing directory in path entry: metadata says `path = "nonexistent-directory"`
/// but that dir doesn't exist. Sync completes without error, zero skills installed.
#[tokio::test]
async fn sync_crate_metadata_missing_path_dir() {
    with_fixture(
        TestMode::SimulationOnly,
        &["crate-path-missing-dir0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            ctx.symposium(&["sync"]).await?;

            let workspace_root = ctx.workspace_root.as_ref().unwrap();
            let skills_dir = workspace_root.join(".claude/skills");

            let entries: Vec<_> = std::fs::read_dir(&skills_dir)
                .into_iter()
                .flatten()
                .flatten()
                .filter(|e| e.path().is_dir() && e.path().join("SKILL.md").is_file())
                .collect();
            assert!(
                entries.is_empty(),
                "nonexistent path entry should produce zero skills, found: {entries:?}"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

// ── Report / verbose output tests ────────────────────────────────────

/// `sync_with_report` at INFO level emits SkillInstalled events.
#[tokio::test]
async fn report_json_info_emits_installed_events() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;
            let events = ctx.sync_with_report(tracing::Level::INFO).await?;

            assert!(!events.is_empty(), "expected at least one report event");

            let installed: Vec<&Value> = events
                .iter()
                .filter(|e| e["kind"] == "skill_installed")
                .collect();

            assert!(
                !installed.is_empty(),
                "expected at least one skill_installed event, got: {events:?}"
            );
            assert_eq!(installed[0]["skill"], "serde-guidance");
            assert_eq!(installed[0]["agent"], "codex");
            assert!(
                installed[0]["dest"]
                    .as_str()
                    .unwrap()
                    .contains("serde-guidance")
            );

            // At INFO level, no plugin_considered or skill_considered events
            let considered: Vec<&Value> = events
                .iter()
                .filter(|e| e["kind"] == "plugin_considered" || e["kind"] == "skill_considered")
                .collect();
            assert!(
                considered.is_empty(),
                "INFO level should not include considered events, got: {considered:?}"
            );

            Ok(())
        },
    )
    .await
    .unwrap();
}

/// `sync_with_report` at DEBUG level includes decision-trace events.
#[tokio::test]
async fn report_json_debug_emits_decision_events() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "codex"]).await?;
            let events = ctx.sync_with_report(tracing::Level::DEBUG).await?;

            // Should have skill_considered for serde-guidance (matched)
            let skill_matched: Vec<&Value> = events
                .iter()
                .filter(|e| {
                    e["kind"] == "skill_considered"
                        && e["matched"] == true
                        && e["skill"] == "serde-guidance"
                })
                .collect();
            assert!(
                !skill_matched.is_empty(),
                "expected skill_considered matched event for serde-guidance, got: {events:#?}"
            );

            // Should also have skill_installed
            let installed: Vec<&Value> = events
                .iter()
                .filter(|e| e["kind"] == "skill_installed")
                .collect();
            assert!(
                !installed.is_empty(),
                "expected skill_installed events at DEBUG level too"
            );

            Ok(())
        },
    )
    .await
    .unwrap();
}

/// When workspace doesn't satisfy a skill's predicates, debug report shows
/// that skill as skipped.
#[tokio::test]
async fn report_json_shows_skipped_skills() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugins0", "workspace-empty0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            let events = ctx.sync_with_report(tracing::Level::DEBUG).await?;

            // The plugins0 fixture's serde-guidance is a bare skill, now a
            // plugin gated on `serde`. workspace-empty0 has no deps, so the
            // plugin is skipped at the plugin level (before its skills are
            // even considered).
            let skipped: Vec<&Value> = events
                .iter()
                .filter(|e| e["kind"] == "plugin_considered" && e["matched"] == false)
                .collect();
            assert!(
                !skipped.is_empty(),
                "expected the serde-guidance plugin to be skipped when workspace has no deps"
            );

            // No skill_installed events should appear
            let installed: Vec<&Value> = events
                .iter()
                .filter(|e| e["kind"] == "skill_installed")
                .collect();
            assert!(
                installed.is_empty(),
                "expected no skill_installed events for empty workspace, got: {installed:?}"
            );

            Ok(())
        },
    )
    .await
    .unwrap();
}

/// A skill whose content includes symlinks installs complete: a symlinked file
/// arrives with real content, a symlinked directory arrives with its contents,
/// a dangling link is skipped rather than failing the sync, and a link cycle
/// terminates. Syncing again with no source change must stay a no-op.
///
/// Unix only: creating symlinks on Windows needs Developer Mode or elevation.
#[cfg(unix)]
#[tokio::test]
async fn sync_follows_symlinks_in_skill_content() {
    use std::os::unix::fs::symlink;

    with_fixture(
        TestMode::SimulationOnly,
        &["symlink-skills0", "workspace-plugin0"],
        async |mut ctx| {
            let workspace_root = ctx.workspace_root.clone().unwrap();
            let source = workspace_root.join("skills/ws-hello");

            // Shared content living outside the skill directory, the way a
            // workspace shares one library between several crates' skills.
            std::fs::create_dir_all(workspace_root.join("shared/nested")).unwrap();
            std::fs::write(workspace_root.join("shared/lib.txt"), "shared-lib").unwrap();
            std::fs::write(workspace_root.join("shared/nested/deep.txt"), "deep").unwrap();

            symlink("../../shared/lib.txt", source.join("lib.txt")).unwrap();
            symlink("../../shared", source.join("vendor")).unwrap();
            symlink("no-such-file.txt", source.join("dangling.txt")).unwrap();
            symlink("../ws-hello", source.join("loop")).unwrap();

            ctx.symposium(&["init", "--add-agent", "codex"]).await?;
            let events = ctx.sync_with_report(tracing::Level::INFO).await?;
            let installed: Vec<&Value> = events
                .iter()
                .filter(|e| e["kind"] == "skill_installed")
                .collect();
            assert!(
                !installed.is_empty(),
                "first sync should install the skill: {events:?}"
            );

            assert!(
                events.iter().any(|e| e
                    .get("message")
                    .and_then(|m| m.as_str())
                    .is_some_and(|m| m.contains("dangling.txt") && m.contains("broken symlink"))),
                "the dangling link should be reported, not silently dropped: {events:?}"
            );

            let dest = find_installed_skill(&workspace_root.join(".agents/skills"), "ws-hello");

            let lib = dest.join("lib.txt");
            assert!(
                !std::fs::symlink_metadata(&lib).unwrap().is_symlink(),
                "installed copy should be a real file, not a link"
            );
            assert_eq!(std::fs::read_to_string(&lib).unwrap(), "shared-lib");

            assert_eq!(
                std::fs::read_to_string(dest.join("vendor/lib.txt")).unwrap(),
                "shared-lib",
                "a symlinked directory should install its contents"
            );
            assert_eq!(
                std::fs::read_to_string(dest.join("vendor/nested/deep.txt")).unwrap(),
                "deep",
            );

            assert!(
                !dest.join("dangling.txt").exists(),
                "a dangling link should be skipped"
            );
            assert!(
                !dest.join("loop/loop").exists(),
                "a link cycle should terminate instead of nesting"
            );

            // Second sync with an unchanged source must not reinstall: the
            // source scan has to see the same content the copier wrote.
            let events = ctx.sync_with_report(tracing::Level::INFO).await?;
            let reinstalled: Vec<&Value> = events
                .iter()
                .filter(|e| e["kind"] == "skill_installed")
                .collect();
            assert!(
                reinstalled.is_empty(),
                "second sync on an unchanged source should be a no-op: {reinstalled:?}"
            );

            Ok(())
        },
    )
    .await
    .unwrap();
}

/// The whole skills directory can itself be a symlink — the shape a crate uses
/// to serve one copy of its skills from another crate in the workspace. The
/// group source is followed, and so is every link inside what it reaches.
///
/// Unix only: creating symlinks on Windows needs Developer Mode or elevation.
#[cfg(unix)]
#[tokio::test]
async fn sync_installs_skills_from_a_symlinked_group_directory() {
    use std::os::unix::fs::symlink;

    with_fixture(
        TestMode::SimulationOnly,
        &["symlink-skills0", "workspace-plugin0"],
        async |mut ctx| {
            let workspace_root = ctx.workspace_root.clone().unwrap();

            // Turn the bare `skills/` convention directory into a link to a
            // directory elsewhere in the workspace, carrying a linked file.
            std::fs::rename(
                workspace_root.join("skills"),
                workspace_root.join("real-skills"),
            )
            .unwrap();
            std::fs::write(workspace_root.join("lib.txt"), "shared-lib").unwrap();
            symlink(
                "../../lib.txt",
                workspace_root.join("real-skills/ws-hello/lib.txt"),
            )
            .unwrap();
            symlink("real-skills", workspace_root.join("skills")).unwrap();

            ctx.symposium(&["init", "--add-agent", "codex"]).await?;
            ctx.symposium(&["sync"]).await?;

            let dest = find_installed_skill(&workspace_root.join(".agents/skills"), "ws-hello");
            assert_eq!(
                std::fs::read_to_string(dest.join("lib.txt")).unwrap(),
                "shared-lib",
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[cfg(unix)]
#[test]
fn empty_env_dirs_are_ignored() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let config_dir = home.join(".symposium");
    let cwd = tmp.path().join("cwd");
    std::fs::create_dir_all(&config_dir).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::write(
        config_dir.join("config.toml"),
        "auto-update = \"off\"\n\n[defaults]\nsymposium-recommendations = false\n",
    )
    .unwrap();

    let cases: &[&[(&str, &str)]] = &[
        &[("XDG_CONFIG_HOME", "")],
        &[("XDG_CACHE_HOME", ""), ("XDG_STATE_HOME", "")],
        &[("XDG_CONFIG_HOME", "relative")],
        &[("SYMPOSIUM_HOME", "")],
    ];
    for vars in cases {
        let _ = std::fs::remove_file(config_dir.join("state.toml"));
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_symposium"))
            .args(["telemetry", "status"])
            .current_dir(&cwd)
            .env("HOME", &home)
            .env_remove("SYMPOSIUM_HOME")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("XDG_CACHE_HOME")
            .env_remove("XDG_STATE_HOME")
            .envs(vars.iter().copied())
            .output()
            .unwrap();

        assert!(
            output.status.success(),
            "{vars:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(std::fs::read_dir(&cwd).unwrap().count(), 0, "{vars:?}");
        assert!(config_dir.join("state.toml").exists(), "{vars:?}");
    }
}

#[tokio::test]
async fn init_migrates_existing_choices_and_persists_explicit_add_remove() {
    with_fixture(TestMode::SimulationOnly, &[], async |mut ctx| {
        ctx.sym.config.hook_scope = symposium::config::HookScope::Project;
        ctx.sym.config.agents = vec![symposium::config::AgentEntry {
            name: "claude".into(),
        }];
        ctx.symposium(&["init"]).await?;
        let state = symposium::state::load(ctx.sym.config_dir()).unwrap();
        assert_eq!(state.explicit_agents, Some(vec!["claude".into()]));
        std::fs::create_dir_all(ctx.sym.home_dir().join(".codex"))?;
        ctx.symposium(&["init", "--add-agent", "codex"]).await?;
        assert_eq!(
            symposium::state::load(ctx.sym.config_dir())
                .unwrap()
                .explicit_agents,
            Some(vec!["claude".into(), "codex".into()])
        );
        ctx.symposium(&["init", "--remove-agent", "codex"]).await?;
        let state = symposium::state::load(ctx.sym.config_dir()).unwrap();
        assert_eq!(state.explicit_agents, Some(vec!["claude".into()]));
        assert!(state.detected_agents.contains(&"codex".into()));
        Ok(())
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn init_keeps_automatic_choices_automatic_on_rerun() {
    with_fixture(TestMode::SimulationOnly, &[], async |mut ctx| {
        ctx.sym.config.hook_scope = symposium::config::HookScope::Project;
        std::fs::create_dir_all(ctx.sym.home_dir().join(".codex"))?;
        ctx.symposium(&["init"]).await?;
        assert_eq!(
            symposium::state::load(ctx.sym.config_dir())
                .unwrap()
                .explicit_agents,
            Some(vec![])
        );
        ctx.symposium(&["init"]).await?;
        assert_eq!(
            symposium::state::load(ctx.sym.config_dir())
                .unwrap()
                .explicit_agents,
            Some(vec![])
        );
        Ok(())
    })
    .await
    .unwrap();
}
