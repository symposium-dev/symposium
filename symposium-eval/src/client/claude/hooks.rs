//! The hook runs a Claude Code transcript reports, with `--include-hook-events`.
//!
//! A `hook_response` says everything about its run, so each with a readable event and
//! outcome is a run, whether or not its `hook_started` was seen. Starts matter only for a
//! hook that never answered: one left over when reading ends is
//! [`HookResult::NoResponse`]. Claude Code does not promise unique `hook_id`s, so a start
//! pairs with a response by its ID, event and name together, and a repeated ID damages
//! nothing.

use std::collections::{HashMap, VecDeque, hash_map::Entry};
use std::num::NonZeroUsize;

use serde_json::value::RawValue;

use crate::observe::client_hook::{
    ClientHooks, Completeness, EvidenceGap, HookEvent, HookResult, HookRun, HookRuns,
    TranscriptSpan,
};

/// The events whose every run Claude Code reports, `SessionStart` before `init` and
/// `Stop` before `result`.
pub(super) const OBSERVED: &[HookEvent] = &[HookEvent::SessionStart, HookEvent::Stop];

/// Larger than the hook runs of any session; past it, runs are no longer kept.
const MAX_KEPT: usize = 64 * 1024 * 1024;

/// Enough to diagnose a damaged transcript without allowing malformed events to grow
/// the observation record without bound. The last slot records that the limit itself
/// was reached.
const MAX_GAPS: usize = 1024;

/// A hook event's fields, raw from its line. Its output is skipped unread: it can be
/// large, and nothing reads it.
#[derive(Debug, Default)]
pub(super) struct HookFields<'a> {
    pub(super) hook_id: Option<&'a RawValue>,
    pub(super) hook_name: Option<&'a RawValue>,
    pub(super) hook_event: Option<&'a RawValue>,
    pub(super) outcome: Option<&'a RawValue>,
    pub(super) exit_code: Option<&'a RawValue>,
}

/// What pairs a start with its response: its ID, name and event.
type Key = (String, String, String);

/// The hook runs a transcript showed.
#[derive(Debug)]
pub(super) struct Hooks {
    runs: Vec<HookRun>,
    /// Starts awaiting their response, in transcript order.
    open: HashMap<Key, VecDeque<NonZeroUsize>>,
    /// The bytes of what is kept, at most `limit`.
    kept: usize,
    limit: usize,
    exhausted: bool,
    gaps: Vec<EvidenceGap>,
    ending_line: Option<NonZeroUsize>,
}

impl Hooks {
    pub(super) fn new() -> Self {
        Self::keeping(MAX_KEPT)
    }

    fn keeping(limit: usize) -> Self {
        Self {
            runs: Vec::new(),
            open: HashMap::new(),
            kept: 0,
            limit,
            exhausted: false,
            gaps: Vec::new(),
            ending_line: None,
        }
    }

    /// Reads a hook event of `subtype`. A `hook_started` or `hook_response` that cannot
    /// be read could hide a run; other hook events, such as `hook_progress`, say nothing
    /// about how one ended.
    pub(super) fn event(&mut self, subtype: &str, fields: &HookFields<'_>, line: NonZeroUsize) {
        let text = |raw: Option<&RawValue>| serde_json::from_str::<String>(raw?.get()).ok();
        let (id, name, event) = (
            text(fields.hook_id),
            text(fields.hook_name),
            text(fields.hook_event),
        );
        match subtype {
            "hook_started" => match (id, name, event) {
                (Some(id), Some(name), Some(event)) => self.started((id, name, event), line),
                _ => self.gap(EvidenceGap::UnreadableRun { line }),
            },
            "hook_response" => match (event, text(fields.outcome)) {
                (Some(event), Some(outcome)) => {
                    // Detail, so one that cannot be read is left out, not the run.
                    let exit_code = fields
                        .exit_code
                        .and_then(|raw| serde_json::from_str(raw.get()).ok());
                    let key = id.zip(name).map(|(id, name)| (id, name, event.clone()));
                    self.responded(key, &event, &outcome, exit_code, line);
                }
                _ => self.gap(EvidenceGap::UnreadableRun { line }),
            },
            _ => {}
        }
    }

    fn started(&mut self, key: Key, line: NonZeroUsize) {
        // An entry costs its size even when its fields are empty.
        let bytes = size_of::<(Key, NonZeroUsize)>() + key.0.len() + key.1.len() + key.2.len();
        if self.keep(bytes, line) {
            self.open.entry(key).or_default().push_back(line);
        }
    }

