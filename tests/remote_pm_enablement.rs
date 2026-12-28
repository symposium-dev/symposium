//! Remote dependency plugins participate in consent, installation, and cleanup.
//! The shell fixture uses Unix paths in JSON, as in `remote_pm.rs`.
#![cfg(unix)]

use std::{path::Path, sync::Arc, time::Duration};

use anyhow::Result;
use serde_json::Value;
use symposium::UpdateLevel;
use symposium::config::{PackageManagerConfig, Symposium};
use symposium::pm::{
    PackageId, PluginKind, PmInstance, PmRegistry, RemotePm, RemotePmCommand, Workspace,
};
use symposium_sdk::pm::protocol::LoadPluginParams;
use symposium_testlib::{TestMode, with_fixture};

fn pm_command(root: &Path, content: &Path, mode: &str, name: &str) -> Result<RemotePmCommand> {
    let script = root.join(format!("{name}-{mode}.sh"));
    std::fs::write(
        &script,
        r#"
root="$1"
content="$2"
mode="$3"
name="$4"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed 's/.*"id":\([0-9]*\),"method".*/\1/')
  case "$line" in
    *'"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocol_version":1,"name":"%s"}}\n' "$id" "$name" ;;
    *'"canonical_names"'*)
      params=$(printf '%s' "$line" | sed 's/^.*"params"://; s/}$//')
      printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$params" ;;
    *'"project_info"'*)
      if [ "$mode" = python ]; then
        printf '{"jsonrpc":"2.0","id":%s,"result":{"project":{"root":"%s","dependency_format":"python"}}}\n' "$id" "$root"
        continue
      fi
      printf '{"jsonrpc":"2.0","id":%s,"result":{"project":{"root":"%s","inputs":[],"local_packages":[]}}}\n' "$id" "$root" ;;
    *'"list_deps"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"deps":[{"pm":"%s","name":"widget_lib","version":"1.0.0"}]}}\n' "$id" "$name" ;;
    *'"load_plugin"'*|*'"active_plugins"'*)
      case "$line" in
        *'"load_plugin"'*)
          printf '%s\n' "$line" > "$root/load-plugin.json"
          case "$mode:$line" in
            exit:*) exit 1 ;;
            timeout:*) while IFS= read -r ignored; do :; done; exit 0 ;;
            error:*|uncached:*'"update":"none"'*)
              printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32001,"message":"package not found"}}\n' "$id"
              continue ;;
          esac ;;
      esac
      printf '{"jsonrpc":"2.0","id":%s,"result":{"plugins":[{"id":{"pm":"%s","name":"widget_lib","version":"1.0.0"},"root":"%s","manifest":{"name":"widget_lib","skills":[{"source":{"path":"skills"}}],"mcp_servers":[{"name":"widget-server","command":"/usr/bin/true","args":[],"env":[]}]}}]}}\n' "$id" "$name" "$content" ;;
    *)
      printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"unknown method"}}\n' "$id" ;;
  esac
done
"#,
    )?;
    Ok(RemotePmCommand::new("/bin/sh")
        .arg(script.display().to_string())
        .arg(root.display().to_string())
        .arg(content.display().to_string())
        .arg(mode)
        .arg(name)
        .timeout(Duration::from_secs(1)))
}

fn workspace(root: &Path, content: &Path, mode: &str, name: &str) -> Result<Arc<Workspace>> {
    let remote = RemotePm::new(name, pm_command(root, content, mode, name)?);
    Ok(Arc::new(Workspace::new(
        Some(root.to_path_buf()),
        PmRegistry::new(vec![PmInstance::new(
            name,
            false,
            PluginKind::Package,
            Box::new(remote),
        )]),
    )))
}

fn content(root: &Path) -> Result<std::path::PathBuf> {
    let content = root.join("widget-content");
    std::fs::create_dir_all(content.join("skills/widget-usage"))?;
    std::fs::write(
        content.join("skills/widget-usage/SKILL.md"),
        "---\nname: widget-usage\ndescription: Widget guidance\n---\nBody.\n",
    )?;
    Ok(content)
}

fn last_load(root: &Path) -> Result<LoadPluginParams> {
    let mut request: Value =
        serde_json::from_slice(&std::fs::read(root.join("load-plugin.json"))?)?;
    Ok(serde_json::from_value(request["params"].take())?)
}

fn mcp_config(root: &Path) -> Result<Value> {
    Ok(serde_json::from_str(&std::fs::read_to_string(
        root.join(".mcp.json"),
    )?)?)
}

