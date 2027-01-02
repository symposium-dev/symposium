use std::io::Write;
use std::process::{Command, Output, Stdio};

// Neither window alone fits the 1h meeting; adjacent and overlapping pairs do once merged.
#[test]
fn windows_are_unioned() {
    let input = r#"
[meeting]
name = "Review"
duration = "1h"

[[participant]]
name = "Ann"
email = "ann@example.com"
time_zone = "UTC"
available = [
    { date = "04.03.2026", start_time = "09:45", end_time = "10:15" },
    { date = "04.03.2026", start_time = "09:15", end_time = "09:45" },
    { date = "04.03.2026", start_time = "13:00", end_time = "13:45" },
    { date = "04.03.2026", start_time = "13:30", end_time = "14:00" },
]

[[participant]]
name = "Ben"
email = "ben@example.com"
time_zone = "UTC"
available = []
"#;
    assert_eq!(
        csv(input),
        "time,names,emails\n\
         2026-03-04T13:00Z,Ann,ann@example.com\n\
         2026-03-04T09:15Z,Ann,ann@example.com\n"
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
