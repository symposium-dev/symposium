//! Root private state paired with every unpublished part of one recording.

use std::{error::Error, fmt, time::Duration};

use super::{
    ConfigurationDue, MaintenanceDue, TelemetryStateV1,
    aggregate::recording::{
        AggregateRecordingError, HookInvocationMetricObservation, PluginHookInvocationObservation,
    },
    lifecycle::{
        RecordingObservation, RecordingObservationError, SessionObservation,
        SessionObservationError,
    },
};
use crate::agents::Agent;
use crate::telemetry::{
    schema::{
        AgentConfigurationFields, AgentConfigurationV1, Architecture, CommandCoordinate,
        CommandOutcome, CommandV1, DroppedOperation, HookAgent, HookOutcome, HookSurface,
        LowVolumeRow, OperatingSystem, SessionStartFields, SessionStartKind, SessionStartV1,
        SupportedAgent, UtcDay, UtcSecond, VendorSessionId, duration_millis,
    },
    storage::{
        RecordingPersistenceAccess,
        events::EventBatch,
        metrics::{MetricSnapshot, MetricSnapshotUnavailable},
    },
};

/// Complete, immutable view of the per-user agent configuration.
///
/// Construction projects configured agents into a fixed version 1 bitmap.
/// Staging always walks [`SupportedAgent::ALL`], so a due attempt cannot emit
/// a partial snapshot or let duplicate configuration entries duplicate rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::telemetry) struct AgentConfigurationSnapshot {
    configured: [bool; SupportedAgent::ALL.len()],
    os: OperatingSystem,
    arch: Architecture,
}

impl AgentConfigurationSnapshot {
    /// Capture the current platform and configured supported agents.
    #[must_use]
    pub(in crate::telemetry) fn current(configured_agents: &[Agent]) -> Self {
        Self::for_platform(
            configured_agents,
            OperatingSystem::current(),
            Architecture::current(),
        )
    }

    fn for_platform(configured_agents: &[Agent], os: OperatingSystem, arch: Architecture) -> Self {
        let mut configured = [false; SupportedAgent::ALL.len()];
        for &agent in configured_agents {
            let agent = SupportedAgent::from(agent);
            configured[agent.snapshot_index()] = true;
        }

        Self {
            configured,
            os,
            arch,
        }
    }

    fn rows(self, recording: &super::BoundRecordingObservation<'_>) -> Vec<LowVolumeRow> {
        SupportedAgent::ALL
            .into_iter()
            .map(|agent| {
                LowVolumeRow::AgentConfiguration(AgentConfigurationV1::new(
                    recording,
                    self.os,
                    self.arch,
                    AgentConfigurationFields {
                        agent,
                        configured: self.configured[agent.snapshot_index()],
                    },
                ))
            })
            .collect()
    }
}

/// Inputs shared by the session-start event and its aggregate hook row.
///
/// The constructor fixes the hook surface to `session_start`, so the two
/// public halves cannot disagree about which operation they describe. This
/// value intentionally omits `Debug` because it borrows a raw vendor session
/// identifier.
pub(in crate::telemetry) struct SessionStartRecordingObservation<'a> {
    agent: HookAgent,
    outcome: HookOutcome,
    duration: Duration,
    start: SessionStartKind,
    vendor_session_id: Option<&'a VendorSessionId>,
    plugin_attempts: Vec<PluginHookInvocationObservation>,
}

impl<'a> SessionStartRecordingObservation<'a> {
    /// Admit the shared event and aggregate inputs for one session-start hook.
    ///
    /// Agent metadata outside the version 1 capability matrix is discarded at
    /// this boundary, before either public half can derive an identifier or
    /// classification from it.
    #[must_use]
    pub(in crate::telemetry) fn new(
        agent: HookAgent,
        outcome: HookOutcome,
        duration: Duration,
        start: SessionStartKind,
        vendor_session_id: Option<&'a VendorSessionId>,
        plugin_attempts: Vec<PluginHookInvocationObservation>,
    ) -> Self {
        let start = if agent.supplies_session_start_kind() {
            start
        } else {
            SessionStartKind::Unknown
        };
        let vendor_session_id = if agent.supplies_session_id() {
            vendor_session_id
        } else {
            None
        };

        Self {
            agent,
            outcome,
            duration,
            start,
            vendor_session_id,
            plugin_attempts,
        }
    }

