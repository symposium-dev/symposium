use std::io::Write;
use std::process::{Command, Output, Stdio};

// Kathmandu is UTC+05:45, so 15:05-16:40 there is 09:20-10:55 UTC: a 1h meeting can start
// at 09:30 or 09:45, never at 09:20.
#[test]
fn starts_on_utc_quarter_hours() {
    let input = r#"
[meeting]
name = "Check-in"
duration = "1h"

[[participant]]
name = "Asha"
email = "asha@example.com"
time_zone = "Asia/Kathmandu"
available = [{ date = "02.03.2026", start_time = "15:05", end_time = "16:40" }]
"#;
    assert_eq!(
        csv(input),
        "time,names,emails\n\
         2026-03-02T09:30Z,Asha,asha@example.com\n"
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