    /// A response, paired with a start by `key` when its ID and name could be read.
    fn responded(
        &mut self,
        key: Option<Key>,
        event: &str,
        outcome: &str,
        exit_code: Option<i32>,
        line: NonZeroUsize,
    ) {
        if !self.keep(size_of::<HookRun>() + event.len() + outcome.len(), line) {
            return;
        }
        let started_line = match key {
            Some(key) => self.take_start(key),
            None => {
                self.gap(EvidenceGap::UnpairedResponse { line });
                None
            }
        };
        self.runs.push(HookRun {
            event: HookEvent::named(event),
            result: HookResult::reported(outcome, exit_code),
            source: TranscriptSpan::responded(started_line, line),
        });
    }

    fn take_start(&mut self, key: Key) -> Option<NonZeroUsize> {
        let Entry::Occupied(mut open) = self.open.entry(key) else {
            return None;
        };
        let started = open.get_mut().pop_front();
        if open.get().is_empty() {
            open.remove();
        }
        started
    }

    /// Whether `bytes` more can be kept. Past the limit, the record is damaged.
    fn keep(&mut self, bytes: usize, line: NonZeroUsize) -> bool {
        if self.exhausted {
            return false;
        }
        if self.kept + bytes > self.limit {
            self.exhausted = true;
            self.gap(EvidenceGap::ObservationLimit { line: Some(line) });
            return false;
        }
        self.kept += bytes;
        true
    }

    /// This session's `result` arrived.
    pub(super) fn finish_at(&mut self, line: NonZeroUsize) {
        self.ending_line = Some(line);
    }

    pub(super) fn transcript_damaged(&mut self, line: Option<NonZeroUsize>) {
        self.gap(EvidenceGap::TranscriptDamaged { line });
    }

    pub(super) fn provenance_mismatch(&mut self, line: Option<NonZeroUsize>) {
        self.gap(EvidenceGap::ProvenanceMismatch { line });
    }

    pub(super) fn unattributed(&mut self, line: NonZeroUsize) {
        self.gap(EvidenceGap::UnattributedRun { line });
    }

    fn gap(&mut self, gap: EvidenceGap) {
        if self.gaps.len() < MAX_GAPS - 1 {
            self.gaps.push(gap);
        } else if self.gaps.len() == MAX_GAPS - 1 {
            let line = match gap {
                EvidenceGap::TranscriptDamaged { line }
                | EvidenceGap::ProvenanceMismatch { line } => line,
                EvidenceGap::UnattributedRun { line }
                | EvidenceGap::UnpairedResponse { line }
                | EvidenceGap::UnreadableRun { line } => Some(line),
                EvidenceGap::ObservationLimit { line } => line,
                EvidenceGap::SourceUnavailable | EvidenceGap::SessionEndMissing => None,
            };
            self.gaps.push(EvidenceGap::ObservationLimit { line });
        }
    }