    /// Whether this completed hook may become an authoritative session event.
    #[must_use]
    const fn records_session(&self) -> bool {
        matches!(self.outcome, HookOutcome::Ok)
    }

    fn into_invocation(self) -> HookInvocationMetricObservation<'a> {
        HookInvocationMetricObservation::admit(
            self.agent,
            HookSurface::SessionStart,
            self.outcome,
            self.duration,
            self.vendor_session_id,
            self.plugin_attempts,
            None,
        )
        .expect("BUG: every hook agent supports session-start telemetry")
    }

    fn into_parts(
        self,
        configuration: AgentConfigurationSnapshot,
    ) -> (SessionStartFields<'a>, HookInvocationMetricObservation<'a>) {
        let fields = SessionStartFields {
            agent: self.agent,
            os: configuration.os,
            arch: configuration.arch,
            start: self.start,
            vendor_session_id: self.vendor_session_id,
        };
        let metric = self.into_invocation();
        (fields, metric)
    }
}

/// Complete public inputs for one eligible top-level command.
///
/// The coordinate is already limited to the fixed built-in vocabulary or a
/// validated public plugin command. Arguments and private command names never
/// enter this boundary.
#[derive(Debug)]
#[must_use]
pub(in crate::telemetry) struct CommandRecordingObservation {
    command: CommandCoordinate,
    duration: Duration,
    outcome: CommandOutcome,
}

impl CommandRecordingObservation {
    /// Capture one completed eligible command without retaining its arguments.
    pub(in crate::telemetry) const fn new(
        command: CommandCoordinate,
        duration: Duration,
        outcome: CommandOutcome,
    ) -> Self {
        Self {
            command,
            duration,
            outcome,
        }
    }

    fn into_row(self, recording: &super::BoundRecordingObservation<'_>) -> LowVolumeRow {
        LowVolumeRow::Command(CommandV1::new(
            recording,
            self.command,
            duration_millis(self.duration),
            self.outcome,
        ))
    }
}

/// Optional low-volume publication belonging to one state-produced change.
#[derive(Debug)]
pub(in crate::telemetry) struct EventPublicationRequest {
    batch: EventBatch,
    operation: DroppedOperation,
}

impl EventPublicationRequest {
    #[must_use]
    pub(in crate::telemetry) const fn new(batch: EventBatch, operation: DroppedOperation) -> Self {
        Self { batch, operation }
    }

    /// Move the batch and storage-limit classification into persistence.
    pub(in crate::telemetry) fn into_parts(self) -> (EventBatch, DroppedOperation) {
        (self.batch, self.operation)
    }
}

/// Aggregate publication selected while building one recording change.
#[derive(Debug)]
pub(in crate::telemetry) enum MetricRecording {
    Staged(MetricSnapshot),
    NotRequested(MetricNotRequestedReason),
}

/// Why one accepted operation deliberately carries no aggregate snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::telemetry) enum MetricNotRequestedReason {
    NoAggregateRows,
    SnapshotUnavailable(MetricSnapshotUnavailable),
}

impl fmt::Display for MetricNotRequestedReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoAggregateRows => {
                formatter.write_str("the operation has no aggregate metric rows")
            }
            Self::SnapshotUnavailable(reason) => reason.fmt(formatter),
        }
    }
}

/// Whether a state-produced change has any public data to publish.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::telemetry) enum ChangePublication {
    Present,
    None(MetricNotRequestedReason),
}

/// One accepted recording transition sealed with the state it changed.
///
/// Construction also schedules opportunistic maintenance. Callers can inspect
/// the accepted day and choose which state-owned staging operation to run, but
/// cannot separate the observation, maintenance token, and private state.
#[must_use = "an observed recording must be staged or deliberately dropped"]
pub(in crate::telemetry) struct ObservedRecording {
    state: TelemetryStateV1,
    observation: RecordingObservation,
    maintenance_due: Option<MaintenanceDue>,
    configuration_due: Option<ConfigurationDue>,
}

/// One accepted session transition sealed with the state it changed.
///
/// Session staging extends the recording identity context with the selected
/// return cohort. Keeping both selections with the state prevents a caller
/// from binding the session against a different private-state value.
#[must_use = "an observed session must be staged or deliberately dropped"]
struct ObservedSession {
    state: TelemetryStateV1,
    observation: SessionObservation,
    maintenance_due: Option<MaintenanceDue>,
    configuration_due: Option<ConfigurationDue>,
}

