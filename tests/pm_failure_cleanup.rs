//! A package-manager failure must preserve installed MCP servers as well as skills.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use serde_json::Value;
use symposium::UpdateLevel;
use symposium::config::{PluginRef, Symposium, UseEntry};
use symposium::pm::{
    PackageId, PackageManager, PluginKind, PmInstance, PmRegistry, ProjectInfo, UnvalidatedPlugin,
    Workspace,
};
use symposium_testlib::{TestMode, with_fixture};

struct IntermittentPm {
    root: PathBuf,
    fail_dependencies: bool,
}

#[async_trait::async_trait]
impl PackageManager for IntermittentPm {
    fn name(&self) -> &str {
        "cargo"
    }

    async fn project_info(&self) -> Result<ProjectInfo> {
        Ok(ProjectInfo {
            root: Some(self.root.clone()),
            ..ProjectInfo::default()
        })
    }

    async fn list_deps(&self) -> Result<Vec<PackageId>> {
        if self.fail_dependencies {
            anyhow::bail!("the package manager temporarily cannot list dependencies");
        }
        Ok(vec![PackageId::new("cargo", "review-dep", "1.0.0")])
    }

    async fn load_plugin(
        &self,
        _id: &PackageId,
        _update: UpdateLevel,
    ) -> Result<Vec<UnvalidatedPlugin>> {
        Ok(Vec::new())
    }
}

fn workspace(sym: &Symposium, root: PathBuf, fail_dependencies: bool) -> Arc<Workspace> {
    let mut instances = sym.registry_instances();
    instances.push(PmInstance::new(
        "cargo",
        false,
        PluginKind::Package,
        Box::new(IntermittentPm {
            root: root.clone(),
            fail_dependencies,
        }),
    ));
    Arc::new(Workspace::new(Some(root), PmRegistry::new(instances)))
}

