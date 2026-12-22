use std::io::Write;
use std::process::{Command, Output, Stdio};

#[test]
fn spec_example() {
    let input = r#"
[meeting]
name = "Discuss Rust"
duration = "1h"
required = ["rust@nikomatsakis.com"]

[[participant]]
name = "Niko"
email = "rust@nikomatsakis.com"
time_zone = "America/New_York"
available = [
    { date = "01.03.2026", start_time = "09:00", end_time = "11:00" },
]
"#;
    assert_eq!(
        csv(input),
        "time,names,emails\n\
         2026-03-01T14:00Z,Niko,rust@nikomatsakis.com\n\
         2026-03-01T15:00Z,Niko,rust@nikomatsakis.com\n"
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
