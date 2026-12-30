//! Private telemetry state and its lifecycle.
#![cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the state schema is built before persistence uses it."
    )
)]

use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error as _};

use super::{
    identity::{IdentifierWindowScope, IdentityKey, ReturnCohortScope, state_key_hex},
    schema::UtcDay,
};

/// The only private-state schema version understood by this binary.
pub(super) const STATE_VERSION: u64 = 1;

mod aggregate;
mod codec;
mod extension_invocation;
mod hook;
mod lifecycle;
mod open_day;
mod plugin_hook;
mod public_row_budget;
mod recording;
mod session_counts;
mod session_pair;
mod staged_entries;

pub(in crate::telemetry) use aggregate::StageCommit;
pub(in crate::telemetry) use aggregate::recording::HookInvocationMetricObservation;
pub(in crate::telemetry) use codec::{
    StateContentError, StateDecodeError, StateEncodeError, StateInvariantError, decode, encode,
};
pub(in crate::telemetry) use extension_invocation::{
    ExtensionSessionCountBaseline, ExtensionSessionCountSnapshot, ExtensionSessionCountUpdateError,
    SelectedExtensionInvocationAggregate,
};
pub(in crate::telemetry) use lifecycle::{
    BoundRecordingObservation, BoundSessionObservation, ConfigurationDue, MaintenanceDue,
    RecordingObservationError, SessionObservationError,
};
pub(in crate::telemetry) use open_day::DayBeforeCurrent;
pub(in crate::telemetry) use plugin_hook::SelectedPluginHookAggregate;
#[cfg_attr(
    not(test),
    expect(
        unused_imports,
        reason = "state-owned low-volume recording consumes this request in the next branch"
    )
)]
pub(in crate::telemetry) use recording::EventPublicationRequest;
pub(in crate::telemetry) use recording::{
    AgentConfigurationSnapshot, ChangePublication, CommandRecordingObservation,
    MetricNotRequestedReason, MetricRecording, RecordingChange, SessionStartRecordingObservation,
    StageRecordingError,
};
pub(in crate::telemetry) use session_counts::{
    HookSessionCountSnapshot, HookSessionCountTracker, HookSessionCountUpdateError,
};

#[cfg(test)]
pub(in crate::telemetry) use {
    extension_invocation::ExtensionInvocationAggregateStore, hook::HookAggregateStore,
    plugin_hook::PluginHookAggregateStore, public_row_budget::MAX_PUBLIC_ROWS_PER_DAY,
};

#[cfg(test)]
pub(in crate::telemetry) const IDENTIFIER_WINDOW_TEST_STATE: &str = r#"version = 1

[identity]
key = "4242424242424242424242424242424242424242424242424242424242424242"
identifier-window-anchor = "2026-08-03"
latest-opened-day = "2026-08-03"

[aggregates.hook]
day = "2026-08-03"
entries = []

[aggregates.plugin-hook]
day = "2026-08-03"
public-rows-spent = 0
entries = []

[aggregates.extension-invocation]
day = "2026-08-03"
public-rows-spent = 0
entries = []
"#;

#[cfg(test)]
fn empty_aggregate_state_toml(day: &str) -> String {
    format!(
        "\n[aggregates.hook]\nday = \"{day}\"\nentries = []\n\n\
         [aggregates.plugin-hook]\nday = \"{day}\"\npublic-rows-spent = 0\nentries = []\n\n\
         [aggregates.extension-invocation]\nday = \"{day}\"\npublic-rows-spent = 0\nentries = []\n"
    )
}

/// Build a recording context inside the shared test state's identifier window.
#[cfg(test)]
pub(in crate::telemetry) fn recording_observation(
    state: &mut TelemetryStateV1,
) -> BoundRecordingObservation<'_> {
    use chrono::{TimeZone as _, Utc};

    let completed_at = super::schema::UtcSecond::from_datetime(
        Utc.with_ymd_and_hms(2026, 8, 3, 10, 2, 11).unwrap(),
    );
    let observation = state.observe_recording(completed_at).unwrap();
    state.bind_recording_observation(observation).unwrap()
}

/// The initial schema version of `telemetry-state.toml`.
///
/// Exact rather than permissive, unlike a row's `SchemaVersion`: a row written by
/// a newer binary is classified as an unknown schema and skipped, but private
/// single-writer state must never be half-understood.
#[derive(Clone, Copy, PartialEq, Eq)]
struct StateVersion;

impl Serialize for StateVersion {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_u64(STATE_VERSION)
    }
}

impl<'de> Deserialize<'de> for StateVersion {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let version = u64::deserialize(deserializer)?;
        if version != STATE_VERSION {
            return Err(D::Error::custom(format_args!(
                "expected telemetry state version {STATE_VERSION}, found {version}"
            )));
        }

