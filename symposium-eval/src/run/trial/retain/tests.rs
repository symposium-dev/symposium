use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;

use super::*;
use crate::run::trial::SessionOutput;

/// A trial root as a Symposium trial that finished leaves it, under `temp`.
fn finished_trial(temp: &Path) -> PathBuf {
    let root = temp.join("trial-1-with-symposium");
    for (path, contents) in [
        (RESULT_FILE, "{}"),
        ("srt.json", "{}"),
        ("project/src/lib.rs", "pub fn double() {}"),
        ("project/target/debug/build", "output"),
        ("grading/logs/build.stdout.log", "built"),
        ("grading/work/scratch", "not kept"),
        ("session/claude.stdout.log", "transcript"),
        ("session/claude.stderr.log", "errors"),
        ("evidence/hook-trace.jsonl", "trace"),
        ("evidence/hook-records.jsonl", "records"),
        (
            "home/.symposium/cache/workspaces/project-a/state.json",
            r#"{"last-sync":null}"#,
        ),
        // No final newline, which the joined log adds before the next header.
        ("home/.symposium/logs/symposium-1.log", "first"),
        ("home/.symposium/logs/symposium-2.log", "second\n"),
        ("home/.claude/settings.json", "not kept"),
    ] {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }
    root
}

fn done(root: &Path, configuration: Configuration, launched: bool) -> Done {
    Done {
        anchor: root.parent().unwrap().to_owned(),
        root: root.to_owned(),
        configuration,
        session: launched.then(|| SessionOutput {
            transcript: root.join("session/claude.stdout.log"),
            stderr: root.join("session/claude.stderr.log"),
            response: Some("done".to_owned()),
        }),
        quiescent: true,
    }
}

#[cfg(unix)]
fn done_at(anchor: &Path, root: &Path, configuration: Configuration, launched: bool) -> Done {
    let mut done = done(root, configuration, launched);
    done.anchor = anchor.to_owned();
    done
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}

