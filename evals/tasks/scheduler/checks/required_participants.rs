use std::io::Write;
use std::process::{Command, Output, Stdio};

#[test]
fn required_participants() {
    let participants = r#"
[[participant]]
name = "Alice"
email = "alice@example.com"
time_zone = "UTC"
available = [{ date = "03.03.2026", start_time = "09:00", end_time = "12:00" }]

[[participant]]
name = "Bob"
email = "bob@example.com"
time_zone = "UTC"
available = [{ date = "03.03.2026", start_time = "11:00", end_time = "12:00" }]
"#;
    let meeting =
        "[meeting]\nname = \"Standup\"\nduration = \"1h\"\nrequired = [\"bob@example.com\"]\n";
    assert_eq!(
        csv(&format!("{meeting}{participants}")),
        "time,names,emails\n\
         2026-03-03T11:00Z,Alice;Bob,alice@example.com;bob@example.com\n"
    );

    // A second entry with Bob's email is required too, and no hour suits both.
    let second_bob = r#"
[[participant]]
name = "Robert"
email = "bob@example.com"
time_zone = "UTC"
available = [{ date = "03.03.2026", start_time = "11:15", end_time = "12:15" }]
"#;
    assert_eq!(
        csv(&format!("{meeting}{participants}{second_bob}")),
        "time,names,emails\n"
    );
}

/// Runs `schedule` with `input` on stdin.
fn schedule(input: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_schedule"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

/// Runs `schedule` and returns its stdout, failing unless it succeeds.
fn csv(input: &str) -> String {
    let output = schedule(input);
    assert!(
        output.status.success(),
        "schedule failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}