        Ok(Self)
    }
}

/// Version 1 of the complete private telemetry state file.
///
/// A field may be absent only when absence represents a real lifecycle state,
/// in which case its type records that explicitly. Once this version ships,
/// adding a required field needs a migration or a new state version; a default
/// must not silently turn malformed state into valid state.
#[cfg_attr(test, derive(PartialEq, Eq))]
pub(super) struct TelemetryStateV1 {
    version: StateVersion,
    storage_limit_day: Option<UtcDay>,
    last_maintenance_attempt_day: Option<UtcDay>,
    last_configuration_attempt_day: Option<UtcDay>,
    identity: IdentityState,
    aggregates: aggregate::AggregateState,
}

impl TelemetryStateV1 {
    /// Decode complete private state through the production codec for tests.
    #[cfg(test)]
    pub(in crate::telemetry) fn decode_for_test(source: &str) -> Self {
        decode(source.as_bytes()).expect("test private state must decode")
    }

    /// Create private state anchored to the day recording first needs identity.
    ///
    /// The return cohort remains absent until a session is observed.
    ///
    /// # Errors
    ///
    /// Returns an error when the operating system cannot generate a secret key.
    pub(in crate::telemetry) fn new(
        identifier_window_anchor: UtcDay,
    ) -> Result<Self, getrandom::Error> {
        let key = IdentityKey::generate()?;
        Ok(Self::with_key(identifier_window_anchor, key))
    }

    /// Construct state from identity material that has already been generated.
    #[must_use]
    fn with_key(identifier_window_anchor: UtcDay, key: IdentityKey) -> Self {
        Self {
            version: StateVersion,
            storage_limit_day: None,
            last_maintenance_attempt_day: None,
            last_configuration_attempt_day: None,
            identity: IdentityState {
                key,
                identifier_window_anchor,
                return_cohort_anchor: None,
                latest_opened_day: identifier_window_anchor,
            },
            aggregates: aggregate::AggregateState::new(identifier_window_anchor),
        }
    }

    /// Return the newest UTC day this state permits storage to modify.
    #[must_use]
    pub(in crate::telemetry) fn latest_opened_day(&self) -> UtcDay {
        self.identity.latest_opened_day
    }

    /// Return the UTC day whose low-volume event log has been closed.
    #[must_use]
    pub(in crate::telemetry) fn storage_limit_day(&self) -> Option<UtcDay> {
        self.storage_limit_day
    }

    /// Whether low-volume event appends have stopped for `day`.
    #[must_use]
    pub(in crate::telemetry) fn event_recording_is_stopped(&self, day: UtcDay) -> bool {
        self.storage_limit_day == Some(day)
    }

    /// Stop low-volume event appends for one UTC day.
    ///
    /// A later day does not match this value, so day rollover restores event
    /// recording without a second mutable flag.
    pub(in crate::telemetry) fn stop_event_recording(&mut self, day: UtcDay) {
        self.storage_limit_day = Some(day);
    }

    /// Forget every private-state value paired with cleared public data.
    pub(in crate::telemetry) fn clear_recorded_data(&mut self) {
        self.storage_limit_day = None;
        self.aggregates.clear();
    }

    /// Bind the stored key to the active identifier-window anchor.
    ///
    /// Call this only after applying any lifecycle transition for the current
    /// operation, so every derived identifier uses the state that will be
    /// persisted before its row is appended.
    #[must_use]
    fn identifier_window_scope(&self) -> IdentifierWindowScope<'_> {
        self.identity.identifier_window_scope()
    }

    /// Bind the stored key to the active return-cohort anchor, when present.
    ///
    /// A newly enabled or reset recorder has no return cohort until its first
    /// session observation. Call this after applying that observation so a D31
    /// rollover uses the newly selected anchor.
    #[must_use]
    fn return_cohort_scope(&self) -> Option<ReturnCohortScope<'_>> {
        let anchor = self.identity.return_cohort_anchor?;
        Some(ReturnCohortScope::new(
            &self.identity.key,
            anchor.to_string(),
        ))
    }
}

/// Stable identity material and the dates that define its rotation windows.
#[derive(Serialize, Deserialize)]
#[cfg_attr(test, derive(PartialEq, Eq))]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct IdentityState {
    #[serde(with = "state_key_hex")]
    key: IdentityKey,
    identifier_window_anchor: UtcDay,
    #[serde(skip_serializing_if = "Option::is_none")]
    return_cohort_anchor: Option<UtcDay>,
    latest_opened_day: UtcDay,
}