#[tokio::test]
async fn failed_dependency_listing_keeps_the_installed_mcp_server() {
    with_fixture(
        TestMode::SimulationOnly,
        &["dormant-plugin0"],
        async |mut ctx| {
            let manifest = ctx
                .sym
                .config_dir()
                .join("plugins/gateless-plugin/Symposium.toml");
            std::fs::write(
                &manifest,
                r#"
name = "gateless-plugin"
depends-on = ["review-dep"]

[[skills]]
source.path = "skills"

[[mcp_servers]]
name = "review-server"
command = "/usr/bin/true"
args = []
env = []
"#,
            )?;
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            let root = ctx.workspace_root.clone().unwrap();
            symposium::sync::sync(
                &ctx.sym,
                &workspace(&ctx.sym, root.clone(), false),
                UpdateLevel::None,
            )
            .await?;
            let config = root.join(".mcp.json");
            let before: Value = serde_json::from_str(&std::fs::read_to_string(&config)?)?;
            assert!(
                before["mcpServers"]["review-server"].is_object(),
                "{before}"
            );
            let skill_paths: Vec<_> = std::fs::read_dir(root.join(".claude/skills"))?
                .map(|entry| entry.unwrap().path())
                .collect();
            assert_eq!(skill_paths.len(), 1);
            let failed = workspace(&ctx.sym, root, true);
            symposium::sync::sync(&ctx.sym, &failed, UpdateLevel::None).await?;
            assert_eq!(failed.failed(), ["cargo"]);
            assert!(
                skill_paths[0].is_dir(),
                "the failed PM's skill must be preserved"
            );
            let after: Value = serde_json::from_str(&std::fs::read_to_string(config)?)?;
            assert_eq!(
                after["mcpServers"]["review-server"], before["mcpServers"]["review-server"],
                "a failed dependency listing must preserve the MCP server along with the skill"
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn disable_withdraws_only_its_own_installs_when_dependency_listing_fails() {
    with_fixture(
        TestMode::SimulationOnly,
        &["dormant-plugin0"],
        async |mut ctx| {
            let plugins = ctx.sym.config_dir().join("plugins");
            fs::write(
                plugins.join("gateless-plugin/Symposium.toml"),
                r#"
name = "gateless-plugin"
depends-on = ["review-dep"]

[[skills]]
source.path = "skills"

[[mcp_servers]]
name = "review-server"
command = "review-server"
args = []
env = []
"#,
            )?;
            let target = plugins.join("target-kit");
            let skill = target.join("skills/target-guidance");
            fs::create_dir_all(&skill)?;
            fs::write(
                skill.join("SKILL.md"),
                "---
name: target-guidance
description: Target guidance
---

Target guidance.
",
            )?;
            fs::write(
                target.join("Symposium.toml"),
                r#"
name = "target-kit"

[[skills]]
source.path = "skills"

[[mcp_servers]]
name = "target-server"
command = "target-server"
args = []
env = []
"#,
            )?;
            ctx.symposium(&["init", "--add-agent", "claude", "--add-agent", "codex"])
                .await?;
            let root = ctx.workspace_root.clone().unwrap();
            let target = PluginRef::new("user-plugins", "target-kit");
            ctx.sym.config.plugins.used = vec![UseEntry::scoped(target.clone(), root.clone())];
            symposium::sync::sync(
                &ctx.sym,
                &workspace(&ctx.sym, root.clone(), false),
                UpdateLevel::None,
            )
            .await?;

            let config = root.join(".mcp.json");
            let before: Value = serde_json::from_slice(
                &fs::read(&config).context("read project MCP after installation")?,
            )?;
            assert!(
                before["mcpServers"]["target-server"].is_object(),
                "{before}"
            );
            assert!(
                before["mcpServers"]["review-server"].is_object(),
                "{before}"
            );
            let target_dirs = [
                root.join(".symposium/plugins/target-kit"),
                root.join(".claude/skills/target-kit"),
                root.join(".agents/skills/target-guidance"),
            ];
            for dir in &target_dirs {
                assert!(dir.is_dir(), "expected installed {}", dir.display());
            }
            let unrelated = root.join(".claude/skills/gateless-plugin");
            assert!(unrelated.is_dir());

            ctx.sym.config.plugins.disable.push(target);
            let failed = workspace(&ctx.sym, root, true);
            symposium::sync::sync(&ctx.sym, &failed, UpdateLevel::None).await?;
            assert_eq!(failed.failed(), ["cargo"]);
            for dir in &target_dirs {
                assert!(
                    !dir.exists(),
                    "disabled install remained at {}",
                    dir.display()
                );
            }
            assert!(unrelated.is_dir());
            let after: Value = serde_json::from_slice(&fs::read(config)?)?;
            assert!(after["mcpServers"]["target-server"].is_null(), "{after}");
            assert_eq!(
                after["mcpServers"]["review-server"],
                before["mcpServers"]["review-server"],
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// A user-level MCP server survives a sync in another workspace, but removing
/// its last grant there must withdraw it even when its manifest is unavailable.
#[tokio::test(flavor = "multi_thread")]
async fn remove_in_another_workspace_withdraws_only_the_last_grant() {
    with_fixture(
        TestMode::SimulationOnly,
        &["consent-facets0"],
        async |mut ctx| {
            ctx.sym.config.auto_update = symposium::config::AutoUpdate::Off;
            ctx.symposium(&["init", "--add-agent", "claude", "--hook-scope", "global"])
                .await?;
            let root = ctx.workspace_root.clone().unwrap();
            let other = ctx.tempdir.join("other");
            fs::create_dir(&other)?;
            fs::write(other.join("Cargo.toml"), "[workspace]\n")?;
            let user_mcp = ctx.sym.home_dir().join(".claude.json");
            let registered = || {
                fs::read_to_string(&user_mcp)
                    .unwrap_or_default()
                    .contains("d-server")
            };

            for still_used in [false, true] {
                ctx.workspace_root = Some(root.clone());
                ctx.sym.config.plugins.auto_enable = vec![PluginRef::new("cargo", "crate_d")];
                if still_used {
                    ctx.sym.config.plugins.used.push(UseEntry::scoped(
                        PluginRef::new("cargo", "crate-d"),
                        root.clone(),
                    ));
                }
                ctx.symposium(&["sync"]).await?;
                assert!(registered());

                ctx.workspace_root = Some(other.clone());
                ctx.symposium(&["use", "--remove", "--pm", "cargo", "crate-d"])
                    .await?;
                assert!(ctx.sym.config.plugins.auto_enable.is_empty());
                assert_eq!(registered(), still_used);
            }
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// A registry failure holds back ordinary cleanup. An explicit removal can
/// still identify the user's server by its recorded package owner.
#[tokio::test]
async fn remove_global_withdraws_the_server_when_its_manifest_is_unreadable() {
    with_fixture(
        TestMode::SimulationOnly,
        &["plugin-facets0"],
        async |mut ctx| {
            let manifest = ctx
                .sym
                .config_dir()
                .join("plugins/facet-kit/Symposium.toml");
            fs::write(
                &manifest,
                r#"
name = "facet-kit"

[[mcp_servers]]
name = "facet-kit-server"
command = "facet-kit-server"
args = []
env = []
"#,
            )?;
            ctx.symposium(&["init", "--add-agent", "claude", "--hook-scope", "global"])
                .await?;
            ctx.symposium(&["use", "--global", "facet-kit"]).await?;
            let user_mcp = ctx.sym.home_dir().join(".claude.json");
            assert!(fs::read_to_string(&user_mcp)?.contains("facet-kit-server"));

            fs::write(manifest, "invalid manifest")?;
            ctx.symposium(&[
                "use",
                "--remove",
                "--global",
                "--pm",
                "user-plugins",
                "facet-kit",
            ])
            .await?;
            assert!(!fs::read_to_string(&user_mcp)?.contains("facet-kit-server"));
            Ok(())
        },
    )
    .await
    .unwrap();
}