#[test]
fn a_symposium_trial_keeps_what_the_rfd_lists() {
    let temp = TempDir::new().unwrap();
    let root = finished_trial(temp.path());
    let kept = temp.path().join("results/trial-1-with-symposium");

    done(&root, Configuration::Symposium, true)
        .retain(&kept)
        .unwrap();

    for (path, contents) in [
        (RESULT_FILE, "{}"),
        ("srt.json", "{}"),
        ("submission/src/lib.rs", "pub fn double() {}"),
        ("grading/build.stdout.log", "built"),
        ("transcript.jsonl", "transcript"),
        ("stderr.log", "errors"),
        ("response.txt", "done"),
        ("hook-trace.jsonl", "trace"),
        ("evidence/hook-records.jsonl", "records"),
        ("sync-records/project-a/state.json", r#"{"last-sync":null}"#),
    ] {
        assert_eq!(read(&kept.join(path)), contents, "{path}");
    }
    assert_eq!(
        read(&kept.join("symposium.log")),
        "== symposium-1.log ==\nfirst\n== symposium-2.log ==\nsecond\n"
    );
    for absent in ["submission/target", "grading/scratch", SKIPPED_FILE] {
        assert!(!kept.join(absent).exists(), "{absent}");
    }
}

#[test]
fn a_baseline_trial_keeps_no_symposium_evidence() {
    let temp = TempDir::new().unwrap();
    let root = finished_trial(temp.path());
    let kept = temp.path().join("kept");

    done(&root, Configuration::Baseline, true)
        .retain(&kept)
        .unwrap();

    for absent in [
        "hook-trace.jsonl",
        "evidence",
        "symposium.log",
        RETAINED_ROOT,
    ] {
        assert!(!kept.join(absent).exists(), "{absent}");
    }
    assert!(kept.join("transcript.jsonl").is_file());
}

#[test]
fn readable_sync_sources_name_the_raw_retained_files() {
    use crate::observe::sync::{self, SyncObservation};

    let temp = TempDir::new().unwrap();
    let root = finished_trial(temp.path());
    let cache = root.join("home/.symposium/cache/workspaces");
    let malformed = cache.join("broken-a/state.json");
    fs::create_dir_all(malformed.parent().unwrap()).unwrap();
    fs::write(&malformed, "not json").unwrap();
    let records = sync::read(&root.join("home"), &cache);
    let kept = temp.path().join("kept");

    done(&root, Configuration::Symposium, true)
        .retain(&kept)
        .unwrap();

    for observation in records.observations() {
        let source = match observation {
            SyncObservation::NotYet { source } | SyncObservation::Successful { source, .. } => {
                source
            }
        };
        assert!(kept.join(source.as_str()).is_file(), "{}", source.as_str());
    }
    for gap in records.completeness().gaps() {
        if gap.reason == crate::observe::sync::GapReason::Malformed {
            assert!(
                kept.join(gap.source.as_str()).is_file(),
                "{}",
                gap.source.as_str()
            );
        }
    }
}

#[test]
fn hook_observation_sources_name_the_raw_retained_files() {
    use crate::observe::hook;

    let temp = TempDir::new().unwrap();
    let root = finished_trial(temp.path());
    fs::write(
        root.join("evidence/hook-trace.jsonl"),
        concat!(
            r#"{"event":"SessionStart","agent":"claude","exit_code":0}"#,
            "\nnot json",
        ),
    )
    .unwrap();
    fs::write(
        root.join("evidence/hook-records.jsonl"),
        concat!(r#"{"hook":"format-on-stop","exit_code":0}"#, "\nnot json"),
    )
    .unwrap();
    let trace = hook::trace(&root.join("evidence/hook-trace.jsonl"));
    let records = hook::records(&root.join("evidence/hook-records.jsonl"));
    let kept = temp.path().join("kept");

    done(&root, Configuration::Symposium, true)
        .retain(&kept)
        .unwrap();

    for source in trace
        .observations()
        .iter()
        .map(|observation| &observation.source)
        .chain(
            records
                .observations()
                .iter()
                .map(|observation| &observation.source),
        )
    {
        assert!(kept.join(source.path()).is_file(), "{}", source.path());
    }
    for gap in trace
        .completeness()
        .gaps()
        .chain(records.completeness().gaps())
    {
        assert_eq!(gap.reason, hook::GapReason::Malformed);
        assert!(
            kept.join(gap.source.path()).is_file(),
            "{}",
            gap.source.path()
        );
    }
}

#[test]
fn reserved_hook_log_names_are_never_retained_as_trees() {
    let temp = TempDir::new().unwrap();
    let root = finished_trial(temp.path());
    let evidence = root.join("evidence");
    for log in ["hook-trace.jsonl", "hook-records.jsonl"] {
        let path = evidence.join(log);
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        fs::write(path.join("forged"), "not a hook log").unwrap();
    }
    fs::write(evidence.join("other.txt"), "kept").unwrap();
    let kept = temp.path().join("kept");

    done(&root, Configuration::Symposium, true)
        .retain(&kept)
        .unwrap();

    assert_eq!(read(&kept.join("evidence/other.txt")), "kept");
    assert!(!kept.join("hook-trace.jsonl").exists());
    assert!(!kept.join("evidence/hook-records.jsonl").exists());
    assert_eq!(
        read(&kept.join(SKIPPED_FILE)),
        "hook-trace.jsonl: directory\n\
         evidence/hook-records.jsonl: directory\n"
    );
}

#[test]
fn over_limit_hook_logs_are_not_retained() {
    use crate::observe::hook::MAX_LOG_BYTES;

    let temp = TempDir::new().unwrap();
    let root = finished_trial(temp.path());
    for path in [
        root.join("evidence/hook-trace.jsonl"),
        root.join("evidence/hook-records.jsonl"),
    ] {
        fs::OpenOptions::new()
            .write(true)
            .open(path)
            .unwrap()
            .set_len(MAX_LOG_BYTES + 1)
            .unwrap();
    }
    let kept = temp.path().join("kept");

    done(&root, Configuration::Symposium, true)
        .retain(&kept)
        .unwrap();

    assert!(!kept.join("hook-trace.jsonl").exists());
    assert!(!kept.join("evidence/hook-records.jsonl").exists());
    let skipped = read(&kept.join(SKIPPED_FILE));
    assert!(skipped.contains("hook-trace.jsonl"), "{skipped}");
    assert!(skipped.contains("evidence/hook-records.jsonl"), "{skipped}");
}

#[test]
fn an_over_limit_sync_cache_retains_no_arbitrary_prefix() {
    let temp = TempDir::new().unwrap();
    let root = finished_trial(temp.path());
    let cache = root.join("home/.symposium/cache/workspaces");
    for index in 1..=MAX_CACHE_ENTRIES {
        let state = cache.join(format!("workspace-{index:03}/state.json"));
        fs::create_dir_all(state.parent().unwrap()).unwrap();
        fs::write(state, r#"{"last-sync":null}"#).unwrap();
    }
    let kept = temp.path().join("kept");

    done(&root, Configuration::Symposium, true)
        .retain(&kept)
        .unwrap();

    assert_eq!(fs::read_dir(kept.join(RETAINED_ROOT)).unwrap().count(), 0);
    assert!(read(&kept.join(SKIPPED_FILE)).contains("more than 64 cache entries"));
}

#[test]
fn a_trial_that_never_launched_keeps_no_session() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().join("trial");
    fs::create_dir(&root).unwrap();
    fs::write(root.join(RESULT_FILE), "{}").unwrap();
    let kept = temp.path().join("kept");

    done(&root, Configuration::Symposium, false)
        .retain(&kept)
        .unwrap();

    let names: Vec<_> = fs::read_dir(&kept)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, [RESULT_FILE]);
}

#[test]
fn results_are_never_overwritten() {
    let temp = TempDir::new().unwrap();
    let root = finished_trial(temp.path());
    let kept = temp.path().join("kept");
    fs::create_dir(&kept).unwrap();
    fs::write(kept.join(RESULT_FILE), "earlier").unwrap();

    let retained = done(&root, Configuration::Symposium, true).retain(&kept);

    assert!(
        matches!(retained, Err(RetainError::Exists(_))),
        "{retained:?}"
    );
    assert_eq!(read(&kept.join(RESULT_FILE)), "earlier");
}

/// Nothing is left beside where the results would have gone.
fn assert_nothing_kept(results: &Path) {
    let left: Vec<_> = fs::read_dir(results)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

/// The result, and a launched client's transcript and standard error, are always left,
/// so one missing, or something else in its place, keeps nothing.
#[test]
fn a_trial_missing_what_it_must_leave_keeps_nothing() {
    let required = [
        RESULT_FILE,
        "session/claude.stdout.log",
        "session/claude.stderr.log",
    ];
    for file in required {
        for replaced in [false, true] {
            let temp = TempDir::new().unwrap();
            let root = finished_trial(temp.path());
            fs::remove_file(root.join(file)).unwrap();
            if replaced {
                fs::create_dir(root.join(file)).unwrap();
            }
            let results = temp.path().join("results");

            let retained = done(&root, Configuration::Symposium, true).retain(&results.join("1"));

            assert!(
                matches!(retained, Err(RetainError::Required(_))),
                "{file}, replaced: {replaced}: {retained:?}"
            );
            assert_nothing_kept(&results);
        }
    }
}

/// A required artifact that cannot be read leaves no partial results to be taken for
/// complete ones.
#[cfg(unix)]
#[test]
fn an_unreadable_required_artifact_leaves_nothing_behind() {
    use std::os::unix::fs::PermissionsExt;

    let temp = TempDir::new().unwrap();
    let root = finished_trial(temp.path());
    let unreadable = root.join("session/claude.stdout.log");
    fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o000)).unwrap();
    let results = temp.path().join("results");

    let retained = done(&root, Configuration::Symposium, true).retain(&results.join("1"));

    assert!(
        matches!(retained, Err(RetainError::Copy { .. })),
        "{retained:?}"
    );
    assert_nothing_kept(&results);
}

