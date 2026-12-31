//! Custom `symposium --help` renderer.
//!
//! clap's auto help flag and help subcommand are disabled (see[`crate::cli::Cli`]), so top-level `--help` / `-h` / `help` / no-subcommand invocations land here *after* parsing and get an audience-grouped help text per `md/design/subcommands.md`.
//!
//! The header and options block are sliced out of clap's own rendered help, so the only hand-coded strings are the two section headings.
//! If clap's format ever drifts and a slice marker isn't found, we fall back to clap's unmodified help rather than panic.
//!

use std::{fmt::Write as _, path::Path};

use clap::Command;

use crate::{
    cli::{Binary, Cli, Commands, builtin_audience},
    config::Symposium,
    plugins::{Audience, Plugin, load_registry_with_workspace},
    pm::PackageId,
    subcommand_dispatch::applicable_subcommands,
};

/// Section headings for the audience-grouped help. Referenced by the
/// SessionStart discovery hint (`crate::hook`) too, so the rendered help and
/// the prompt that points agents at it can't drift apart.
pub const HUMANS_HEADING: &str = "Commands for humans";
pub const AGENTS_HEADING: &str = "Commands for agents";

/// If this invocation is a help request, return the help text to print.
///
/// Returns `None` when the user wants to actually run something.
///
/// - no subcommand, or the bare `help` keyword -> top-level
/// - `<built-in> --help` (incl. nested and required-arg commands) -> clap's own per command help, re-rendered;
/// - a plugin-vended `<name> --help` -> `None`, so dispatch forwards `--help` to the child.
pub async fn help_text(
    binary: Binary,
    parse: Result<&Cli, &clap::Error>,
    args: &[String],
    sym: &Symposium,
    cwd: &Path,
) -> Option<String> {
    match parse {
        Ok(cli) => {
            let help_keyword = matches!(&cli.command, Some(Commands::External(argv)) if argv.first().and_then(|fst| fst.to_str()) == Some("help"));

            if cli.command.is_none() || help_keyword {
                return Some(render_help(binary, sym, cwd).await);
            }

            if cli.help {
                // `<built-in> --help`; fall back to top-level if the target is a plugin (External) or `--help` come before any subcommand name.
                return match subcommand_help(binary, args) {
                    Some(text) => Some(text),
                    None => Some(render_help(binary, sym, cwd).await),
                };
            }

            None
        }
        // Parse failed. If help was requested on a built-in with required args/subcommands, recover by rendering that command's help; otherwise it's a genuine error and the caller let's clap report it.
        Err(_) => {
            let asked = args.iter().any(|arg| arg == "-h" || arg == "--help");
            asked.then(|| subcommand_help(binary, args)).flatten()
        }
    }
}

/// Render clap's help for the deepest built-in subcommand named in `args`, or `None` if none is present (top-level invocation, or a plugin name).
pub fn subcommand_help(binary: Binary, args: &[String]) -> Option<String> {
    let mut root = binary.command();
    root.build();

    let mut current = &root;
    let mut matched = false;
    for arg in args.iter().skip(1) {
        if arg.starts_with('-') {
            continue;
        }
        match current.find_subcommand(arg) {
            Some(next) => {
                current = next;
                matched = true;
            }
            None => break,
        }
    }

    matched.then(|| {
        let mut cmd = current.clone();
        cmd.render_help().to_string()
    })
}

pub async fn render_help(binary: Binary, sym: &Symposium, cwd: &Path) -> String {
    let ws = sym.workspace(cwd);
    let workspace = ws.info().await.cloned();
    let registry = load_registry_with_workspace(sym, workspace.as_ref()).await;
    let dep_ids = ws.dep_ids().await.to_vec();
    let pms = ws.pms();
    let used = crate::discovery::used_plugins(
        sym,
        workspace.as_ref().map(|ws| ws.root.as_path()),
        &registry.plugins,
        &dep_ids,
        pms,
    )
    .await;

    // Resolve the active plugin set so crate-sourced subcommands appear in help.
    let mut ctx = crate::predicate::PredicateContext::new(&dep_ids).with_used(&used);
    let active = crate::plugins::active_plugins(
        sym,
        &registry,
        pms,
        workspace.as_ref().map(|ws| ws.root.as_path()),
        &mut ctx,
        symposium_install::UpdateLevel::None,
    )
    .await;

    render(binary, &active, &dep_ids, &used)
}