/// One completed session-start hook sealed with the lifecycle it may advance.
///
/// Successful hooks carry the return-cohort transition needed by the
/// authoritative session row. Non-OK hooks carry only an ordinary recording
/// transition, so they can update reliability metrics without claiming that a
/// session was observed.
#[must_use = "an observed session-start must be staged or deliberately dropped"]
pub(in crate::telemetry) struct ObservedSessionStart<'a> {
    transition: SessionStartTransition,
    observation: SessionStartRecordingObservation<'a>,
}

enum SessionStartTransition {
    Session(ObservedSession),
    Recording(ObservedRecording),
}

/// Complete private and public changes selected for one recording operation.
///
/// The state layer binds an accepted observation once and derives every event
/// and aggregate row before it can construct this value. Locked storage is the
/// only boundary allowed to separate the parts.
#[must_use = "a recording change must enter the storage transaction or be dropped"]
pub(in crate::telemetry) struct RecordingChange {
    state: TelemetryStateV1,
    metric: MetricRecording,
    event: Option<EventPublicationRequest>,
    maintenance_due: Option<MaintenanceDue>,
}

impl RecordingChange {
    /// Report whether this change has any public data to publish.
    #[must_use]
    pub(in crate::telemetry) const fn publication(&self) -> ChangePublication {
        match (&self.metric, &self.event) {
            (MetricRecording::Staged(_), _) | (_, Some(_)) => ChangePublication::Present,
            (MetricRecording::NotRequested(reason), None) => ChangePublication::None(*reason),
        }
    }

    /// Move the complete change into the locked persistence transaction.
    pub(in crate::telemetry) fn into_persistence_parts(
        self,
        _access: RecordingPersistenceAccess,
    ) -> (
        TelemetryStateV1,
        MetricRecording,
        Option<EventPublicationRequest>,
        Option<MaintenanceDue>,
    ) {
        (self.state, self.metric, self.event, self.maintenance_due)
    }

    /// Build deliberately correlated or uncorrelated transaction fixtures.
    #[cfg(test)]
    pub(in crate::telemetry) const fn from_parts_for_test(
        state: TelemetryStateV1,
        metric: MetricRecording,
        event: Option<EventPublicationRequest>,
        maintenance_due: Option<MaintenanceDue>,
    ) -> Self {
        Self {
            state,
            metric,
            event,
            maintenance_due,
        }
    }

    /// Add a low-volume request to a state-produced transaction fixture.
    #[cfg(test)]
    pub(in crate::telemetry) fn with_event_for_test(
        mut self,
        event: EventPublicationRequest,
    ) -> Self {
        self.event = Some(event);
        self
    }
}

impl ObservedRecording {
    /// Return the UTC day accepted by the lifecycle transition.
    #[must_use]
    pub(in crate::telemetry) fn day(&self) -> UtcDay {
        self.observation.day()
    }

    /// Stage one hook invocation against the state changed by this transition.
    ///
    /// A loaded snapshot is updated from a bound recording context. An unsafe
    /// snapshot suppresses the aggregate half, while a due daily configuration
    /// batch can still make the change publishable. In either case the state
    /// transition, durable configuration marker, and maintenance receipt
    /// remain sealed inside the returned value.
    ///
    /// # Errors
    ///
    /// Returns an invocation-wide aggregate failure or a content-free event
    /// batch construction failure.
    pub(in crate::telemetry) fn stage_hook_invocation(
        self,
        snapshot: Result<MetricSnapshot, MetricSnapshotUnavailable>,
        invocation: HookInvocationMetricObservation<'_>,
        configuration: AgentConfigurationSnapshot,
    ) -> Result<RecordingChange, StageRecordingError> {
        let Self {
            mut state,
            observation,
            maintenance_due,
            configuration_due,
        } = self;
        let (metric, event) = {
            let recording = state
                .identity
                .bind_recording_observation(observation)
                .expect("BUG: an observed recording owns the state that accepted it");
            let event = stage_configuration(
                configuration_due,
                &recording,
                configuration,
                DroppedOperation::Configuration,
            )?;
            let metric = match snapshot {
                Ok(snapshot) => MetricRecording::Staged(
                    state
                        .aggregates
                        .stage_hook_invocation(&recording, snapshot, invocation)
                        .map_err(StageRecordingError::Aggregate)?
                        .into_snapshot(),
                ),
                Err(reason) => MetricRecording::NotRequested(
                    MetricNotRequestedReason::SnapshotUnavailable(reason),
                ),
            };
            (metric, event)
        };

        Ok(RecordingChange {
            state,
            metric,
            event,
            maintenance_due,
        })
    }