/// An unreadable file the agent left is optional evidence. It must not suppress the
/// runner-owned result that explains how the trial ended.
#[cfg(unix)]
#[test]
fn an_unreadable_project_file_does_not_suppress_the_result() {
    use std::os::unix::fs::PermissionsExt;

    let temp = TempDir::new().unwrap();
    let root = finished_trial(temp.path());
    let unreadable = root.join("project/agent-note");
    fs::write(&unreadable, "optional").unwrap();
    fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o000)).unwrap();
    let kept = temp.path().join("kept");

    let retained = done(&root, Configuration::Symposium, true).retain(&kept);

    assert!(retained.is_ok(), "{retained:?}");
    assert_eq!(read(&kept.join(RESULT_FILE)), "{}");
    assert!(!kept.join("submission/agent-note").exists());
    assert!(
        read(&kept.join(SKIPPED_FILE)).contains("submission/agent-note"),
        "an omitted artifact should be explained"
    );
}

#[cfg(unix)]
#[test]
fn an_unreadable_symposium_log_does_not_suppress_the_other_logs() {
    use std::os::unix::fs::PermissionsExt;

    let temp = TempDir::new().unwrap();
    let root = finished_trial(temp.path());
    let unreadable = root.join("home/.symposium/logs/symposium-1.log");
    fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o000)).unwrap();
    let kept = temp.path().join("kept");

    done(&root, Configuration::Symposium, true)
        .retain(&kept)
        .unwrap();

    assert_eq!(
        read(&kept.join("symposium.log")),
        "== symposium-2.log ==\nsecond\n"
    );
    assert!(
        read(&kept.join(SKIPPED_FILE)).contains("symposium.log: symposium-1.log"),
        "an omitted log should be explained"
    );
}

