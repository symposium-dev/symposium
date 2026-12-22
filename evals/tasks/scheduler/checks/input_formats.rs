use std::io::Write;
use std::process::{Command, Output, Stdio};

// A 1h15min meeting does not fit 09:00-10:00 and fits 09:00-10:15 exactly once.
#[test]
fn input_formats() {
    let input = r#"
[meeting]
name = "Workshop"
duration = "1h15min"

[[participant]]
name = "Cleo"
email = "cleo@example.com"
time_zone = "UTC"
available = [
    { date = "1.3.2026", start_time = "09:00", end_time = "10:00" },
    { date = "2.03.2026", start_time = "09:00", end_time = "10:15" },
]
"#;
    assert_eq!(
        csv(input),
        "time,names,emails\n\
         2026-03-02T09:00Z,Cleo,cleo@example.com\n"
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