    /// Stage one eligible command and any due daily configuration snapshot.
    ///
    /// Commands have no aggregate half. Their event batch still shares the
    /// state-first persistence boundary and can release scheduled maintenance
    /// only after the private marker is durable.
    ///
    /// # Errors
    ///
    /// Returns a content-free event-batch construction failure.
    pub(in crate::telemetry) fn stage_command(
        self,
        command: CommandRecordingObservation,
        configuration: AgentConfigurationSnapshot,
    ) -> Result<RecordingChange, StageRecordingError> {
        let Self {
            state,
            observation,
            maintenance_due,
            configuration_due,
        } = self;
        let event = {
            let recording = state
                .identity
                .bind_recording_observation(observation)
                .expect("BUG: an observed recording owns the state that accepted it");
            let mut rows = Vec::with_capacity(1 + SupportedAgent::ALL.len());
            rows.push(command.into_row(&recording));
            append_configuration(configuration_due, &recording, configuration, &mut rows);
            EventPublicationRequest::new(
                EventBatch::build(recording.day(), rows)
                    .map_err(EventBatchStagingFailure::from)
                    .map_err(StageRecordingError::EventBatch)?,
                DroppedOperation::Command,
            )
        };

        Ok(RecordingChange {
            state,
            metric: MetricRecording::NotRequested(MetricNotRequestedReason::NoAggregateRows),
            event: Some(event),
            maintenance_due,
        })
    }
}

impl ObservedSession {
    /// Return the UTC day accepted by the lifecycle transition.
    #[must_use]
    fn day(&self) -> UtcDay {
        self.observation.recording().day()
    }

    /// Stage a completed session-start event and its aggregate hook metrics.
    ///
    /// The session and recording contexts are bound once. A due configuration
    /// snapshot joins the same event batch after the session row. Aggregate
    /// snapshot failure suppresses only the metric half; the low-volume batch
    /// can still anchor and publish the accepted session transition.
    ///
    /// # Errors
    ///
    /// Returns an invocation-wide aggregate failure or a content-free event
    /// batch construction failure.
    fn stage_session_start(
        self,
        snapshot: Result<MetricSnapshot, MetricSnapshotUnavailable>,
        session: SessionStartRecordingObservation<'_>,
        configuration: AgentConfigurationSnapshot,
    ) -> Result<RecordingChange, StageRecordingError> {
        let Self {
            mut state,
            observation,
            maintenance_due,
            configuration_due,
        } = self;
        let (metric, event) = {
            let session_observation = state
                .identity
                .bind_session_observation(observation)
                .expect("BUG: an observed session owns the state that accepted it");
            let (session_fields, invocation) = session.into_parts(configuration);
            let mut rows = Vec::with_capacity(1 + SupportedAgent::ALL.len());
            rows.push(LowVolumeRow::SessionStart(SessionStartV1::new(
                session_fields,
                &session_observation,
            )));
            append_configuration(
                configuration_due,
                session_observation.recording(),
                configuration,
                &mut rows,
            );
            let event = EventPublicationRequest::new(
                EventBatch::build(session_observation.recording().day(), rows)
                    .map_err(EventBatchStagingFailure::from)
                    .map_err(StageRecordingError::EventBatch)?,
                DroppedOperation::SessionStart,
            );
            let metric = match snapshot {
                Ok(snapshot) => MetricRecording::Staged(
                    state
                        .aggregates
                        .stage_hook_invocation(
                            session_observation.recording(),
                            snapshot,
                            invocation,
                        )
                        .map_err(StageRecordingError::Aggregate)?
                        .into_snapshot(),
                ),
                Err(reason) => MetricRecording::NotRequested(
                    MetricNotRequestedReason::SnapshotUnavailable(reason),
                ),
            };
            (metric, event)
        };

        Ok(RecordingChange {
            state,
            metric,
            event: Some(event),
            maintenance_due,
        })
    }
}

