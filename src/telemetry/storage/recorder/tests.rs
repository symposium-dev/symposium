use std::{fs, io, time::Duration};

use chrono::{NaiveDate, TimeZone as _, Utc};

use super::*;
use crate::telemetry::{
    schema::{
        BuiltinCommand, CommandCoordinate, CommandOutcome, HookAgent, HookOutcome, HookSurface,
        SessionStartKind, UtcDay, UtcSecond,
    },
    state::IDENTIFIER_WINDOW_TEST_STATE,
    storage::{
        LockedStorage, Storage, TestWriteOperation, TestWrites,
        maintenance::MaintenanceOutcome,
        metrics::{MetricSnapshotUnavailable, PrepareMetricSnapshotError},
        paths::StoragePaths,
        private_state::{LoadStateError, OpenStateError},
        recording::{
            EventPublication, MetricPublication, MetricPublicationFailure, PersistRecordingError,
            PrepareRecordingError,
        },
    },
};

fn day(year: i32, month: u32, day: u32) -> UtcDay {
    UtcDay::from_date(NaiveDate::from_ymd_opt(year, month, day).unwrap())
}

fn completed_at(year: i32, month: u32, day: u32) -> UtcSecond {
    UtcSecond::from_datetime(Utc.with_ymd_and_hms(year, month, day, 10, 2, 11).unwrap())
}

fn invocation() -> HookInvocationMetricObservation<'static> {
    HookInvocationMetricObservation::admit(
        HookAgent::Claude,
        HookSurface::UserPromptSubmit,
        HookOutcome::Ok,
        Duration::from_millis(17),
        None,
        Vec::new(),
        None,
    )
    .unwrap()
}

fn configuration() -> AgentConfigurationSnapshot {
    AgentConfigurationSnapshot::current(&[crate::agents::Agent::Claude])
}

fn session() -> SessionStartRecordingObservation<'static> {
    session_with_outcome(HookOutcome::Ok)
}

fn session_with_outcome(outcome: HookOutcome) -> SessionStartRecordingObservation<'static> {
    SessionStartRecordingObservation::new(
        HookAgent::Claude,
        outcome,
        Duration::from_millis(17),
        SessionStartKind::Fresh,
        None,
        Vec::new(),
    )
}

fn command(outcome: CommandOutcome) -> CommandRecordingObservation {
    CommandRecordingObservation::new(
        CommandCoordinate::builtin(BuiltinCommand::Use),
        Duration::from_millis(17),
        outcome,
    )
}

fn storage(temporary: &tempfile::TempDir, writes: TestWrites) -> LockedStorage<TestWrites> {
    LockedStorage::try_acquire_with_writer(temporary.path(), writes).unwrap()
}

fn plant_expired_event(paths: &StoragePaths) -> std::path::PathBuf {
    let path = paths.event_file(day(2026, 8, 10));
    fs::write(&path, b"old telemetry\n").unwrap();
    path
}

#[test]
fn hook_recording_runs_the_complete_locked_spine() {
    let temporary = tempfile::tempdir().unwrap();
    let writes = TestWrites::default();
    let calls = writes.clone();
    let mut storage = storage(&temporary, writes);
    let accepted_day = day(2026, 9, 10);

    let outcome =
        storage.record_hook_invocation(completed_at(2026, 9, 10), invocation(), configuration());

    assert!(matches!(
        outcome,
        RecordingOutcome::Persisted {
            publication: PublishOutcome {
                event: EventPublication::Published,
                metric: MetricPublication::Published,
            },
            maintenance: Some(MaintenanceOutcome::Completed { .. }),
        }
    ));
    assert_eq!(
        calls.calls(),
        [
            TestWriteOperation::PrivateState,
            TestWriteOperation::EventBatch,
            TestWriteOperation::MetricSnapshot,
        ]
    );
    assert!(storage.paths.state_file().is_file());
    assert!(storage.paths.metrics_file(accepted_day).is_file());
    assert!(storage.paths.event_file(accepted_day).is_file());
}

