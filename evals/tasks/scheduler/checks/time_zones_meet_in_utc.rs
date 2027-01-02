use std::io::Write;
use std::process::{Command, Output, Stdio};

// Berlin is UTC+1 and Kolkata UTC+05:30 in March, so both windows cover 14:00-16:00 UTC.
#[test]
fn time_zones_meet_in_utc() {
    let input = r#"
[meeting]
name = "Planning"
duration = "1h"

[[participant]]
name = "Alice"
email = "alice@example.com"
time_zone = "Europe/Berlin"
available = [{ date = "02.03.2026", start_time = "14:00", end_time = "17:00" }]

[[participant]]
name = "Bob"
email = "bob@example.com"
time_zone = "Asia/Kolkata"
available = [{ date = "02.03.2026", start_time = "19:30", end_time = "21:30" }]
"#;
    assert_eq!(
        csv(input),
        "time,names,emails\n\
         2026-03-02T14:00Z,Alice;Bob,alice@example.com;bob@example.com\n\
         2026-03-02T15:00Z,Alice;Bob,alice@example.com;bob@example.com\n\
         2026-03-02T13:00Z,Alice,alice@example.com\n"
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