impl ObservedSessionStart<'_> {
    /// Return the UTC day accepted by the selected lifecycle transition.
    #[must_use]
    pub(in crate::telemetry) fn day(&self) -> UtcDay {
        match &self.transition {
            SessionStartTransition::Session(observed) => observed.day(),
            SessionStartTransition::Recording(observed) => observed.day(),
        }
    }

    /// Stage the session-start event when successful and hook metrics always.
    ///
    /// Non-OK hooks use the ordinary hook path, which can still publish a due
    /// configuration batch but cannot advance the return cohort or emit an
    /// authoritative session row.
    ///
    /// # Errors
    ///
    /// Returns an invocation-wide aggregate failure or a content-free event
    /// batch construction failure.
    pub(in crate::telemetry) fn stage(
        self,
        snapshot: Result<MetricSnapshot, MetricSnapshotUnavailable>,
        configuration: AgentConfigurationSnapshot,
    ) -> Result<RecordingChange, StageRecordingError> {
        match self.transition {
            SessionStartTransition::Session(observed) => {
                observed.stage_session_start(snapshot, self.observation, configuration)
            }
            SessionStartTransition::Recording(observed) => observed.stage_hook_invocation(
                snapshot,
                self.observation.into_invocation(),
                configuration,
            ),
        }
    }
}

impl TelemetryStateV1 {
    /// Observe a completed session-start through its outcome-appropriate lifecycle.
    ///
    /// Only an `ok` hook may advance the return cohort. Other terminal outcomes
    /// remain ordinary recording observations so their hook metrics cannot be
    /// mistaken for authoritative session reach.
    ///
    /// # Errors
    ///
    /// Returns an error if the completion timestamp cannot be accepted by the
    /// selected recording or session lifecycle.
    pub(in crate::telemetry) fn into_observed_session_start<'a>(
        self,
        completed_at: UtcSecond,
        observation: SessionStartRecordingObservation<'a>,
    ) -> Result<ObservedSessionStart<'a>, SessionObservationError> {
        let transition = if observation.records_session() {
            SessionStartTransition::Session(self.into_observed_session(completed_at)?)
        } else {
            SessionStartTransition::Recording(
                self.into_observed_recording(completed_at)
                    .map_err(SessionObservationError::from)?,
            )
        };

        Ok(ObservedSessionStart {
            transition,
            observation,
        })
    }

    /// Observe one recording operation and seal its state-owned receipts.
    ///
    /// The consuming boundary prevents callers from retaining a second copy of
    /// state after the identifier transition and maintenance scheduling have
    /// run.
    ///
    /// # Errors
    ///
    /// Returns an error if the completion timestamp cannot be accepted by the
    /// monotonic recording lifecycle. No sealed transition is produced.
    pub(in crate::telemetry) fn into_observed_recording(
        mut self,
        completed_at: UtcSecond,
    ) -> Result<ObservedRecording, RecordingObservationError> {
        let observation = self.apply_recording_observation(completed_at)?;
        let maintenance_due = self.schedule_maintenance(&observation);
        let configuration_due = self.schedule_configuration(&observation);
        Ok(ObservedRecording {
            state: self,
            observation,
            maintenance_due,
            configuration_due,
        })
    }

    /// Observe one session and seal both identity selections with their state.
    ///
    /// # Errors
    ///
    /// Returns an error if the completion timestamp cannot be accepted by the
    /// recording or return-cohort lifecycle. No sealed transition is produced.
    fn into_observed_session(
        mut self,
        completed_at: UtcSecond,
    ) -> Result<ObservedSession, SessionObservationError> {
        let observation = self.apply_session_observation(completed_at)?;
        let maintenance_due = self.schedule_maintenance(observation.recording());
        let configuration_due = self.schedule_configuration(observation.recording());
        Ok(ObservedSession {
            state: self,
            observation,
            maintenance_due,
            configuration_due,
        })
    }
}