    pub(super) fn evidence(mut self) -> ClientHooks {
        let open = std::mem::take(&mut self.open);
        for ((_, _, event), starts) in open {
            self.runs
                .extend(starts.into_iter().map(|started_line| HookRun {
                    event: HookEvent::named(&event),
                    result: HookResult::NoResponse,
                    source: TranscriptSpan::unanswered(started_line),
                }));
        }
        self.runs.sort_by_key(|run| run.source.first_line());
        if self.ending_line.is_none() {
            self.gap(EvidenceGap::SessionEndMissing);
        }
        let completeness = match (self.ending_line, self.gaps.is_empty()) {
            (Some(ending_line), true) => Completeness::Complete { ending_line },
            _ => Completeness::from_gaps(self.gaps),
        };
        ClientHooks::Reported(HookRuns::new(self.runs, OBSERVED, completeness))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    enum Line {
        Started(&'static str, &'static str),
        Response(&'static str, &'static str, &'static str),
    }

    fn key(id: &str, event: &str) -> Key {
        (id.to_owned(), event.to_owned(), event.to_owned())
    }

    fn read(hooks: &mut Hooks, lines: &[Line]) {
        for (index, line) in lines.iter().enumerate() {
            let source = NonZeroUsize::new(index + 1).unwrap();
            match *line {
                Line::Started(id, event) => hooks.started(key(id, event), source),
                Line::Response(id, event, outcome) => {
                    hooks.responded(Some(key(id, event)), event, outcome, Some(0), source);
                }
            }
        }
    }

    fn reported(hooks: Hooks) -> HookRuns {
        let ClientHooks::Reported(runs) = hooks.evidence() else {
            unreachable!("Claude Code reports hooks");
        };
        runs
    }

    /// The runs `lines` show, read to the session's end.
    fn runs(lines: &[Line]) -> Vec<(HookEvent, HookResult)> {
        let mut hooks = Hooks::new();
        read(&mut hooks, lines);
        hooks.finish_at(NonZeroUsize::new(lines.len() + 1).unwrap());
        let runs = reported(hooks);
        assert!(matches!(runs.completeness(), Completeness::Complete { .. }));
        runs.runs()
            .iter()
            .map(|run| (run.event.clone(), run.result.clone()))
            .collect()
    }

    fn run(event: HookEvent, result: HookResult) -> (HookEvent, HookResult) {
        (event, result)
    }

    const SUCCEEDED: HookResult = HookResult::Succeeded { exit_code: Some(0) };

    #[test]
    fn a_response_is_a_run_with_or_without_its_start() {
        let paired = [
            Line::Started("1", "Stop"),
            Line::Response("1", "Stop", "success"),
        ];
        let alone = [Line::Response("1", "Stop", "success")];

        assert_eq!(runs(&paired), [run(HookEvent::Stop, SUCCEEDED)]);
        assert_eq!(runs(&alone), [run(HookEvent::Stop, SUCCEEDED)]);
    }

    #[test]
    fn a_start_without_its_response_is_unanswered() {
        let lines = [Line::Started("1", "Stop")];

        assert_eq!(runs(&lines), [run(HookEvent::Stop, HookResult::NoResponse)]);
    }

    #[test]
    fn a_repeated_id_pairs_one_start_with_each_response() {
        let two_starts = [
            Line::Started("1", "Stop"),
            Line::Started("1", "Stop"),
            Line::Response("1", "Stop", "success"),
        ];
        let two_responses = [
            Line::Response("1", "Stop", "success"),
            Line::Response("1", "Stop", "success"),
        ];

        assert_eq!(
            runs(&two_starts),
            [
                run(HookEvent::Stop, SUCCEEDED),
                run(HookEvent::Stop, HookResult::NoResponse)
            ]
        );
        assert_eq!(
            runs(&two_responses),
            vec![run(HookEvent::Stop, SUCCEEDED); 2]
        );
    }

    #[test]
    fn a_response_for_another_event_leaves_its_start_unanswered() {
        let lines = [
            Line::Started("1", "Stop"),
            Line::Response("1", "SessionStart", "success"),
        ];

        assert_eq!(
            runs(&lines),
            [
                run(HookEvent::Stop, HookResult::NoResponse),
                run(HookEvent::SessionStart, SUCCEEDED)
            ]
        );
    }

    #[test]
    fn an_unpairable_response_is_kept_without_claiming_an_exact_run_count() {
        let mut hooks = Hooks::new();
        hooks.started(key("1", "Stop"), NonZeroUsize::new(1).unwrap());
        hooks.responded(None, "Stop", "success", None, NonZeroUsize::new(2).unwrap());
        hooks.finish_at(NonZeroUsize::new(3).unwrap());

        let hooks = reported(hooks);
        assert_eq!(
            hooks
                .runs()
                .iter()
                .map(|run| (run.event.clone(), run.result.clone()))
                .collect::<Vec<_>>(),
            [
                run(HookEvent::Stop, HookResult::NoResponse),
                run(HookEvent::Stop, HookResult::Succeeded { exit_code: None })
            ]
        );
        assert!(matches!(
            hooks.completeness(),
            Completeness::Incomplete { .. }
        ));
        assert_eq!(
            hooks.completeness().gaps().collect::<Vec<_>>(),
            [EvidenceGap::UnpairedResponse {
                line: NonZeroUsize::new(2).unwrap()
            }]
        );
    }

    #[test]
    fn each_outcome_is_kept_and_an_unknown_one_decides_nothing() {
        let result_of = |outcome| runs(&[Line::Response("1", "Stop", outcome)])[0].1.clone();
        let exit_code = Some(0);

        assert_eq!(result_of("error"), HookResult::Failed { exit_code });
        assert_eq!(result_of("cancelled"), HookResult::Cancelled { exit_code });
        assert_eq!(
            result_of("blocked"),
            HookResult::Other {
                outcome: "blocked".to_owned(),
                exit_code
            }
        );
    }

    #[test]
    fn an_event_the_adapter_does_not_observe_is_kept() {
        let mut hooks = Hooks::new();
        read(
            &mut hooks,
            &[Line::Response("1", "Notification", "success")],
        );
        hooks.finish_at(NonZeroUsize::new(2).unwrap());
        let runs = reported(hooks);
        let notification = HookEvent::Other("Notification".to_owned());

        assert_eq!(runs.runs()[0].event, notification);
        assert!(!runs.observes(&notification));
        assert!(runs.observes(&HookEvent::Stop));
    }

    #[test]
    fn damage_or_no_ending_leaves_the_record_incomplete() {
        let mut damaged = Hooks::new();
        damaged.transcript_damaged(Some(NonZeroUsize::new(1).unwrap()));
        damaged.finish_at(NonZeroUsize::new(2).unwrap());

        for hooks in [damaged, Hooks::new()] {
            assert!(matches!(
                reported(hooks).completeness(),
                Completeness::Incomplete { .. }
            ));
        }
    }

    #[test]
    fn starts_and_responses_past_the_limit_are_not_kept() {
        // Room for one entry each: its size, then "1" and "Stop" twice, or "Stop" and
        // "success".
        let mut starts = Hooks::keeping(size_of::<(Key, usize)>() + 9);
        read(
            &mut starts,
            &[Line::Started("1", "Stop"), Line::Started("2", "Stop")],
        );
        starts.finish_at(NonZeroUsize::new(3).unwrap());
        let mut responses = Hooks::keeping(size_of::<HookRun>() + 11);
        let lines = [
            Line::Response("1", "Stop", "success"),
            Line::Response("2", "Stop", "success"),
            // Small enough by itself, but the record stays closed after the limit.
            Line::Response("3", "", ""),
        ];
        read(&mut responses, &lines);
        responses.finish_at(NonZeroUsize::new(3).unwrap());

        let starts = reported(starts);
        assert_eq!(
            starts
                .runs()
                .iter()
                .map(|run| (run.event.clone(), run.result.clone()))
                .collect::<Vec<_>>(),
            [run(HookEvent::Stop, HookResult::NoResponse)]
        );
        assert!(matches!(
            starts.completeness(),
            Completeness::Incomplete { .. }
        ));
        // The success already kept still stands.
        let responses = reported(responses);
        assert_eq!(
            responses
                .runs()
                .iter()
                .map(|run| (run.event.clone(), run.result.clone()))
                .collect::<Vec<_>>(),
            [run(HookEvent::Stop, SUCCEEDED)]
        );
        assert!(matches!(
            responses.completeness(),
            Completeness::Incomplete { .. }
        ));
    }

    #[test]
    fn a_response_past_the_limit_does_not_erase_its_retained_start() {
        let key = key("1", "Stop");
        let one_start = size_of::<(Key, NonZeroUsize)>() + key.0.len() + key.1.len() + key.2.len();
        let mut hooks = Hooks::keeping(one_start);
        hooks.started(key.clone(), NonZeroUsize::new(1).unwrap());
        hooks.responded(
            Some(key),
            "Stop",
            "success",
            Some(0),
            NonZeroUsize::new(2).unwrap(),
        );
        hooks.finish_at(NonZeroUsize::new(3).unwrap());

        let hooks = reported(hooks);

        assert_eq!(hooks.runs()[0].result, HookResult::NoResponse);
        assert!(matches!(
            hooks.completeness().gaps().next(),
            Some(EvidenceGap::ObservationLimit { line: Some(line) })
                if line == NonZeroUsize::new(2).unwrap()
        ));
    }

    #[test]
    fn responses_with_empty_fields_still_use_up_the_limit() {
        let mut hooks = Hooks::keeping(size_of::<HookRun>());
        for number in 1..=3 {
            let line = NonZeroUsize::new(number).unwrap();
            hooks.responded(None, "", "", None, line);
        }
        hooks.finish_at(NonZeroUsize::new(4).unwrap());

        let runs = reported(hooks);
        assert_eq!(runs.runs().len(), 1);
        assert!(matches!(
            runs.completeness(),
            Completeness::Incomplete { .. }
        ));
    }

    #[test]
    fn too_many_gaps_are_bounded_without_inventing_a_source_line() {
        let mut hooks = Hooks::new();
        for number in 1..MAX_GAPS {
            hooks.unattributed(NonZeroUsize::new(number).unwrap());
        }

        let hooks = reported(hooks);
        let gaps = hooks.completeness().gaps().collect::<Vec<_>>();

        assert_eq!(gaps.len(), MAX_GAPS);
        assert_eq!(
            gaps.last(),
            Some(&EvidenceGap::ObservationLimit { line: None })
        );
    }

    #[test]
    fn a_response_keeps_both_source_lines_and_an_unanswered_start_keeps_its_line() {
        let mut paired = Hooks::new();
        read(
            &mut paired,
            &[
                Line::Started("1", "Stop"),
                Line::Response("1", "Stop", "success"),
            ],
        );
        paired.finish_at(NonZeroUsize::new(3).unwrap());
        let paired = reported(paired);
        let run = &paired.runs()[0];

        assert_eq!(run.source.started_line(), NonZeroUsize::new(1));
        assert_eq!(run.source.response_line(), NonZeroUsize::new(2));

        let mut unanswered = Hooks::new();
        read(&mut unanswered, &[Line::Started("1", "Stop")]);
        let unanswered = reported(unanswered);
        let run = &unanswered.runs()[0];
        assert_eq!(run.source.started_line(), NonZeroUsize::new(1));
        assert_eq!(run.source.response_line(), None);
    }
}

/// Hook events read from whole transcripts, beside the events they share a stream with.
#[cfg(test)]
mod reading {
    use std::num::NonZeroUsize;
    use std::path::Path;

    use serde_json::json;
    use uuid::Uuid;

    use crate::client::claude::fixtures::{FINISHED, SESSION, before, from, recorded_session};
    use crate::client::claude::transcript::read_text;
    use crate::client::claude::version;
    use crate::client::{Completion, Reading};
    use crate::observe::client_hook::{
        ClientHooks, Completeness, EvidenceGap, HookEvent, HookResult, HookRuns, TranscriptSpan,
    };

    fn read(transcript: &str) -> Reading {
        read_text(
            transcript,
            Path::new("/trial/project"),
            recorded_session(),
            version::MINIMUM,
            &[],
        )
    }

    /// The recorded session, with `lines` just before its `result`.
    fn with(lines: &[serde_json::Value]) -> String {
        let added: String = lines.iter().map(|line| format!("{line}\n")).collect();
        format!(
            "{}{added}{}",
            before(FINISHED, "result"),
            from(FINISHED, "result")
        )
    }

    fn system(subtype: serde_json::Value, rest: serde_json::Value) -> serde_json::Value {
        let mut line = json!({ "type": "system", "subtype": subtype, "session_id": SESSION });
        line.as_object_mut()
            .unwrap()
            .extend(rest.as_object().unwrap().clone());
        line
    }

    fn stop_response(outcome: &str) -> serde_json::Value {
        system(
            "hook_response".into(),
            json!({ "hook_id": "2", "hook_name": "Stop", "hook_event": "Stop",
                    "stdout": "", "stderr": "", "exit_code": 0, "outcome": outcome }),
        )
    }

    fn hooks(reading: &Reading) -> (Vec<(HookEvent, HookResult)>, bool) {
        let runs = reported(reading);
        let observations = runs
            .runs()
            .iter()
            .map(|run| (run.event.clone(), run.result.clone()))
            .collect();
        let complete = matches!(runs.completeness(), Completeness::Complete { .. });
        (observations, complete)
    }

    fn reported(reading: &Reading) -> &HookRuns {
        let ClientHooks::Reported(runs) = &reading.hooks else {
            panic!("Claude Code reports hooks");
        };
        runs
    }

    fn finished(reading: &Reading) -> bool {
        matches!(reading.completion, Ok(Completion::Finished))
    }

    const SESSION_START: (HookEvent, HookResult) = (
        HookEvent::SessionStart,
        HookResult::Succeeded { exit_code: Some(0) },
    );

    const STOP: (HookEvent, HookResult) = (
        HookEvent::Stop,
        HookResult::Succeeded { exit_code: Some(0) },
    );

    #[test]
    fn the_recorded_session_start_hook_is_a_complete_record() {
        let reading = read(FINISHED);

        assert_eq!(hooks(&reading), (vec![SESSION_START], true));
        assert_eq!(
            reported(&reading).runs()[0].source,
            TranscriptSpan::responded(NonZeroUsize::new(1), NonZeroUsize::new(2).unwrap())
        );
    }

    #[test]
    fn a_stop_hook_before_the_result_is_read() {
        let reading = read(&with(&[stop_response("success")]));

        assert_eq!(hooks(&reading), (vec![SESSION_START, STOP], true));
    }

    #[test]
    fn progress_is_skipped_whatever_session_it_names() {
        let mut unscoped = system("hook_progress".into(), json!({ "hook_id": "2" }));
        unscoped.as_object_mut().unwrap().remove("session_id");
        let mut foreign = system("hook_progress".into(), json!({ "hook_id": "3" }));
        foreign["session_id"] = Uuid::new_v4().to_string().into();

        let reading = read(&with(&[unscoped, foreign]));

        assert!(finished(&reading));
        assert_eq!(hooks(&reading), (vec![SESSION_START], true));
    }

    #[test]
    fn progress_and_unknown_subtypes_are_skipped() {
        let progress = system(
            "hook_progress".into(),
            json!({ "hook_id": "2", "stdout": "x" }),
        );
        let odd = system(5.into(), json!({}));

        let reading = read(&with(&[progress, odd]));

        assert!(finished(&reading));
        assert_eq!(hooks(&reading), (vec![SESSION_START], true));
    }

    #[test]
    fn an_exit_code_that_cannot_be_read_is_left_out() {
        let mut response = stop_response("success");
        response["exit_code"] = "0".into();

        let reading = read(&with(&[response]));

        let stop = (HookEvent::Stop, HookResult::Succeeded { exit_code: None });
        assert_eq!(hooks(&reading), (vec![SESSION_START, stop], true));
    }

    #[test]
    fn a_hook_line_that_cannot_be_read_damages_only_the_hook_record() {
        let mut broken = stop_response("success");
        broken.as_object_mut().unwrap().remove("outcome");
        let line = NonZeroUsize::new(before(FINISHED, "result").lines().count() + 1).unwrap();

        let reading = read(&with(&[broken]));

        assert!(finished(&reading));
        // A success already read still stands beside the damage.
        assert_eq!(hooks(&reading), (vec![SESSION_START], false));
        assert_eq!(
            reported(&reading).completeness().gaps().collect::<Vec<_>>(),
            [EvidenceGap::UnreadableRun { line }]
        );
    }

    #[test]
    fn another_sessions_hook_line_is_a_mismatch() {
        let mut foreign = stop_response("success");
        foreign["session_id"] = Uuid::new_v4().to_string().into();
        let line = NonZeroUsize::new(before(FINISHED, "result").lines().count() + 1).unwrap();

        let reading = read(&with(&[foreign]));

        assert!(reading.completion.is_err());
        assert!(!hooks(&reading).1);
        assert!(
            reported(&reading)
                .completeness()
                .gaps()
                .any(|gap| gap == EvidenceGap::ProvenanceMismatch { line: Some(line) })
        );
    }

    #[test]
    fn a_session_without_its_result_cannot_be_a_complete_record() {
        let started = system(
            "hook_started".into(),
            json!({ "hook_id": "2", "hook_name": "Stop", "hook_event": "Stop" }),
        );
        let unfinished = format!("{}{started}\n", before(FINISHED, "result"));

        let reading = read(&unfinished);

        let stop = (HookEvent::Stop, HookResult::NoResponse);
        assert_eq!(hooks(&reading), (vec![SESSION_START, stop], false));
        assert!(
            reported(&reading)
                .completeness()
                .gaps()
                .any(|gap| gap == EvidenceGap::SessionEndMissing)
        );
    }

    #[test]
    fn an_unattributed_hook_run_is_an_explicit_gap() {
        let mut response = stop_response("success");
        response.as_object_mut().unwrap().remove("session_id");
        let line = NonZeroUsize::new(before(FINISHED, "result").lines().count() + 1).unwrap();

        let reading = read(&with(&[response]));

        assert!(finished(&reading));
        assert!(
            reported(&reading)
                .completeness()
                .gaps()
                .any(|gap| gap == EvidenceGap::UnattributedRun { line })
        );
    }
}
