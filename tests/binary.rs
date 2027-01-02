use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use symposium::cli::Binary;

const INVOCATIONS: &[&[&str]] = &[
    &["init", "--add-agent", "claude", "--hook-scope", "project"],
    &["sync"],
    &["search", "serde"],
    &["use", "serde", "--global"],
    &["status"],
    &["hook", "claude", "session-start"],
    &["plugin", "list"],
    &["self-update"],
    &["crate-info", "serde", "--version", "1"],
    &["telemetry", "status"],
    &["my-tool", "--flag"],
];

#[test]
fn both_binaries_parse_every_subcommand_the_same() {
    let covered: BTreeSet<_> = INVOCATIONS.iter().map(|args| args[0]).collect();
    for subcommand in Binary::Symposium.command().get_subcommands() {
        assert!(
            covered.contains(subcommand.get_name()),
            "no invocation covers `{}`",
            subcommand.get_name()
        );
    }

    for args in INVOCATIONS {
        let symposium = Binary::Symposium
            .parse(std::iter::once("symposium").chain(args.iter().copied()))
            .unwrap();
        let cargo_agents = Binary::CargoAgents
            .parse(std::iter::once("cargo-agents").chain(args.iter().copied()))
            .unwrap();
        assert_eq!(format!("{symposium:?}"), format!("{cargo_agents:?}"));
    }
}

fn isolated_home() -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let config_dir = home.path().join(".symposium");
    std::fs::create_dir_all(&config_dir).unwrap();
    std::fs::write(
        config_dir.join("config.toml"),
        "auto-update = \"off\"\n\n[defaults]\nsymposium-recommendations = false\n",
    )
    .unwrap();
    home
}

fn run(home: &Path, binary: Binary, args: &[&str]) -> Output {
    let output = invoke(home, binary, args);
    assert!(
        output.status.success(),
        "{} {args:?}: {}",
        binary.name(),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn invoke(home: &Path, binary: Binary, args: &[&str]) -> Output {
    let mut command = match binary {
        Binary::Symposium => Command::new(env!("CARGO_BIN_EXE_symposium")),
        Binary::CargoAgents => {
            let mut command = Command::new(env!("CARGO_BIN_EXE_cargo-agents"));
            command.arg("agents");
            command
        }
    };
    command
        .args(args)
        .current_dir(home)
        .env("HOME", home)
        .env("SYMPOSIUM_HOME", home.join(".symposium"))
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_CACHE_HOME")
        .env_remove("XDG_STATE_HOME")
        .output()
        .unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).unwrap()
}

#[test]
fn help_names_the_invoked_binary() {
    let home = isolated_home();
    for args in [
        &["--help"][..],
        &["sync", "--help"],
        &["plugin", "list", "-h"],
    ] {
        let symposium = stdout(&run(home.path(), Binary::Symposium, args));
        let cargo_agents = stdout(&run(home.path(), Binary::CargoAgents, args));

        assert!(symposium.contains("Usage: symposium"), "{symposium}");
        assert!(
            cargo_agents.contains("Usage: cargo agents"),
            "{cargo_agents}"
        );
        assert_eq!(
            symposium.replace("Usage: symposium", "Usage: cargo agents"),
            cargo_agents
        );
    }
}

fn snapshot(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.file_name().is_some_and(|name| name == "logs") {
                continue;
            }
            if path.is_dir() {
                pending.push(path);
            } else {
                files.insert(path.clone(), std::fs::read(&path).unwrap());
            }
        }
    }
    files
}

#[cfg(unix)]
#[test]
fn symposium_init_after_cargo_agents_init_changes_nothing() {
    let home = isolated_home();
    let args = ["init", "--add-agent", "claude"];

    let first = stdout(&run(home.path(), Binary::CargoAgents, &args));
    assert!(first.contains("added hooks"), "{first}");
    let after_first = snapshot(home.path());

    let second = stdout(&run(home.path(), Binary::Symposium, &args));
    assert!(second.contains("hooks already registered"), "{second}");
    assert_eq!(after_first, snapshot(home.path()));
}

