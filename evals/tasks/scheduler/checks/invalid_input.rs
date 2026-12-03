use std::io::Write;
use std::process::{Command, Output, Stdio};

const MEETING: &str = "[meeting]\nname = \"M\"\nduration = \"1h\"\n";

fn participant(time_zone: &str, date: &str, start: &str, end: &str) -> String {
    format!(
        "[[participant]]\nname = \"Niko\"\nemail = \"niko@example.com\"\ntime_zone = \"{time_zone}\"\n\
         available = [{{ date = \"{date}\", start_time = \"{start}\", end_time = \"{end}\" }}]\n"
    )
}

/// Asserts that `input` is rejected with an error that mentions `named`.
fn rejects(input: &str, named: &str) {
    let output = schedule(input);
    assert!(!output.status.success(), "accepted:\n{input}");
    let message = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        message.contains(named),
        "the error for\n{input}\ndoes not name `{named}`: {message}"
    );
}

#[test]
fn invalid_input() {
    let valid = participant("UTC", "01.03.2026", "09:00", "11:00");
    rejects("[meeting\n", "");
    rejects(
        &format!(
            "{MEETING}{}",
            participant("Mars/Olympus_Mons", "01.03.2026", "09:00", "11:00")
        ),
        "Niko",
    );
    rejects(
        &format!(
            "{MEETING}{}",
            participant("UTC", "31.02.2026", "09:00", "11:00")
        ),
        "Niko",
    );
    rejects(
        &format!(
            "{MEETING}{}",
            participant("UTC", "01.03.2026", "9am", "11:00")
        ),
        "Niko",
    );
    rejects(
        &format!(
            "{MEETING}{}",
            participant("UTC", "01.03.2026", "11:00", "09:00")
        ),
        "Niko",
    );
    rejects(
        &format!(
            "{MEETING}{}",
            participant("UTC", "01.03.2026", "10:00", "10:00")
        ),
        "Niko",
    );
    rejects(
        &format!("[meeting]\nname = \"M\"\nduration = \"20min\"\n{valid}"),
        "",
    );
    rejects(
        &format!("{MEETING}required = [\"ghost@example.com\"]\n{valid}"),
        "ghost@example.com",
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