fn render(
    binary: Binary,
    plugins: &[Plugin],
    deps: &[PackageId],
    used: &[crate::config::PluginRef],
) -> String {
    let mut cmd = binary.command();
    let full = cmd.render_help().to_string();

    let (Some(commands_idx), Some(options_idx)) =
        (full.find("\nCommands:"), full.find("\nOptions"))
    else {
        return full;
    };

    let header = &full[..commands_idx];
    let options = &full[options_idx..];

    let humans = collect_section(&cmd, plugins, deps, used, Audience::Humans);
    let agents = collect_section(&cmd, plugins, deps, used, Audience::Agents);

    let col_width = humans
        .iter()
        .chain(agents.iter())
        .map(|(name, _)| name.len())
        .max()
        .unwrap_or(0)
        + 2;

    let mut out = String::new();
    out.push_str(header);
    writeln!(out).unwrap();

    // Commands for Humans
    writeln!(out, "{HUMANS_HEADING}:").unwrap();
    for (name, desc) in &humans {
        writeln!(out, "{name:<col_width$}{desc}").unwrap();
    }
    writeln!(out).unwrap();

    // Commands for Agents
    writeln!(out, "{AGENTS_HEADING}:").unwrap();
    for (name, desc) in &agents {
        writeln!(out, "{name:<col_width$}{desc}").unwrap();
    }
    out.push_str(options);

    out
}

