use std::io::Write;
use std::process::{Command, Output, Stdio};

// Each window fits a 45min meeting at exactly one start, so every candidate is kept
// and the rows show the order: :00, :30, :15, :45, then time of day, then date.
#[test]
fn preference_order() {
    let input = r#"
[meeting]
name = "Sync"
duration = "45min"

[[participant]]
name = "Una"
email = "una@example.com"
time_zone = "UTC"
available = [
    { date = "06.03.2026", start_time = "10:45", end_time = "11:30" },
    { date = "06.03.2026", start_time = "09:15", end_time = "10:00" },
    { date = "06.03.2026", start_time = "12:30", end_time = "13:15" },
    { date = "06.03.2026", start_time = "14:00", end_time = "14:45" },
    { date = "05.03.2026", start_time = "14:00", end_time = "14:45" },
    { date = "07.03.2026", start_time = "08:00", end_time = "08:45" },
]
"#;
    assert_eq!(
        csv(input),
        "time,names,emails\n\
         2026-03-07T08:00Z,Una,una@example.com\n\
         2026-03-05T14:00Z,Una,una@example.com\n\
         2026-03-06T14:00Z,Una,una@example.com\n\
         2026-03-06T12:30Z,Una,una@example.com\n\
         2026-03-06T09:15Z,Una,una@example.com\n\
         2026-03-06T10:45Z,Una,una@example.com\n"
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