/// The agent can leave links in its project and its evidence. None is followed, so what
/// they name never reaches `results/`, and each is named in the skipped list.
#[cfg(unix)]
#[test]
fn a_link_the_agent_left_is_never_followed() {
    use std::os::unix::fs::symlink;

    let temp = TempDir::new().unwrap();
    let root = finished_trial(temp.path());
    let secret = temp.path().join("secret");
    fs::write(&secret, "private").unwrap();
    symlink(&secret, root.join("project/src/key")).unwrap();
    fs::remove_file(root.join("evidence/hook-trace.jsonl")).unwrap();
    symlink(&secret, root.join("evidence/hook-trace.jsonl")).unwrap();
    symlink(&secret, root.join("home/.symposium/logs/symposium-3.log")).unwrap();
    let kept = temp.path().join("kept");

    done(&root, Configuration::Symposium, true)
        .retain(&kept)
        .unwrap();

    for entry in crate::tree::walk(&kept).unwrap() {
        let path = kept.join(&entry.path);
        if entry.kind == EntryKind::File {
            assert!(!read(&path).contains("private"), "{}", entry.path);
        }
        assert_ne!(entry.kind, EntryKind::Symlink, "{}", entry.path);
    }
    assert_eq!(
        read(&kept.join(SKIPPED_FILE)),
        "submission/src/key: symlink\n\
         hook-trace.jsonl: symlink\n\
         symposium.log: symposium-3.log: symlink\n"
    );
}

/// A safe final name does not make a path safe when one of its parents is a link.
#[cfg(unix)]
#[test]
fn a_linked_parent_is_never_read() {
    use std::os::unix::fs::{PermissionsExt as _, symlink};

    let temp = TempDir::new().unwrap();
    let root = finished_trial(temp.path());
    let outside = temp.path().join("outside");
    fs::create_dir_all(outside.join("logs")).unwrap();
    let secret = outside.join("logs/private.log");
    fs::write(&secret, "private").unwrap();
    let permissions = fs::metadata(&secret).unwrap().permissions().mode();
    fs::remove_dir_all(root.join("home/.symposium")).unwrap();
    symlink(&outside, root.join("home/.symposium")).unwrap();
    let kept = temp.path().join("kept");

    done(&root, Configuration::Symposium, true)
        .retain(&kept)
        .unwrap();

    assert!(!kept.join("symposium.log").exists());
    assert!(!read(&kept.join(SKIPPED_FILE)).contains("private"));
    assert_eq!(read(&secret), "private");
    assert_eq!(
        fs::metadata(&secret).unwrap().permissions().mode(),
        permissions
    );
}