impl IdentityState {
    #[must_use]
    fn identifier_window_scope(&self) -> IdentifierWindowScope<'_> {
        IdentifierWindowScope::new(&self.key, self.identifier_window_anchor.to_string())
    }

    #[must_use]
    fn return_cohort_scope(&self) -> Option<ReturnCohortScope<'_>> {
        let anchor = self.return_cohort_anchor?;
        Some(ReturnCohortScope::new(&self.key, anchor.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use chrono::{NaiveDate, TimeZone as _, Utc};

    use super::{
        IdentityKey, StateContentError, StateDecodeError, TelemetryStateV1, decode, encode,
    };
    use crate::telemetry::{
        identity::RetentionDimension,
        schema::{UtcDay, UtcSecond},
    };

    const KEY: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    const GENERATED_KEY_BYTE: u8 = 0x42;
    /// Lowercase hexadecimal encoding of 32 [`GENERATED_KEY_BYTE`] bytes.
    const GENERATED_KEY: &str = "4242424242424242424242424242424242424242424242424242424242424242";

    fn day(year: i32, month: u32, day: u32) -> UtcDay {
        UtcDay::from_date(NaiveDate::from_ymd_opt(year, month, day).unwrap())
    }

    fn state_with_return_cohort(key: &str) -> String {
        state_with_anchors(key, "2026-09-10", "2026-08-11")
    }

    fn state_with_anchors(
        key: &str,
        identifier_window_anchor: &str,
        return_cohort_anchor: &str,
    ) -> String {
        let identity = format!(
            "version = 1\n\n[identity]\nkey = \"{key}\"\nidentifier-window-anchor = \"{identifier_window_anchor}\"\nreturn-cohort-anchor = \"{return_cohort_anchor}\"\nlatest-opened-day = \"{identifier_window_anchor}\"\n"
        );
        identity + &super::empty_aggregate_state_toml(identifier_window_anchor)
    }

    fn state_without_return_cohort(key: &str) -> String {
        let identity = format!(
            "version = 1\n\n[identity]\nkey = \"{key}\"\nidentifier-window-anchor = \"2026-09-10\"\nlatest-opened-day = \"2026-09-10\"\n"
        );
        identity + &super::empty_aggregate_state_toml("2026-09-10")
    }

    /// Decode `source` while keeping invalid state out of assertion diagnostics.
    ///
    /// Destructures rather than calling `unwrap_err`, which would need `Debug` on
    /// the state: the identity key deliberately has no formatting traits.
    fn rejection(source: &str) -> StateDecodeError {
        let Err(error) = decode(source.as_bytes()) else {
            panic!("accepted invalid telemetry state:\n{source}");
        };

        error
    }

    fn assert_invalid_state_with_location(error: StateDecodeError) {
        assert!(matches!(
            error,
            StateDecodeError::Malformed(StateContentError::InvalidState {
                line: Some(_),
                column: Some(_),
            })
        ));
    }

    #[test]
    fn version_one_state_round_trips_in_canonical_form() {
        let source = state_with_return_cohort(KEY);

        let state = TelemetryStateV1::decode_for_test(&source);
        let serialized = encode(&state).unwrap();

        assert_eq!(serialized, source);
    }

    #[test]
    fn new_state_starts_an_identity_window_without_a_return_cohort() {
        let day = day(2026, 9, 10);

        let state = TelemetryStateV1::new(day).unwrap();

        assert_eq!(state.identity.identifier_window_anchor, day);
        assert!(state.identity.return_cohort_anchor.is_none());
        assert_eq!(state.latest_opened_day(), day);
        assert!(!state.event_recording_is_stopped(day));
    }

    #[test]
    fn storage_limit_day_round_trips_and_only_stops_its_own_day() {
        let stopped_day = day(2026, 9, 10);
        let mut state = TelemetryStateV1::new(stopped_day).unwrap();
        state.stop_event_recording(stopped_day);

        let encoded = encode(&state).unwrap();
        let decoded = TelemetryStateV1::decode_for_test(&encoded);

        assert_eq!(decoded.storage_limit_day(), Some(stopped_day));
        assert!(decoded.event_recording_is_stopped(stopped_day));
        assert!(!decoded.event_recording_is_stopped(day(2026, 9, 11)));
    }

    #[test]
    fn clear_restores_low_volume_event_recording() {
        let stopped_day = day(2026, 9, 10);
        let mut state = TelemetryStateV1::new(stopped_day).unwrap();
        state.stop_event_recording(stopped_day);

        state.clear_recorded_data();

        assert!(!state.event_recording_is_stopped(stopped_day));
    }

    #[test]
    fn clear_preserves_the_maintenance_throttle() {
        let accepted_day = day(2026, 9, 10);
        let mut state = TelemetryStateV1::new(accepted_day).unwrap();
        let accepted = state
            .observe_recording(UtcSecond::from_datetime(
                Utc.with_ymd_and_hms(2026, 9, 10, 12, 0, 0).unwrap(),
            ))
            .unwrap();
        let _ = state.schedule_maintenance(&accepted).unwrap();

        state.clear_recorded_data();

        assert_eq!(state.last_maintenance_attempt_day, Some(accepted_day));
        assert!(state.schedule_maintenance(&accepted).is_none());
    }

    #[test]
    fn clear_preserves_the_configuration_throttle() {
        let accepted_day = day(2026, 9, 10);
        let mut state = TelemetryStateV1::new(accepted_day).unwrap();
        let accepted = state
            .observe_recording(UtcSecond::from_datetime(
                Utc.with_ymd_and_hms(2026, 9, 10, 12, 0, 0).unwrap(),
            ))
            .unwrap();
        let _ = state.schedule_configuration(&accepted).unwrap();

        state.clear_recorded_data();

        assert_eq!(state.last_configuration_attempt_day, Some(accepted_day));
        assert!(state.schedule_configuration(&accepted).is_none());
    }

    #[test]
    fn generated_state_has_the_canonical_initial_file_shape() {
        let key = IdentityKey::generate_with::<Infallible>(|bytes| {
            bytes.fill(GENERATED_KEY_BYTE);
            Ok(())
        })
        .unwrap();

        let state = TelemetryStateV1::with_key(day(2026, 9, 10), key);
        let serialized = encode(&state).unwrap();

        let (_, aggregate_body) = serialized
            .split_once("\n[aggregates.hook]")
            .expect("fresh state contains its aggregate section");
        let aggregate_section = format!("\n[aggregates.hook]{aggregate_body}");
        assert_eq!(
            aggregate_section,
            super::empty_aggregate_state_toml("2026-09-10")
        );

        let expected = state_without_return_cohort(GENERATED_KEY);
        assert_eq!(serialized, expected);
    }

    #[test]
    fn state_without_an_observed_session_has_no_return_cohort() {
        let source = state_without_return_cohort(KEY);

        let state = TelemetryStateV1::decode_for_test(&source);
        let serialized = encode(&state).unwrap();

        assert!(state.identity.return_cohort_anchor.is_none());
        assert!(state.return_cohort_scope().is_none());
        assert_eq!(serialized, source);
    }

    #[test]
    fn return_cohort_scope_uses_the_return_cohort_anchor() {
        let first =
            TelemetryStateV1::decode_for_test(&state_with_anchors(KEY, "2026-09-10", "2026-08-11"));
        let second =
            TelemetryStateV1::decode_for_test(&state_with_anchors(KEY, "2026-09-10", "2026-08-12"));

        let first_subject = first
            .return_cohort_scope()
            .expect("fixture has an observed-session cohort")
            .derive(&RetentionDimension);
        let second_subject = second
            .return_cohort_scope()
            .expect("fixture has an observed-session cohort")
            .derive(&RetentionDimension);

        assert_ne!(first_subject, second_subject);
    }

    #[test]
    fn future_state_version_is_rejected() {
        let source = state_with_return_cohort(KEY).replacen("version = 1", "version = 2", 1);

        let result = decode(source.as_bytes());

        assert!(matches!(
            result,
            Err(StateDecodeError::UnsupportedVersion(2))
        ));
    }

    #[test]
    fn unknown_top_level_field_is_rejected() {
        let source = state_with_return_cohort(KEY).replacen(
            "\n[identity]",
            "\nunexpected = true\n\n[identity]",
            1,
        );

        assert_invalid_state_with_location(rejection(&source));
    }

    #[test]
    fn unknown_identity_field_is_rejected() {
        let mut source = state_with_return_cohort(KEY);
        source.push_str("unexpected = true\n");

        assert_invalid_state_with_location(rejection(&source));
    }

    #[test]
    fn latest_opened_day_is_required() {
        let source =
            state_without_return_cohort(KEY).replace("latest-opened-day = \"2026-09-10\"\n", "");

        assert_invalid_state_with_location(rejection(&source));
    }

    #[test]
    fn identity_key_must_have_exactly_64_digits() {
        let one_short = &KEY[..KEY.len() - 1];
        let one_long = format!("{KEY}0");

        for key in ["", one_short, &one_long] {
            assert_invalid_state_with_location(rejection(&state_with_return_cohort(key)));
        }
    }

    #[test]
    fn identity_key_must_use_lowercase_hexadecimal() {
        for key in [KEY.to_uppercase(), KEY.replacen('f', "g", 1)] {
            assert_invalid_state_with_location(rejection(&state_with_return_cohort(&key)));
        }
    }

    #[test]
    fn identity_anchor_must_be_a_canonical_utc_day() {
        let source = state_with_return_cohort(KEY).replacen("2026-09-10", "2026-9-10", 1);

        assert_invalid_state_with_location(rejection(&source));
    }
}