/// Collect entries for one audience section: clap's builtins first (sorted), then plugin-vended subs whose predicates apply (sorted).
fn collect_section(
    cmd: &Command,
    plugins: &[Plugin],
    deps: &[PackageId],
    used: &[crate::config::PluginRef],
    target: Audience,
) -> Vec<(String, String)> {
    let mut builtins = cmd
        .get_subcommands()
        .filter(|cmd| builtin_audience(cmd.get_name()) == Some(target))
        .map(|cmd| {
            (
                cmd.get_name().to_string(),
                cmd.get_about().map(|ss| ss.to_string()).unwrap_or_default(),
            )
        })
        .collect::<Vec<_>>();

    builtins.sort();

    let mut plugin_subs = applicable_subcommands(plugins, deps, used)
        .into_iter()
        .filter(|(_, _, subcommand)| subcommand.audience == target)
        .map(|(_, name, subcommand)| (name.to_string(), subcommand.description.clone()))
        .collect::<Vec<_>>();

    plugin_subs.sort();

    builtins.extend(plugin_subs);

    builtins
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use expect_test::expect;

    use crate::{
        plugins::{PluginManifest, PluginRegistry, Subcommand},
        pm::ANY_VERSION,
        predicate::PredicateSet,
    };

    use super::*;

    fn workspace_crate(name: &str, version: &str) -> PackageId {
        PackageId::new(crate::pm::CARGO_PM, name, version)
    }

    fn crate_set(spec: &str) -> PredicateSet {
        PredicateSet::from_depends_on(spec).unwrap()
    }

    fn plugin_with(
        name: &str,
        depends_on: &str,
        subcommands: BTreeMap<String, Subcommand>,
    ) -> Plugin {
        Plugin {
            manifest: PluginManifest {
                name: name.into(),
                version: None,
                description: None,
                hooks: vec![],
                predicates: crate_set(depends_on),
                skills: vec![],
                mcp_servers: vec![],
                subcommands,
                installations: vec![],
                custom_predicates: vec![],
                chained: vec![],
                requires_use: false,
            },
            origin: crate::plugins::PluginOrigin::Registry,
            canonical: PackageId::new("test", name, ANY_VERSION),
            agent_plugin_root: None,
            root: std::path::PathBuf::new(),
        }
    }

    fn subcommand(description: &str, audience: Audience, depends_on: Option<&str>) -> Subcommand {
        Subcommand {
            description: description.into(),
            audience,
            command: "ignored".into(),
            predicates: depends_on.map(crate_set).unwrap_or_default(),
        }
    }

    fn registry(plugins: Vec<Plugin>) -> PluginRegistry {
        PluginRegistry {
            plugins,
            warnings: vec![],
            unreadable_registries: vec![],
            custom_predicates: crate::plugins::CustomPredicateRegistry::default(),
        }
    }

    /// Extract a named section's body(between heading and next blank line).
    fn extract_section<'a>(out: &'a str, heading: &str) -> &'a str {
        let start = out
            .find(heading)
            .unwrap_or_else(|| panic!("section `{heading}` not found in \n{out}"));

        let body_start = start + heading.len();
        let after = &out[body_start..];
        let end = after.find("\n\n").unwrap_or(after.len());

        &after[..end]
    }

    fn redact(s: String) -> String {
        s.replace(env!("CARGO_PKG_VERSION"), "$VERSION")
    }

    #[test]
    fn renders_with_no_plugin_subs() {
        let reg = registry(vec![]);
        let ws: Vec<PackageId> = vec![];
        expect![[r#"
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

            Options:
                  --update <UPDATE>  Control plugin source update behavior (none, check, fetch) [default: none] [possible values: none, check, fetch]
              -q, --quiet            Suppress status output
              -v, --verbose          Print detailed information about decisions made
                  --json             Output structured JSON report
              -h, --help             Print help
              -V, --version          Print version
        "#]]
             .assert_eq(&redact(render(Binary::Symposium, &reg.plugins, &ws, &[])));
    }

    #[test]
    fn humans_section_contains_humans_plugin_sub() {
        let mut subs = BTreeMap::new();
        subs.insert(
            "example-tool".to_string(),
            subcommand("Run the example tool", Audience::Humans, None),
        );
        let reg = registry(vec![plugin_with("example-plugin", "*", subs)]);
        let ws = vec![workspace_crate("example-crate", "1.0.0")];

        let out = render(Binary::Symposium, &reg.plugins, &ws, &[]);
        let humans = extract_section(&out, "Commands for humans:");
        assert!(
            humans.contains("example-tool"),
            "human section missing example-tool:\n{humans}"
        );

        let agents = extract_section(&out, "Commands for agents:");
        assert!(
            !agents.contains("example-tool"),
            "example-tool leaked into agents section:\n{agents}"
        );
    }

    #[test]
    fn agents_section_contains_agents_plugin_sub() {
        let mut subs = BTreeMap::new();
        subs.insert(
            "example-tool".to_string(),
            subcommand("Analyze example-crate", Audience::Agents, None),
        );

        let reg = registry(vec![plugin_with("example-plugin", "*", subs)]);
        let ws = vec![workspace_crate("example-crate", "1.0.0")];

        let out = render(Binary::Symposium, &reg.plugins, &ws, &[]);
        let agents = extract_section(&out, "Commands for agents:");
        assert!(
            agents.contains("example-tool"),
            "agents section missing example-tool:\n{agents}"
        );

        let humans = extract_section(&out, "Commands for humans:");
        assert!(
            !humans.contains("example-tool"),
            "example-tool leaked into humans section:\n{humans}"
        );
    }

    #[test]
    fn predicate_failure_hides_sub() {
        let mut subs = BTreeMap::new();
        subs.insert(
            "example-tool".to_string(),
            subcommand(
                "Analyze example-crate",
                Audience::Agents,
                Some("example-crate"),
            ),
        );

        let reg = registry(vec![plugin_with("example-plugin", "*", subs)]);
        let ws = vec![workspace_crate("other-crate-sources", "1.0.0")];

        let out = render(Binary::Symposium, &reg.plugins, &ws, &[]);
        assert!(
            !out.contains("example-tool"),
            "example-tool should be filtered when workspace lacks example-crate:\n{out}"
        );
    }

    #[test]
    fn entries_sorted_within_section() {
        let mut subs = BTreeMap::new();
        subs.insert(
            "foo-tool".to_string(),
            subcommand("foo", Audience::Agents, None),
        );
        subs.insert(
            "bar-tool".to_string(),
            subcommand("bar", Audience::Agents, None),
        );

        let reg = registry(vec![plugin_with("example-plugin", "*", subs)]);
        let ws = vec![workspace_crate("example-crate", "1.0.0")];

        let out = render(Binary::Symposium, &reg.plugins, &ws, &[]);
        let agents = extract_section(&out, "Commands for agents:");
        let bar_pos = agents.find("bar-tool").expect("bar-tool present");
        let foo_pos = agents.find("foo-tool").expect("foo-tool present");

        assert!(
            bar_pos < foo_pos,
            "bar-tool should precede foo-tool:\n{agents}"
        )
    }
}