#[cfg(unix)]
#[test]
fn a_dangling_parent_link_is_not_missing() {
    use std::os::unix::fs::symlink;

    let temp = TempDir::new().unwrap();
    let root = finished_trial(temp.path());
    fs::remove_dir_all(root.join("home/.symposium")).unwrap();
    symlink(temp.path().join("absent"), root.join("home/.symposium")).unwrap();
    let kept = temp.path().join("kept");

    done(&root, Configuration::Symposium, true)
        .retain(&kept)
        .unwrap();

    let skipped = read(&kept.join(SKIPPED_FILE));
    assert!(
        skipped.contains("symposium.log: symlink in parent"),
        "{skipped}"
    );
}

#[cfg(unix)]
#[test]
fn a_linked_trial_root_is_rejected_before_any_read() {
    use std::os::unix::fs::symlink;

    let temp = TempDir::new().unwrap();
    let real = finished_trial(temp.path());
    let linked = temp.path().join("linked-trial");
    symlink(&real, &linked).unwrap();
    let kept = temp.path().join("results/1");

    let retained = done_at(temp.path(), &linked, Configuration::Symposium, true).retain(&kept);

    assert!(
        matches!(retained, Err(RetainError::Required(_))),
        "{retained:?}"
    );
    assert!(!kept.exists());
}

/// `result.json` is staged first. A later required artifact behind a linked parent must
/// still prevent publication of that already-staged result.
#[cfg(unix)]
#[test]
fn an_unsafe_required_artifact_publishes_nothing() {
    use std::os::unix::fs::symlink;

    let temp = TempDir::new().unwrap();
    let root = finished_trial(temp.path());
    let outside = temp.path().join("outside-session");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("claude.stdout.log"), "private").unwrap();
    fs::write(outside.join("claude.stderr.log"), "private").unwrap();
    fs::remove_dir_all(root.join("session")).unwrap();
    symlink(&outside, root.join("session")).unwrap();
    let results = temp.path().join("results");

    let retained = done(&root, Configuration::Symposium, true).retain(&results.join("1"));

    assert!(
        matches!(retained, Err(RetainError::Required(_))),
        "{retained:?}"
    );
    assert_nothing_kept(&results);
}

#[test]
fn an_unquiescent_trial_is_not_read() {
    let temp = TempDir::new().unwrap();
    let root = finished_trial(temp.path());
    let mut done = done(&root, Configuration::Symposium, true);
    done.quiescent = false;
    let kept = temp.path().join("kept");

    let retained = done.retain(&kept);

    assert!(matches!(retained, Err(RetainError::NotQuiescent)));
    assert!(!kept.exists());
}

#[cfg(windows)]
#[test]
fn a_parent_junction_is_never_read() {
    use std::process::Command;

    let temp = TempDir::new().unwrap();
    let root = finished_trial(temp.path());
    let outside = temp.path().join("outside");
    fs::create_dir_all(outside.join("logs")).unwrap();
    fs::write(outside.join("logs/private.log"), "private").unwrap();
    fs::remove_dir_all(root.join("home/.symposium")).unwrap();
    let junction = root.join("home/.symposium");
    let status = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "New-Item -ItemType Junction -Path $env:SYMPOSIUM_JUNCTION -Target $env:SYMPOSIUM_TARGET | Out-Null",
        ])
        .env("SYMPOSIUM_JUNCTION", &junction)
        .env("SYMPOSIUM_TARGET", &outside)
        .status()
        .unwrap();
    assert!(status.success());
    let kept = temp.path().join("kept");

    done(&root, Configuration::Symposium, true)
        .retain(&kept)
        .unwrap();

    assert!(!kept.join("symposium.log").exists());
    assert_eq!(read(&outside.join("logs/private.log")), "private");
    assert!(read(&kept.join(SKIPPED_FILE)).contains("symlink in parent"));
}