/// Loading an enabled plugin must respect the sync caller's update policy.
/// In particular, a mid-session sync must not ask a PM to download a package.
#[tokio::test]
async fn sync_forwards_the_update_level_to_the_package_manager() {
    with_fixture(
        TestMode::SimulationOnly,
        &["dormant-plugin0"],
        async |mut ctx| {
            ctx.sym.config.plugins.auto_enable = vec!["*".into()];
            let root = ctx.workspace_root.as_ref().unwrap();
            let ws = workspace(root, &content(root)?, "ok", "demo")?;
            for update in [UpdateLevel::None, UpdateLevel::Fetch] {
                symposium::sync::sync(&ctx.sym, &ws, update).await?;
                assert_eq!(last_load(root)?.update, update);
            }
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// A chained reference vouches for the package without an enablement entry.
/// The named PM gets its own version syntax unchanged, even during offline sync.
#[tokio::test]
async fn chained_package_reaches_the_named_pm_with_its_requirement() {
    with_fixture(
        TestMode::SimulationOnly,
        &["dormant-plugin0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            let root = ctx.workspace_root.as_ref().unwrap();
            let ws = workspace(root, &content(root)?, "ok", "demo")?;
            std::fs::write(
                ctx.sym
                    .config_dir()
                    .join("plugins/gateless-plugin/Symposium.toml"),
                r#"
                    name = "recs"
                    depends-on = ["widget_lib"]
                    [[plugins]]
                    source.package = { pm = "demo", name = "widget_lib", version = "~=1.0" }
                "#,
            )?;

            symposium::sync::sync(&ctx.sym, &ws, UpdateLevel::None).await?;
            let load = last_load(root)?;
            assert_eq!(load.id, PackageId::new("demo", "widget_lib", "~=1.0"));
            assert_eq!(load.update, UpdateLevel::None);
            let skill = root.join(".claude/skills/widget-lib/skills/widget-usage/SKILL.md");
            assert!(skill.is_file());
            assert!(mcp_config(root)?["mcpServers"]["widget-server"].is_object());

            // A chain grants consent only while the user hasn't declined the
            // package. Both skills and servers must go away on the next sync.
            ctx.sym.config.plugins.disable = vec!["widget_lib".into()];
            symposium::sync::sync(&ctx.sym, &ws, UpdateLevel::None).await?;
            assert!(!skill.exists());
            assert!(
                mcp_config(root)?["mcpServers"]
                    .get("widget-server")
                    .is_none()
            );
            Ok(())
        },
    )
    .await
    .unwrap();
}

/// Enabling a plugin that delegates to an uncached package should install
/// the companion immediately unless the user explicitly requested local sources.
#[tokio::test]
async fn use_can_download_a_chained_package() {
    with_fixture(
        TestMode::SimulationOnly,
        &["dormant-plugin0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            let root = ctx.workspace_root.clone().unwrap();
            let command = pm_command(&root, &content(&root)?, "uncached", "demo")?;
            ctx.sym.config.package_managers.push(PackageManagerConfig {
                name: "demo".into(),
                command: command.program.display().to_string(),
                args: command.args,
            });
            std::fs::write(
                ctx.sym
                    .config_dir()
                    .join("plugins/gateless-plugin/Symposium.toml"),
                r#"
                    name = "recs"
                    [[plugins]]
                    source.package = { pm = "demo", name = "widget_lib" }
                "#,
            )?;
            let skill = root.join(".claude/skills/widget-lib/skills/widget-usage/SKILL.md");
            ctx.symposium(&["use", "recs", "--update", "none"]).await?;
            assert_eq!(last_load(&root)?.update, UpdateLevel::None);
            assert!(!skill.exists());

            ctx.symposium(&["use", "recs"]).await?;
            assert_eq!(last_load(&root)?.update, UpdateLevel::Check);
            assert!(skill.is_file());
            Ok(())
        },
    )
    .await
    .unwrap();
}

async fn check_load_error_cleanup(mode: &str, preserve: bool) {
    with_fixture(
        TestMode::SimulationOnly,
        &["dormant-plugin0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            ctx.sym.config.plugins.auto_enable = vec!["*".to_string()];
            let root = ctx.workspace_root.clone().unwrap();
            let content = content(&root)?;
            let healthy = workspace(&root, &content, "ok", "cargo")?;
            symposium::sync::sync(&ctx.sym, &healthy, UpdateLevel::None).await?;
            let skill = root.join(".claude/skills/widget-lib/skills/widget-usage/SKILL.md");
            assert!(skill.is_file());
            let before = mcp_config(&root)?;
            assert!(
                before["mcpServers"]["widget-server"].is_object(),
                "{before}"
            );

            // The second PM answers project_info, list_deps, and normalization
            // normally; only load_plugin fails after those answers were cached.
            let failed = workspace(&root, &content, mode, "cargo")?;
            symposium::sync::sync(&ctx.sym, &failed, UpdateLevel::None).await?;
            let after = mcp_config(&root)?;
            if preserve {
                assert_eq!(failed.failed(), ["cargo"]);
                assert_eq!(
                    std::fs::read_to_string(&skill)?,
                    std::fs::read_to_string(content.join("skills/widget-usage/SKILL.md"))?
                );
                assert_eq!(
                    after["mcpServers"]["widget-server"],
                    before["mcpServers"]["widget-server"]
                );
            } else {
                assert!(failed.failed().is_empty());
                assert!(!skill.exists());
                assert!(after["mcpServers"].get("widget-server").is_none());
            }
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn a_crash_during_load_preserves_installed_skills_and_mcp() {
    check_load_error_cleanup("exit", true).await;
}

#[tokio::test]
async fn a_timeout_during_load_preserves_installed_skills_and_mcp() {
    check_load_error_cleanup("timeout", true).await;
}

#[tokio::test]
async fn a_package_error_does_not_disable_cleanup() {
    check_load_error_cleanup("error", false).await;
}

/// The same PM name can serve different ecosystems. Sync must follow
/// the project's declared format and preserve the default for older PMs.
#[tokio::test]
async fn a_remote_pm_selects_python_dependency_matching() {
    with_fixture(
        TestMode::SimulationOnly,
        &["dormant-plugin0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            ctx.sym.config.plugins.auto_enable = vec!["widget_lib".to_string()];
            let root = ctx.workspace_root.clone().unwrap();
            let content = content(&root)?;
            std::fs::write(
                content.join("skills/widget-usage/SKILL.md"),
                "---\nname: widget-usage\ndescription: Widget guidance\ndepends-on: demo:Widget.Lib~=1.0\n---\nBody.\n",
            )?;
            let skill = root.join(".claude/skills/widget-lib/skills/widget-usage/SKILL.md");
            for (mode, active) in [("python", true), ("ok", false)] {
                let ws = workspace(&root, &content, mode, "demo")?;
                symposium::sync::sync(&ctx.sym, &ws, UpdateLevel::None).await?;
                assert_eq!(skill.is_file(), active, "{mode}");
            }
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn auto_enabled_noncargo_dependencies_install_skills_and_mcp() {
    with_fixture(
        TestMode::SimulationOnly,
        &["dormant-plugin0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            let root = ctx.workspace_root.clone().unwrap();
            let content = content(&root)?;
            let ws = workspace(&root, &content, "ok", "demo")?;
            let skill = root.join(".claude/skills/widget-lib/skills/widget-usage/SKILL.md");
            for entry in ["*", "widget_lib"] {
                ctx.sym.config.plugins.auto_enable = vec![entry.to_string()];
                ctx.sym.config.plugins.disable.clear();
                let discovered =
                    symposium::discovery::discover(&ctx.sym, &ws, &Default::default()).await;
                assert_eq!(discovered.auto_enabled.len(), 1, "{discovered:?}");
                symposium::sync::sync(&ctx.sym, &ws, UpdateLevel::None).await?;
                assert!(skill.is_file(), "{entry}");
                assert!(mcp_config(&root)?["mcpServers"]["widget-server"].is_object());

                // Explicit declines still take precedence over either spelling.
                ctx.sym.config.plugins.disable = vec!["widget_lib".to_string()];
                symposium::sync::sync(&ctx.sym, &ws, UpdateLevel::None).await?;
                assert!(!skill.exists());
                assert!(
                    mcp_config(&root)?["mcpServers"]
                        .get("widget-server")
                        .is_none()
                );
            }
            Ok(())
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn consent_preserves_distinct_noncargo_names_and_survives_reload() {
    with_fixture(
        TestMode::SimulationOnly,
        &["dormant-plugin0"],
        async |mut ctx| {
            ctx.symposium(&["init", "--add-agent", "claude"]).await?;
            let root = ctx.workspace_root.clone().unwrap();
            let content = content(&root)?;
            let ws = workspace(&root, &content, "ok", "demo")?;
            ctx.sym.config.plugins.auto_enable = vec!["widget-lib".to_string()];
            ctx.sym.config.plugins.disable = vec!["widget-lib".to_string()];
            let discovery =
                symposium::discovery::discover(&ctx.sym, &ws, &Default::default()).await;
            assert_eq!(discovery.candidates.len(), 1);
            let id = discovery.candidates[0].id.clone();
            assert_eq!(id, PackageId::new("demo", "widget_lib", "1.0.0"));
            symposium::discovery::apply_consent(
                &mut ctx.sym,
                ws.pms(),
                std::slice::from_ref(&id),
                &[],
            )
            .await?;
            let saved = Symposium::from_dir(ctx.sym.config_dir());
            assert_eq!(
                saved.config.plugins.auto_enable,
                ["widget-lib", "widget_lib"]
            );
            assert!(
                symposium::discovery::discover(&saved, &ws, &Default::default())
                    .await
                    .candidates
                    .is_empty()
            );
            symposium::sync::sync(&saved, &ws, UpdateLevel::None).await?;
            let skill = root.join(".claude/skills/widget-lib/skills/widget-usage/SKILL.md");
            assert!(skill.is_file());

            symposium::discovery::apply_consent(
                &mut ctx.sym,
                ws.pms(),
                &[],
                std::slice::from_ref(&id),
            )
            .await?;
            let saved = Symposium::from_dir(ctx.sym.config_dir());
            assert_eq!(saved.config.plugins.disable, ["widget-lib", "widget_lib"]);
            let discovery = symposium::discovery::discover(&saved, &ws, &Default::default()).await;
            assert_eq!(discovery.declined.len(), 1);
            assert!(discovery.candidates.is_empty());
            symposium::sync::sync(&saved, &ws, UpdateLevel::None).await?;
            assert!(!skill.exists());
            Ok(())
        },
    )
    .await
    .unwrap();
}
