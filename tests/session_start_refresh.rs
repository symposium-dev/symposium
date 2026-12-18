//! The `SessionStart` prewarm refreshes each installation once, however many
//! hooks run it, so a remote that does not answer costs one probe.

#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::process::Command;

#[test]
fn session_start_probes_an_installation_once_for_all_its_hooks() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let config = root.join("symposium");
    let plugin = config.join("plugins/shared-tool");
    std::fs::create_dir_all(&plugin).unwrap();
    std::fs::write(
        config.join("config.toml"),
        "auto-update = \"off\"\n[defaults]\nsymposium-recommendations = false\n",
    )
    .unwrap();
    let mut manifest = String::from(
        "name = \"shared-tool\"\ndepends-on = [\"*\"]\n\
         [[installations]]\nname = \"tool\"\nsource = \"cargo\"\ncrate = \"shared-tool\"\n\
         executable = \"shared-tool\"\ngit = \"https://example.invalid/shared-tool.git\"\n\
         [subcommand.shared-tool]\ndescription = \"Install the tool\"\ncommand = \"tool\"\n",
    );
    for event in ["SessionStart", "PreToolUse", "Stop"] {
        manifest += &format!(
            "[[hooks]]\nname = \"{event}\"\nevent = \"{event}\"\nformat = \"symposium\"\ncommand = \"tool\"\n"
        );
    }
    std::fs::write(plugin.join("Symposium.toml"), manifest).unwrap();

    let cargo = root.join("cargo");
    std::fs::write(
        &cargo,
        "#!/bin/sh\n\
         while [ \"$#\" -gt 0 ]; do\n\
           if [ \"$1\" = --root ]; then shift; install_root=$1; fi\n\
           shift\n\
         done\n\
         mkdir -p \"$install_root/bin\" || exit 1\n\
         printf '#!/bin/sh\\nprintf \"{}\\\\n\"\\n' > \"$install_root/bin/shared-tool\"\n\
         chmod +x \"$install_root/bin/shared-tool\"\n",
    )
    .unwrap();
    let git = root.join("git");
    std::fs::write(
        &git,
        format!(
            "#!/bin/sh\n[ \"$1\" = ls-remote ] || exit 1\necho probe >> '{}'\nprintf 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\\tHEAD\\n'\n",
            root.join("probes").display()
        ),
    )
    .unwrap();
    for script in [&cargo, &git] {
        std::fs::set_permissions(script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = std::env::join_paths(
        std::iter::once(root.to_owned()).chain(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        )),
    )
    .unwrap();
    let symposium = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_symposium"));
        command
            .env("SYMPOSIUM_HOME", &config)
            .env("SYMPOSIUM_CARGO", &cargo)
            .env("PATH", &path)
            .current_dir(root);
        command
    };

    let seeded = symposium().arg("shared-tool").output().unwrap();
    assert!(
        seeded.status.success(),
        "installing the tool failed: {}",
        String::from_utf8_lossy(&seeded.stderr)
    );
    std::fs::remove_file(root.join("probes")).unwrap();

    let mut hook = symposium()
        .args(["hook", "claude", "session-start"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let payload = serde_json::json!({ "hook_event_name": "SessionStart", "cwd": root });
    std::io::Write::write_all(
        &mut hook.stdin.take().unwrap(),
        payload.to_string().as_bytes(),
    )
    .unwrap();
    assert!(hook.wait().unwrap().success());

    let probes = std::fs::read_to_string(root.join("probes")).unwrap();
    assert_eq!(probes.lines().count(), 1, "{probes}");
}