fn stage_configuration(
    due: Option<ConfigurationDue>,
    recording: &super::BoundRecordingObservation<'_>,
    configuration: AgentConfigurationSnapshot,
    operation: DroppedOperation,
) -> Result<Option<EventPublicationRequest>, StageRecordingError> {
    let Some(due) = due else {
        return Ok(None);
    };
    let mut rows = Vec::with_capacity(SupportedAgent::ALL.len());
    append_configuration(Some(due), recording, configuration, &mut rows);
    let batch = EventBatch::build(recording.day(), rows)
        .map_err(EventBatchStagingFailure::from)
        .map_err(StageRecordingError::EventBatch)?;
    Ok(Some(EventPublicationRequest::new(batch, operation)))
}

fn append_configuration(
    due: Option<ConfigurationDue>,
    recording: &super::BoundRecordingObservation<'_>,
    configuration: AgentConfigurationSnapshot,
    rows: &mut Vec<LowVolumeRow>,
) {
    let Some(due) = due else {
        return;
    };
    debug_assert_eq!(
        due.day(),
        recording.day(),
        "BUG: configuration receipt and recording must share one accepted day"
    );
    rows.extend(configuration.rows(recording));
}

/// Failure while producing one state-owned recording change.
#[derive(Debug)]
pub(in crate::telemetry) enum StageRecordingError {
    Aggregate(AggregateRecordingError),
    EventBatch(EventBatchStagingFailure),
}

/// Content-free projection of an event-batch construction failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::telemetry) enum EventBatchStagingFailure {
    Empty,
    RowDayMismatch {
        row_index: usize,
        batch_day: UtcDay,
        row_day: UtcDay,
    },
    Serialization,
}

impl From<crate::telemetry::storage::events::EventBatchError> for EventBatchStagingFailure {
    fn from(error: crate::telemetry::storage::events::EventBatchError) -> Self {
        use crate::telemetry::storage::events::EventBatchError;

        match error {
            EventBatchError::Empty => Self::Empty,
            EventBatchError::RowDayMismatch {
                row_index,
                batch_day,
                row_day,
            } => Self::RowDayMismatch {
                row_index,
                batch_day,
                row_day,
            },
            EventBatchError::Serialize(_) => Self::Serialization,
        }
    }
}

impl fmt::Display for EventBatchStagingFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => formatter.write_str("telemetry event batch is empty"),
            Self::RowDayMismatch {
                row_index,
                batch_day,
                row_day,
            } => write!(
                formatter,
                "telemetry event row {row_index} belongs to {row_day}, not batch day {batch_day}"
            ),
            Self::Serialization => formatter.write_str("failed to serialize telemetry event batch"),
        }
    }
}

impl fmt::Display for StageRecordingError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Aggregate(_) => formatter.write_str("failed to stage aggregate recording"),
            Self::EventBatch(error) => error.fmt(formatter),
        }
    }
}