#[test]
fn command_recording_uses_the_event_only_locked_spine() {
    let temporary = tempfile::tempdir().unwrap();
    let writes = TestWrites::default();
    let calls = writes.clone();
    let mut storage = storage(&temporary, writes);

    let outcome = storage.record_command(
        completed_at(2026, 9, 10),
        command(CommandOutcome::Ok),
        configuration(),
    );

    assert!(matches!(
        outcome,
        RecordingOutcome::Persisted {
            publication: PublishOutcome {
                event: EventPublication::Published,
                metric: MetricPublication::NotRequested(MetricNotRequestedReason::NoAggregateRows),
            },
            maintenance: Some(MaintenanceOutcome::Completed { .. }),
        }
    ));
    assert_eq!(
        calls.calls(),
        [
            TestWriteOperation::PrivateState,
            TestWriteOperation::EventBatch,
        ]
    );
}

#[test]
fn hook_recording_entry_acquires_storage_and_runs_the_spine() {
    let temporary = tempfile::tempdir().unwrap();
    let paths = StoragePaths::new(temporary.path());
    let accepted_day = day(2026, 9, 10);

    let outcome = record_hook_invocation(
        temporary.path(),
        completed_at(2026, 9, 10),
        invocation(),
        configuration(),
    );

    assert!(matches!(
        outcome,
        RecordingOutcome::Persisted {
            publication: PublishOutcome {
                event: EventPublication::Published,
                metric: MetricPublication::Published,
            },
            maintenance: Some(MaintenanceOutcome::Completed { .. }),
        }
    ));
    assert!(paths.state_file().is_file());
    assert!(paths.metrics_file(accepted_day).is_file());
    assert!(paths.event_file(accepted_day).is_file());
}

#[test]
fn session_start_entry_publishes_session_then_complete_configuration() {
    let temporary = tempfile::tempdir().unwrap();
    let paths = StoragePaths::new(temporary.path());
    let accepted_day = day(2026, 9, 10);

    let outcome = record_session_start(
        temporary.path(),
        completed_at(2026, 9, 10),
        session(),
        configuration(),
    );

    assert!(matches!(
        outcome,
        RecordingOutcome::Persisted {
            publication: PublishOutcome {
                event: EventPublication::Published,
                metric: MetricPublication::Published,
            },
            maintenance: Some(MaintenanceOutcome::Completed { .. }),
        }
    ));
    let lines: Vec<serde_json::Value> = fs::read_to_string(paths.event_file(accepted_day))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lines.len(), 1 + crate::agents::Agent::all().len());
    assert_eq!(lines[0]["kind"], "session_start");
    assert_eq!(lines[0]["start"], "fresh");
    assert!(
        lines[1..]
            .iter()
            .all(|row| row["kind"] == "agent_configuration")
    );
    assert_eq!(
        lines[1..]
            .iter()
            .filter(|row| row["configured"] == true)
            .count(),
        1
    );
}

#[test]
fn command_entry_does_not_load_or_publish_a_metric_snapshot() {
    let temporary = tempfile::tempdir().unwrap();
    let paths = StoragePaths::new(temporary.path());
    let accepted_day = day(2026, 9, 10);
    fs::create_dir_all(paths.telemetry_dir()).unwrap();
    let metric_path = paths.metrics_file(accepted_day);
    let metric_bytes = b"{\n";
    fs::write(&metric_path, metric_bytes).unwrap();

    let outcome = record_command(
        temporary.path(),
        completed_at(2026, 9, 10),
        command(CommandOutcome::Error),
        configuration(),
    );

    assert!(matches!(
        outcome,
        RecordingOutcome::Persisted {
            publication: PublishOutcome {
                event: EventPublication::Published,
                metric: MetricPublication::NotRequested(MetricNotRequestedReason::NoAggregateRows),
            },
            maintenance: Some(MaintenanceOutcome::Completed { .. }),
        }
    ));
    let rows: Vec<serde_json::Value> = fs::read_to_string(paths.event_file(accepted_day))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(rows.len(), 1 + crate::agents::Agent::all().len());
    assert_eq!(rows[0]["kind"], "command");
    assert_eq!(rows[0]["command"]["type"], "builtin");
    assert_eq!(rows[0]["command"]["name"], "use");
    assert_eq!(rows[0]["duration_ms"], 17);
    assert_eq!(rows[0]["outcome"], "error");
    assert!(
        rows[1..]
            .iter()
            .all(|row| row["kind"] == "agent_configuration")
    );
    assert_eq!(fs::read(metric_path).unwrap(), metric_bytes);
}

