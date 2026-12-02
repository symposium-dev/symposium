use std::fs;

use super::*;
use crate::run::test_support::{Host, trial};
use crate::run::{Batch, Configuration};
use crate::task::BatchName;

#[test]
/// anchorbook: A-eval-grading-sandbox#policy
fn grading_writes_only_its_work_and_reads_but_never_writes_its_sources() {
    let host = Host::new();
    let batch = host.batch();
    let trial = trial(&batch, 1, Configuration::Symposium);

    let policy = Policy::for_grading(&trial, &host.machine()).unwrap();

    for dir in [trial.grading_work().join("target"), trial.grading_tmp()] {
        assert!(policy.can_write(&dir), "{}", dir.display());
    }
    let hidden = trial.grading_sources().join("project/tests/double.rs");
    assert!(policy.can_read(&hidden));
    assert!(!policy.can_write(&hidden));
    for dir in [
        trial.grading_sources(),
        trial.grading_logs(),
        trial.project(),
        trial.home(),
        trial.evidence(),
        trial.tmp(),
    ] {
        assert!(!policy.can_write(&dir), "{}", dir.display());
    }

    let settings = serde_json::to_value(&policy).unwrap();
    assert_eq!(settings["network"]["allowedDomains"], serde_json::json!([]));
    assert_eq!(settings["credentials"]["envVars"], serde_json::json!([]));
}

#[test]
/// anchorbook: A-eval-grading-sandbox#policy
fn grading_reads_the_toolchain_and_nothing_of_the_trial_or_batch() {
    let host = Host::new();
    let batch = host.batch();
    let trial = trial(&batch, 1, Configuration::Symposium);
    let other = crate::run::test_support::trial(&batch, 2, Configuration::Baseline);

    let policy = Policy::for_grading(&trial, &host.machine()).unwrap();

    let cargo = host.join("home/dev/.rustup/toolchains/stable/bin/cargo");
    assert!(policy.can_read(&cargo));
    for path in [
        trial.grading_logs().join("cargo build.stdout.log"),
        trial.project().join("src/lib.rs"),
        trial.evidence().join("hook-records.jsonl"),
        trial.registry().join("fixture-store/Symposium.toml"),
        batch
            .inputs()
            .join("tasks/store-durability/checks/settings_persist.rs"),
        batch.symposium_tools().join("symposium"),
        other.project().join("src/lib.rs"),
        host.join("home/dev/.cargo/credentials.toml"),
        host.join("checkout/evals/tasks/formatting/checks/double.rs"),
    ] {
        assert!(!policy.can_read(&path), "{}", path.display());
    }
}

#[test]
/// anchorbook: A-eval-grading-sandbox#ambient
fn grading_refuses_a_cargo_configuration_above_the_copies_it_could_read() {
    assert_ambient_input_rejected(
        ".cargo/config.toml",
        "[build]\nrustc-wrapper = \"wrapper\"\n",
    );
}

#[test]
fn grading_refuses_a_readable_ancestor_legacy_cargo_configuration() {
    assert_ambient_input_rejected(".cargo/config", "[build]\nincremental = false\n");
}

#[test]
/// anchorbook: A-eval-grading-sandbox#ambient
fn grading_refuses_a_readable_ancestor_workspace() {
    assert_ambient_input_rejected("Cargo.toml", "[workspace]\nmembers = []\n");
}

#[test]
/// anchorbook: A-eval-grading-sandbox#ambient
fn grading_refuses_a_readable_ancestor_rustfmt_configuration() {
    assert_ambient_input_rejected("rustfmt.toml", "max_width = 37\n");
}

#[test]
fn grading_refuses_a_readable_ancestor_dot_rustfmt_configuration() {
    assert_ambient_input_rejected(".rustfmt.toml", "max_width = 37\n");
}

fn assert_ambient_input_rejected(name: &str, contents: &str) {
    let host = Host::new();
    let batch = host.batch();
    let trial = trial(&batch, 1, Configuration::Baseline);
    let config = host.join(name);
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    fs::write(&config, contents).unwrap();
    let policy = Policy::for_grading(&trial, &host.machine()).unwrap();
    assert!(
        policy.can_read(&config),
        "the ambient input must be visible"
    );

    let result = trial.prepare_grading(&host.machine());

    assert!(
        matches!(&result, Err(RunError::AmbientGradingInput(found)) if *found == config),
        "grading must reject {}: {result:?}",
        config.display()
    );
    assert!(!trial.grading_policy_file().exists());
}

#[test]
fn ambient_inputs_hidden_by_the_sandbox_do_not_prevent_grading() {
    let host = Host::new();
    let batch = Batch::create(
        &host.join("home/dev/eval"),
        &BatchName::new("batch").unwrap(),
    )
    .unwrap();
    let trial = trial(&batch, 1, Configuration::Baseline);
    let policy = Policy::for_grading(&trial, &host.machine()).unwrap();
    for name in [
        ".cargo/config",
        ".cargo/config.toml",
        "Cargo.toml",
        "rustfmt.toml",
        ".rustfmt.toml",
    ] {
        // These are actual ancestors of the grading copy, inside a denied home.
        let config = host.join(&format!("home/dev/{name}"));
        fs::create_dir_all(config.parent().unwrap()).unwrap();
        fs::write(&config, "").unwrap();
        assert!(!policy.can_read(&config), "{}", config.display());
    }

    let dirs = trial.prepare_grading(&host.machine()).unwrap();

    assert!(trial.grading_policy_file().is_file());
    assert_eq!(dirs.sources, trial.grading_sources());
    assert!(!dirs.sources.exists(), "the copy is made by grading itself");
}