impl Error for StageRecordingError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Aggregate(error) => Some(error),
            Self::EventBatch(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use chrono::{TimeZone as _, Utc};

    use super::*;
    use crate::telemetry::{
        schema::{
            BuiltinCommand, CohortDay, HookAgent, HookOutcome, HookSurface, LowVolumeRow,
            StorageLimitV1, UtcSecond,
        },
        state::IDENTIFIER_WINDOW_TEST_STATE,
    };

    fn completed_at() -> UtcSecond {
        UtcSecond::from_datetime(Utc.with_ymd_and_hms(2026, 8, 3, 10, 2, 11).unwrap())
    }

    fn invocation() -> HookInvocationMetricObservation<'static> {
        HookInvocationMetricObservation::admit(
            HookAgent::Claude,
            HookSurface::UserPromptSubmit,
            HookOutcome::Ok,
            Duration::from_millis(7),
            None,
            Vec::new(),
            None,
        )
        .unwrap()
    }

    fn configuration() -> AgentConfigurationSnapshot {
        AgentConfigurationSnapshot::for_platform(
            &[Agent::Claude],
            OperatingSystem::Linux,
            Architecture::X86_64,
        )
    }

    fn command() -> CommandRecordingObservation {
        CommandRecordingObservation::new(
            CommandCoordinate::builtin(BuiltinCommand::Use),
            Duration::from_millis(17),
            CommandOutcome::Error,
        )
    }

    #[test]
    fn observed_recording_seals_daily_receipts_with_the_state_that_scheduled_them() {
        let state = TelemetryStateV1::decode_for_test(IDENTIFIER_WINDOW_TEST_STATE);
        let observed = state.into_observed_recording(completed_at()).unwrap();

        assert_eq!(observed.day(), completed_at().day());
        assert_eq!(
            observed.maintenance_due.as_ref().map(MaintenanceDue::day),
            Some(completed_at().day())
        );
        assert_eq!(
            observed
                .configuration_due
                .as_ref()
                .map(ConfigurationDue::day),
            Some(completed_at().day())
        );

        let change = observed
            .stage_hook_invocation(
                Err(MetricSnapshotUnavailable::MalformedLine { line: 3 }),
                invocation(),
                configuration(),
            )
            .unwrap();
        let observed_again = change
            .state
            .into_observed_recording(completed_at())
            .unwrap();

        assert!(observed_again.maintenance_due.is_none());
        assert!(observed_again.configuration_due.is_none());
    }

    #[test]
    fn observed_session_seals_identity_transitions_and_daily_receipts() {
        let state = TelemetryStateV1::decode_for_test(IDENTIFIER_WINDOW_TEST_STATE);
        let observed = state.into_observed_session(completed_at()).unwrap();

        assert_eq!(observed.day(), completed_at().day());
        let ObservedSession {
            state,
            observation,
            maintenance_due,
            configuration_due,
        } = observed;
        assert_eq!(
            maintenance_due.as_ref().map(MaintenanceDue::day),
            Some(completed_at().day())
        );
        assert_eq!(
            configuration_due.as_ref().map(ConfigurationDue::day),
            Some(completed_at().day())
        );

        let bound = state.bind_session_observation(observation).unwrap();
        assert_eq!(bound.cohort_day(), CohortDay::D0);
        assert_eq!(bound.recording().day(), completed_at().day());
    }

    #[test]
    fn due_configuration_keeps_an_unavailable_hook_snapshot_publishable() {
        let state = TelemetryStateV1::decode_for_test(IDENTIFIER_WINDOW_TEST_STATE);
        let reason = MetricSnapshotUnavailable::MalformedLine { line: 3 };

        let change = state
            .into_observed_recording(completed_at())
            .unwrap()
            .stage_hook_invocation(Err(reason), invocation(), configuration())
            .unwrap();

        assert_eq!(change.publication(), ChangePublication::Present);
    }

    #[test]
    fn command_staging_is_event_only_and_keeps_daily_receipts_sealed() {
        let state = TelemetryStateV1::decode_for_test(IDENTIFIER_WINDOW_TEST_STATE);

        let change = state
            .into_observed_recording(completed_at())
            .unwrap()
            .stage_command(command(), configuration())
            .unwrap();

        assert_eq!(change.publication(), ChangePublication::Present);
        assert!(matches!(
            change.metric,
            MetricRecording::NotRequested(MetricNotRequestedReason::NoAggregateRows)
        ));
        assert_eq!(
            change.maintenance_due.as_ref().map(MaintenanceDue::day),
            Some(completed_at().day())
        );
        let (batch, operation) = change.event.unwrap().into_parts();
        assert_eq!(batch.day(), completed_at().day());
        assert_eq!(operation, DroppedOperation::Command);
    }

    #[test]
    fn configuration_snapshot_emits_every_supported_agent_once() {
        let mut state = TelemetryStateV1::decode_for_test(IDENTIFIER_WINDOW_TEST_STATE);
        let observation = state.observe_recording(completed_at()).unwrap();
        let recording = state.bind_recording_observation(observation).unwrap();

        let rows: Vec<_> = AgentConfigurationSnapshot::for_platform(
            &[Agent::Claude, Agent::Claude],
            OperatingSystem::Linux,
            Architecture::X86_64,
        )
        .rows(&recording)
        .into_iter()
        .map(|row| serde_json::to_value(row).unwrap())
        .collect();
        let agents: Vec<_> = rows
            .iter()
            .map(|row| row["agent"].as_str().unwrap())
            .collect();

        assert_eq!(rows.len(), SupportedAgent::ALL.len());
        assert_eq!(
            agents,
            [
                "antigravity",
                "claude",
                "codex",
                "copilot",
                "goose",
                "kiro",
                "opencode",
            ]
        );
        assert_eq!(
            rows.iter()
                .filter(|row| row["configured"] == serde_json::Value::Bool(true))
                .count(),
            1
        );
        assert_eq!(rows[1]["agent"], "claude");
        assert_eq!(rows[1]["configured"], true);
        assert!(rows.iter().all(|row| row["day"] == "2026-08-03"));
    }

    #[test]
    fn session_start_admission_normalizes_agent_capabilities() {
        let vendor_session_id = VendorSessionId::new("raw-vendor-session".to_owned());
        let cases = [
            (HookAgent::Antigravity, SessionStartKind::Unknown, true),
            (HookAgent::Claude, SessionStartKind::Fresh, true),
            (HookAgent::Codex, SessionStartKind::Fresh, true),
            (HookAgent::Copilot, SessionStartKind::Fresh, false),
            (HookAgent::Kiro, SessionStartKind::Unknown, true),
        ];

        for (agent, expected_start, expects_session_id) in cases {
            let observation = SessionStartRecordingObservation::new(
                agent,
                HookOutcome::Ok,
                Duration::ZERO,
                SessionStartKind::Fresh,
                Some(&vendor_session_id),
                Vec::new(),
            );

            assert_eq!(observation.start, expected_start);
            assert_eq!(observation.vendor_session_id.is_some(), expects_session_id);
        }
    }

    #[test]
    fn session_start_stages_one_event_batch_and_the_shared_aggregate_half() {
        let state = TelemetryStateV1::decode_for_test(IDENTIFIER_WINDOW_TEST_STATE);
        let session = SessionStartRecordingObservation::new(
            HookAgent::Claude,
            HookOutcome::Ok,
            Duration::from_millis(7),
            SessionStartKind::Fresh,
            None,
            Vec::new(),
        );

        let change = state
            .into_observed_session(completed_at())
            .unwrap()
            .stage_session_start(
                Ok(MetricSnapshot::empty_for_test(completed_at().day())),
                session,
                configuration(),
            )
            .unwrap();

        assert_eq!(change.publication(), ChangePublication::Present);
        assert!(matches!(change.metric, MetricRecording::Staged(_)));
        let (batch, operation) = change.event.unwrap().into_parts();
        assert_eq!(batch.day(), completed_at().day());
        assert_eq!(operation, DroppedOperation::SessionStart);
    }

    #[test]
    fn event_batch_errors_drop_foreign_serializer_details() {
        let recognizable = "recognizable-private-serializer-detail";
        let error = <serde_json::Error as serde::ser::Error>::custom(recognizable);

        let projected = EventBatchStagingFailure::from(
            crate::telemetry::storage::events::EventBatchError::Serialize(error),
        );

        assert_eq!(projected, EventBatchStagingFailure::Serialization);
        assert!(!format!("{projected:?}").contains(recognizable));
    }

    #[test]
    fn no_aggregate_rows_without_an_event_is_distinguishable_from_snapshot_failure() {
        let state = TelemetryStateV1::decode_for_test(IDENTIFIER_WINDOW_TEST_STATE);
        let change = RecordingChange::from_parts_for_test(
            state,
            MetricRecording::NotRequested(MetricNotRequestedReason::NoAggregateRows),
            None,
            None,
        );

        assert_eq!(
            change.publication(),
            ChangePublication::None(MetricNotRequestedReason::NoAggregateRows)
        );
    }

    #[test]
    fn staged_metrics_and_low_volume_events_each_make_publication_present() {
        let day = completed_at().day();
        let metric_change = RecordingChange::from_parts_for_test(
            TelemetryStateV1::decode_for_test(IDENTIFIER_WINDOW_TEST_STATE),
            MetricRecording::Staged(MetricSnapshot::empty_for_test(day)),
            None,
            None,
        );
        let event = EventPublicationRequest::new(
            EventBatch::build(
                day,
                vec![LowVolumeRow::StorageLimit(StorageLimitV1::new(
                    day,
                    DroppedOperation::Command,
                ))],
            )
            .unwrap(),
            DroppedOperation::Command,
        );
        let event_change = RecordingChange::from_parts_for_test(
            TelemetryStateV1::decode_for_test(IDENTIFIER_WINDOW_TEST_STATE),
            MetricRecording::NotRequested(MetricNotRequestedReason::NoAggregateRows),
            Some(event),
            None,
        );

        assert_eq!(metric_change.publication(), ChangePublication::Present);
        assert_eq!(event_change.publication(), ChangePublication::Present);
    }
}