#[test]
fn the_log_leaves_out_credentials_in_configured_urls() {
    let home = isolated_home();
    std::fs::write(
        home.path().join(".symposium/config.toml"),
        indoc::indoc! {r#"
            auto-update = "off"

            [logging]
            level = "trace"

            [defaults]
            symposium-recommendations = false

            [[registry]]
            name = "team"
            git = "https://registry-token@gitlab.example.invalid/team/plugins.git"
        "#},
    )
    .unwrap();
    std::fs::write(
        home.path().join("Cargo.toml"),
        "[package]\nname = \"project\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::create_dir_all(home.path().join("src")).unwrap();
    std::fs::write(home.path().join("src/lib.rs"), "").unwrap();
    std::fs::write(
        home.path().join("Symposium.toml"),
        "[[skills]]\nsource.git = \"https://jane:skills-token@github.com/example/plugins\"\n",
    )
    .unwrap();

    run(home.path(), Binary::Symposium, &["plugin", "list"]);
    run(home.path(), Binary::Symposium, &["sync"]);

    let mut log = String::new();
    for entry in std::fs::read_dir(home.path().join(".symposium/logs")).unwrap() {
        log += &std::fs::read_to_string(entry.unwrap().path()).unwrap();
    }
    assert!(
        log.contains("gitlab.example.invalid/team/plugins.git"),
        "{log}"
    );
    assert!(log.contains("github.com/example/plugins"), "{log}");
    assert!(!log.contains("registry-token"), "{log}");
    assert!(!log.contains("skills-token"), "{log}");
}

#[test]
fn quiet_silences_progress_but_keeps_results() {
    let home = isolated_home();
    std::fs::write(
        home.path().join("Cargo.toml"),
        "[package]\nname = \"ws\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::create_dir(home.path().join("src")).unwrap();
    std::fs::write(home.path().join("src/lib.rs"), "").unwrap();
    let skill = home.path().join("my-skill");
    std::fs::create_dir(&skill).unwrap();
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: my-skill\ndescription: A skill.\n---\n\nBody.\n",
    )
    .unwrap();

    let loud = stdout(&run(home.path(), Binary::Symposium, &["sync"]));
    assert!(loud.contains("scanning"), "{loud}");
    let quiet = stdout(&run(home.path(), Binary::Symposium, &["-q", "sync"]));
    assert_eq!(quiet, "");

    let loud = stdout(&run(home.path(), Binary::Symposium, &["plugin", "sync"]));
    assert!(loud.contains("No git sources to sync."), "{loud}");
    let quiet = stdout(&run(
        home.path(),
        Binary::Symposium,
        &["-q", "plugin", "sync"],
    ));
    assert_eq!(quiet, "");

    let unknown = run(
        home.path(),
        Binary::Symposium,
        &["-q", "plugin", "sync", "nosuch"],
    );
    assert_eq!(stdout(&unknown), "");
    let stderr = String::from_utf8_lossy(&unknown.stderr);
    assert!(
        stderr.contains("No git source found for provider: nosuch"),
        "{stderr}"
    );

    let validated = stdout(&run(
        home.path(),
        Binary::Symposium,
        &["-q", "plugin", "validate", "my-skill", "--no-check-crates"],
    ));
    assert!(validated.contains("my-skill"), "{validated}");

    let user_plugins = home.path().join(".symposium/plugins");
    std::fs::create_dir_all(&user_plugins).unwrap();
    std::fs::rename(&skill, user_plugins.join("my-skill")).unwrap();
    for args in [&["-q", "search", "my-skill"][..], &["-q", "plugin", "list"]] {
        let printed = stdout(&run(home.path(), Binary::Symposium, args));
        assert!(printed.contains("my-skill"), "{args:?}: {printed}");
    }
}

#[test]
fn quiet_keeps_warnings_on_stderr() {
    let home = isolated_home();
    std::fs::write(
        home.path().join(".symposium/config.toml"),
        format!(
            "auto-update = \"off\"\n\n[defaults]\nsymposium-recommendations = false\n\n\
             [[registry]]\nname = \"ext\"\npath = \"{}\"\n",
            home.path()
                .join("ext")
                .display()
                .to_string()
                .replace('\\', "/")
        ),
    )
    .unwrap();
    std::fs::write(
        home.path().join("Cargo.toml"),
        "[package]\nname = \"ws\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::create_dir(home.path().join("src")).unwrap();
    std::fs::write(home.path().join("src/lib.rs"), "").unwrap();

    let output = run(home.path(), Binary::Symposium, &["-q", "sync"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("registry `ext` could not be fully read"),
        "{stderr}"
    );
    assert_eq!(stdout(&output), "");
}

#[test]
fn plugin_sync_reports_a_failed_fetch_and_fails() {
    let home = isolated_home();
    let config_dir = home.path().join(".symposium");
    std::fs::write(
        config_dir.join("config.toml"),
        indoc::indoc! {r#"
            auto-update = "off"

            [defaults]
            symposium-recommendations = false
            symposium-audits = true

            [[registry]]
            name = "team"
            git = "https://github.com/example/team-plugins"
        "#},
    )
    .unwrap();
    std::fs::create_dir_all(config_dir.join("cache")).unwrap();
    std::fs::write(config_dir.join("cache/plugin-sources"), "").unwrap();

    for (args, failed) in [
        (&["plugin", "sync"][..], &["team", "symposium-audits"][..]),
        (
            &["plugin", "sync", "symposium-audits"],
            &["symposium-audits"],
        ),
    ] {
        let output = invoke(home.path(), Binary::Symposium, args);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{args:?}: {stderr}");
        for name in failed {
            assert!(
                stderr.contains(&format!(
                    "Sync failed for {name}: failed to create cache directory"
                )),
                "{args:?}: {stderr}"
            );
        }
        assert!(
            !String::from_utf8_lossy(&output.stdout).contains("No git source found"),
            "{args:?}"
        );
    }

    let output = invoke(
        home.path(),
        Binary::Symposium,
        &["--json", "plugin", "sync"],
    );
    assert!(!output.status.success());
    let events: Vec<serde_json::Value> = serde_json::from_slice(&output.stdout).unwrap();
    let failed: Vec<&str> = events
        .iter()
        .filter(|event| event["kind"] == "registry_sync_failed")
        .filter_map(|event| event["name"].as_str())
        .collect();
    assert_eq!(failed, ["team", "symposium-audits"], "{events:#?}");
}
