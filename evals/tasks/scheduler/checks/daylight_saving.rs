use std::io::Write;
use std::process::{Command, Output, Stdio};

// New York moves from UTC-5 to UTC-4 on 8 March 2026, so the same local window starts an
// hour earlier in UTC on the 8th than on the 7th.
#[test]
fn daylight_saving() {
    let input = r#"
[meeting]
name = "Early call"
duration = "1h"

[[participant]]
name = "Dana"
email = "dana@example.com"
time_zone = "America/New_York"
available = [
    { date = "07.03.2026", start_time = "03:00", end_time = "04:00" },
    { date = "08.03.2026", start_time = "03:00", end_time = "05:00" },
]
"#;
    assert_eq!(
        csv(input),
        "time,names,emails\n\
         2026-03-08T07:00Z,Dana,dana@example.com\n\
         2026-03-07T08:00Z,Dana,dana@example.com\n\
         2026-03-08T08:00Z,Dana,dana@example.com\n"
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