#[test]
fn same_day_commands_do_not_repeat_configuration() {
    let temporary = tempfile::tempdir().unwrap();
    let paths = StoragePaths::new(temporary.path());
    let accepted_day = day(2026, 9, 10);

    let first = record_command(
        temporary.path(),
        completed_at(2026, 9, 10),
        command(CommandOutcome::Ok),
        configuration(),
    );
    let second = record_command(
        temporary.path(),
        completed_at(2026, 9, 10),
        command(CommandOutcome::Error),
        configuration(),
    );

    assert!(matches!(first, RecordingOutcome::Persisted { .. }));
    assert!(matches!(second, RecordingOutcome::Persisted { .. }));
    let rows: Vec<serde_json::Value> = fs::read_to_string(paths.event_file(accepted_day))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(
        rows.iter().filter(|row| row["kind"] == "command").count(),
        2
    );
    assert_eq!(
        rows.iter()
            .filter(|row| row["kind"] == "agent_configuration")
            .count(),
        crate::agents::Agent::all().len()
    );
}

#[test]
fn session_event_survives_an_unsafe_metric_snapshot() {
    let temporary = tempfile::tempdir().unwrap();
    let paths = StoragePaths::new(temporary.path());
    let accepted_day = day(2026, 9, 10);
    fs::create_dir_all(paths.telemetry_dir()).unwrap();
    fs::write(paths.metrics_file(accepted_day), b"{\n").unwrap();

    let outcome = record_session_start(
        temporary.path(),
        completed_at(2026, 9, 10),
        session(),
        configuration(),
    );

    assert!(matches!(
        outcome,
        RecordingOutcome::Persisted {
            publication: PublishOutcome {
                event: EventPublication::Published,
                metric: MetricPublication::NotRequested(
                    MetricNotRequestedReason::SnapshotUnavailable(
                        MetricSnapshotUnavailable::MalformedLine { line: 1 }
                    )
                ),
            },
            ..
        }
    ));
    let rows = fs::read_to_string(paths.event_file(accepted_day)).unwrap();
    assert!(
        rows.lines()
            .next()
            .unwrap()
            .contains(r#""kind":"session_start""#)
    );
}

#[test]
fn failed_session_start_records_reliability_without_observing_a_session() {
    let temporary = tempfile::tempdir().unwrap();
    let paths = StoragePaths::new(temporary.path());
    let failed_day = day(2026, 9, 10);

    let failed = record_session_start(
        temporary.path(),
        completed_at(2026, 9, 10),
        session_with_outcome(HookOutcome::InternalError),
        configuration(),
    );

    assert!(matches!(
        failed,
        RecordingOutcome::Persisted {
            publication: PublishOutcome {
                event: EventPublication::Published,
                metric: MetricPublication::Published,
            },
            ..
        }
    ));
    let event_rows: Vec<serde_json::Value> = fs::read_to_string(paths.event_file(failed_day))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(event_rows.len(), crate::agents::Agent::all().len());
    assert!(
        event_rows
            .iter()
            .all(|row| row["kind"] == "agent_configuration")
    );

    let private_state = fs::read_to_string(paths.state_file()).unwrap();
    let private_state = toml::from_str::<toml::Value>(&private_state).unwrap();
    assert!(
        private_state["identity"]
            .get("return-cohort-anchor")
            .is_none()
    );

    let metric_rows: Vec<serde_json::Value> = fs::read_to_string(paths.metrics_file(failed_day))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let hook = metric_rows
        .iter()
        .find(|row| row["kind"] == "hook_metrics" && row["hook"] == "session_start")
        .unwrap();
    assert_eq!(hook["outcomes"]["internal_error"], 1);

    let next = record_session_start(
        temporary.path(),
        completed_at(2026, 9, 11),
        session(),
        configuration(),
    );
    assert!(matches!(next, RecordingOutcome::Persisted { .. }));
    let next_rows: Vec<serde_json::Value> = fs::read_to_string(paths.event_file(day(2026, 9, 11)))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let session = next_rows
        .iter()
        .find(|row| row["kind"] == "session_start")
        .unwrap();
    assert_eq!(session["cohort_day"], 0);
}

#[test]
fn same_day_session_start_does_not_repeat_configuration() {
    let temporary = tempfile::tempdir().unwrap();
    let paths = StoragePaths::new(temporary.path());
    let accepted_day = day(2026, 9, 10);

    let first = record_session_start(
        temporary.path(),
        completed_at(2026, 9, 10),
        session(),
        configuration(),
    );
    let second = record_session_start(
        temporary.path(),
        completed_at(2026, 9, 10),
        session(),
        configuration(),
    );

    assert!(matches!(first, RecordingOutcome::Persisted { .. }));
    assert!(matches!(second, RecordingOutcome::Persisted { .. }));
    let rows: Vec<serde_json::Value> = fs::read_to_string(paths.event_file(accepted_day))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(
        rows.iter()
            .filter(|row| row["kind"] == "session_start")
            .count(),
        2
    );
    assert_eq!(
        rows.iter()
            .filter(|row| row["kind"] == "agent_configuration")
            .count(),
        crate::agents::Agent::all().len()
    );
}

#[test]
fn publication_failure_still_reports_persisted_and_releases_maintenance() {
    let temporary = tempfile::tempdir().unwrap();
    let writes = TestWrites::failing(TestWriteOperation::MetricSnapshot);
    let calls = writes.clone();
    let mut storage = storage(&temporary, writes);
    let expired = plant_expired_event(&storage.paths);

    let outcome =
        storage.record_hook_invocation(completed_at(2026, 9, 10), invocation(), configuration());

    assert!(matches!(
        outcome,
        RecordingOutcome::Persisted {
            publication: PublishOutcome {
                event: EventPublication::Published,
                metric: MetricPublication::Failed(MetricPublicationFailure::Write(
                    io::ErrorKind::Other
                )),
            },
            maintenance: Some(MaintenanceOutcome::Completed {
                removed_daily_files: 1,
                ..
            }),
        }
    ));
    assert_eq!(
        calls.calls(),
        [
            TestWriteOperation::PrivateState,
            TestWriteOperation::EventBatch,
            TestWriteOperation::MetricSnapshot,
        ]
    );
    assert!(storage.paths.state_file().is_file());
    assert!(!expired.exists());
}

#[test]
fn persistence_failure_stops_before_publication_and_maintenance() {
    let temporary = tempfile::tempdir().unwrap();
    let writes = TestWrites::failing(TestWriteOperation::PrivateState);
    let calls = writes.clone();
    let mut storage = storage(&temporary, writes);
    let expired = plant_expired_event(&storage.paths);

    let outcome =
        storage.record_hook_invocation(completed_at(2026, 9, 10), invocation(), configuration());

    assert!(matches!(
        outcome,
        RecordingOutcome::NotRecorded(NotRecordedReason::Persistence(
            PersistRecordingError::Write(io::ErrorKind::Other)
        ))
    ));
    assert_eq!(calls.calls(), [TestWriteOperation::PrivateState]);
    assert!(!storage.paths.state_file().exists());
    assert!(!storage.paths.metrics_file(day(2026, 9, 10)).exists());
    assert!(expired.exists());

    let retry =
        storage.record_hook_invocation(completed_at(2026, 9, 10), invocation(), configuration());

    assert!(matches!(
        retry,
        RecordingOutcome::Persisted {
            publication: PublishOutcome {
                event: EventPublication::Published,
                metric: MetricPublication::Published,
            },
            maintenance: Some(MaintenanceOutcome::Completed { .. }),
        }
    ));
    assert_eq!(
        calls.calls(),
        [
            TestWriteOperation::PrivateState,
            TestWriteOperation::PrivateState,
            TestWriteOperation::EventBatch,
            TestWriteOperation::MetricSnapshot,
        ]
    );
}

#[test]
fn due_configuration_survives_an_unsafe_metric_snapshot() {
    let temporary = tempfile::tempdir().unwrap();
    let writes = TestWrites::default();
    let calls = writes.clone();
    let mut storage = storage(&temporary, writes);
    let paths = storage.paths.clone();
    let expired = plant_expired_event(&paths);
    let unsafe_snapshot = paths.metrics_file(day(2026, 9, 10));
    let unsafe_bytes = b"{\n";
    fs::write(&unsafe_snapshot, unsafe_bytes).unwrap();

    let outcome =
        storage.record_hook_invocation(completed_at(2026, 9, 10), invocation(), configuration());

    assert!(matches!(
        outcome,
        RecordingOutcome::Persisted {
            publication: PublishOutcome {
                event: EventPublication::Published,
                metric: MetricPublication::NotRequested(
                    MetricNotRequestedReason::SnapshotUnavailable(
                        MetricSnapshotUnavailable::MalformedLine { line: 1 }
                    )
                ),
            },
            maintenance: Some(MaintenanceOutcome::Completed { .. }),
        }
    ));
    assert_eq!(
        calls.calls(),
        [
            TestWriteOperation::PrivateState,
            TestWriteOperation::EventBatch,
        ]
    );
    assert!(paths.state_file().is_file());
    assert!(paths.event_file(day(2026, 9, 10)).is_file());
    assert_eq!(fs::read(unsafe_snapshot).unwrap(), unsafe_bytes);
    assert!(!expired.exists());

    let second =
        storage.record_hook_invocation(completed_at(2026, 9, 10), invocation(), configuration());

    assert!(matches!(
        second,
        RecordingOutcome::NotRecorded(NotRecordedReason::MetricNotRequested(
            MetricNotRequestedReason::SnapshotUnavailable(
                MetricSnapshotUnavailable::MalformedLine { line: 1 }
            )
        ))
    ));
    assert_eq!(
        calls.calls(),
        [
            TestWriteOperation::PrivateState,
            TestWriteOperation::EventBatch,
        ]
    );
}

#[test]
fn failed_configuration_publication_is_not_retried_on_the_same_day() {
    let temporary = tempfile::tempdir().unwrap();
    let writes = TestWrites::failing(TestWriteOperation::EventBatch);
    let calls = writes.clone();
    let mut storage = storage(&temporary, writes);

    let first =
        storage.record_hook_invocation(completed_at(2026, 9, 10), invocation(), configuration());
    let second =
        storage.record_hook_invocation(completed_at(2026, 9, 10), invocation(), configuration());

    assert!(matches!(
        first,
        RecordingOutcome::Persisted {
            publication: PublishOutcome {
                event: EventPublication::Failed(_),
                metric: MetricPublication::Published,
            },
            ..
        }
    ));
    assert!(matches!(
        second,
        RecordingOutcome::Persisted {
            publication: PublishOutcome {
                event: EventPublication::NotRequested,
                metric: MetricPublication::Published,
            },
            maintenance: None,
        }
    ));
    assert_eq!(
        calls.calls(),
        [
            TestWriteOperation::PrivateState,
            TestWriteOperation::EventBatch,
            TestWriteOperation::MetricSnapshot,
            TestWriteOperation::PrivateState,
            TestWriteOperation::MetricSnapshot,
        ]
    );
}

#[test]
fn session_day_before_high_water_is_reported_without_writes() {
    let temporary = tempfile::tempdir().unwrap();
    let writes = TestWrites::default();
    let calls = writes.clone();
    let mut storage = storage(&temporary, writes);
    fs::write(storage.paths.state_file(), IDENTIFIER_WINDOW_TEST_STATE).unwrap();

    let outcome =
        storage.record_session_start(completed_at(2026, 8, 2), session(), configuration());

    assert!(matches!(
        outcome,
        RecordingOutcome::NotRecorded(NotRecordedReason::SessionObservation(
            SessionObservationError::Recording(RecordingObservationError::BeforeHighWater {
                observed_day,
                latest_opened_day,
            })
        )) if observed_day == day(2026, 8, 2)
            && latest_opened_day == day(2026, 8, 3)
    ));
    assert!(calls.calls().is_empty());
}

#[test]
fn malformed_private_state_stops_recording_and_cleanup() {
    let temporary = tempfile::tempdir().unwrap();
    let writes = TestWrites::default();
    let calls = writes.clone();
    let mut storage = storage(&temporary, writes);
    let paths = storage.paths.clone();
    let malformed = b"version = 1\n\n[identity]\nkey = \"unfinished\n";
    fs::write(paths.state_file(), malformed).unwrap();
    let expired = plant_expired_event(&paths);

    let outcome =
        storage.record_hook_invocation(completed_at(2026, 9, 10), invocation(), configuration());

    assert!(matches!(
        outcome,
        RecordingOutcome::NotRecorded(NotRecordedReason::State(OpenStateError::Load(
            LoadStateError::Content(_)
        )))
    ));
    assert!(calls.calls().is_empty());
    assert_eq!(fs::read(paths.state_file()).unwrap(), malformed);
    assert!(!paths.metrics_file(day(2026, 9, 10)).exists());
    assert!(!paths.event_file(day(2026, 9, 10)).exists());
    assert!(expired.exists());
}

#[test]
fn contention_is_not_recorded_and_creates_only_the_lock_boundary() {
    let temporary = tempfile::tempdir().unwrap();
    let held = Storage::try_acquire(temporary.path()).unwrap();
    let paths = held.paths.clone();

    let outcome = record_hook_invocation(
        temporary.path(),
        completed_at(2026, 9, 10),
        invocation(),
        configuration(),
    );

    assert!(matches!(
        outcome,
        RecordingOutcome::NotRecorded(NotRecordedReason::Lock(LockError::Contended))
    ));
    assert!(paths.lock_file().is_file());
    assert!(!paths.state_file().exists());
    assert!(!paths.metrics_file(day(2026, 9, 10)).exists());
    assert!(!paths.event_file(day(2026, 9, 10)).exists());
}

#[test]
fn a_day_before_the_high_water_mark_is_reported_without_writes() {
    let temporary = tempfile::tempdir().unwrap();
    let writes = TestWrites::default();
    let calls = writes.clone();
    let mut storage = storage(&temporary, writes);
    fs::write(storage.paths.state_file(), IDENTIFIER_WINDOW_TEST_STATE).unwrap();

    let outcome =
        storage.record_hook_invocation(completed_at(2026, 8, 2), invocation(), configuration());

    assert!(matches!(
        outcome,
        RecordingOutcome::NotRecorded(NotRecordedReason::Observation(
            RecordingObservationError::BeforeHighWater {
                observed_day,
                latest_opened_day,
            }
        )) if observed_day == day(2026, 8, 2)
            && latest_opened_day == day(2026, 8, 3)
    ));
    assert!(calls.calls().is_empty());
    assert_eq!(
        fs::read_to_string(storage.paths.state_file()).unwrap(),
        IDENTIFIER_WINDOW_TEST_STATE
    );
}

#[test]
fn a_future_daily_file_initializes_the_high_water_mark_and_pauses_recording() {
    let temporary = tempfile::tempdir().unwrap();
    let writes = TestWrites::default();
    let calls = writes.clone();
    let mut storage = storage(&temporary, writes);
    let future_day = day(2026, 9, 20);
    let observed_day = day(2026, 9, 10);
    let future_event = storage.paths.event_file(future_day);
    let future_bytes = b"future telemetry\n";
    fs::write(&future_event, future_bytes).unwrap();

    let outcome =
        storage.record_hook_invocation(completed_at(2026, 9, 10), invocation(), configuration());

    assert!(matches!(
        outcome,
        RecordingOutcome::NotRecorded(NotRecordedReason::Observation(
            RecordingObservationError::BeforeHighWater {
                observed_day: rejected_day,
                latest_opened_day,
            }
        )) if rejected_day == observed_day && latest_opened_day == future_day
    ));
    assert!(calls.calls().is_empty());
    assert!(!storage.paths.state_file().exists());
    assert!(!storage.paths.metrics_file(observed_day).exists());
    assert!(!storage.paths.event_file(observed_day).exists());
    assert_eq!(fs::read(future_event).unwrap(), future_bytes);
}

#[test]
fn a_day_before_the_identifier_window_is_reported_without_writes() {
    let temporary = tempfile::tempdir().unwrap();
    let writes = TestWrites::default();
    let calls = writes.clone();
    let mut storage = storage(&temporary, writes);
    let source = IDENTIFIER_WINDOW_TEST_STATE.replacen(
        "identifier-window-anchor = \"2026-08-03\"",
        "identifier-window-anchor = \"2026-08-10\"",
        1,
    );
    fs::write(storage.paths.state_file(), &source).unwrap();

    let outcome =
        storage.record_hook_invocation(completed_at(2026, 8, 5), invocation(), configuration());

    assert!(matches!(
        outcome,
        RecordingOutcome::NotRecorded(NotRecordedReason::Observation(
            RecordingObservationError::BeforeIdentifierWindow {
                observed_day,
                window_anchor,
            }
        )) if observed_day == day(2026, 8, 5)
            && window_anchor == day(2026, 8, 10)
    ));
    assert!(calls.calls().is_empty());
    assert_eq!(
        fs::read_to_string(storage.paths.state_file()).unwrap(),
        source
    );
}

#[test]
fn the_accepted_day_selects_the_metric_snapshot() {
    let temporary = tempfile::tempdir().unwrap();
    let mut storage = storage(&temporary, TestWrites::default());
    fs::write(storage.paths.state_file(), IDENTIFIER_WINDOW_TEST_STATE).unwrap();
    let stale_snapshot = storage.paths.metrics_file(day(2026, 8, 3));
    let stale_bytes = b"{\n";
    fs::write(&stale_snapshot, stale_bytes).unwrap();

    let outcome =
        storage.record_hook_invocation(completed_at(2026, 8, 4), invocation(), configuration());

    assert!(matches!(outcome, RecordingOutcome::Persisted { .. }));
    assert_eq!(fs::read(stale_snapshot).unwrap(), stale_bytes);
    assert!(storage.paths.metrics_file(day(2026, 8, 4)).is_file());
}

#[test]
fn preparation_projection_drops_foreign_serializer_errors() {
    let recognizable = "recognizable-private-serializer-detail";
    let metric_error = <serde_json::Error as serde::ser::Error>::custom(recognizable);
    let state_error = <toml::ser::Error as serde::ser::Error>::custom(recognizable);

    let metric = RecordingPreparationFailure::from(PrepareRecordingError::Metric(
        PrepareMetricSnapshotError::Serialize(metric_error),
    ));
    let state = RecordingPreparationFailure::from(PrepareRecordingError::PrivateState(
        StateEncodeError::Serialize(state_error),
    ));

    assert_eq!(metric, RecordingPreparationFailure::MetricSerialization);
    assert_eq!(state, RecordingPreparationFailure::StateSerialization);
    assert!(!format!("{metric:?}{state:?}").contains(recognizable));
    let failure = RecordingPreparationFailure::from(PrepareRecordingError::PrivateState(
        StateEncodeError::Invariant(StateInvariantError::MaintenanceAfterHighWater),
    ));

    assert_eq!(
        failure,
        RecordingPreparationFailure::StateInvariant(StateInvariantError::MaintenanceAfterHighWater)
    );
}

#[test]
fn metric_not_requested_uses_the_snapshot_diagnostic() {
    let reason =
        NotRecordedReason::MetricNotRequested(MetricNotRequestedReason::SnapshotUnavailable(
            MetricSnapshotUnavailable::MalformedLine { line: 3 },
        ));

    assert_eq!(
        reason.to_string(),
        "aggregate metric snapshot line 3 is malformed"
    );
}
