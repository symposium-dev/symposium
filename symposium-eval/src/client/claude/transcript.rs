//! Reading a Claude Code transcript (`stream-json`, one event per line) once, for its
//! ending, provenance, summary, skill loads and hook runs.
//!
//! Only `system/init` and `result` must have the expected shape; other events are
//! skipped, so a new event kind leaves the transcript readable. A message's payload is
//! decoded only for its tool calls, so a reshaped message damages them, never the ending.
//!
//! Reading continues past a bad line, so later evidence still counts. A mismatch
//! outranks a malformed line: another session's transcript says nothing about this one.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::value::RawValue;
use uuid::Uuid;

use super::activity;
use super::calls::{Calls, Scope};
use super::hooks::{HookFields, Hooks};
use super::loads::Skills;
use super::version::Version;
use crate::client::{
    Completion, InstalledSkill, Malformation, ProvenanceError, Reading, SessionIntroduction,
    Summary, Tokens, TranscriptError, Unusable, Usage,
};
use crate::jsonl::{self, Line, MAX_LINE};

/// Every event, read once, borrowed from its line. Its parts stay raw until something
/// reads them, so a part only the tool call record reads cannot make the line malformed.
#[derive(Debug, Deserialize)]
struct Event<'a> {
    #[serde(rename = "type", borrow)]
    kind: Cow<'a, str>,
    /// Not every system event has one.
    #[serde(borrow)]
    subtype: Option<&'a RawValue>,
    #[serde(borrow)]
    session_id: Option<&'a RawValue>,
    #[serde(borrow)]
    message: Option<&'a RawValue>,
    #[serde(borrow)]
    hook_id: Option<&'a RawValue>,
    #[serde(borrow)]
    hook_name: Option<&'a RawValue>,
    #[serde(borrow)]
    hook_event: Option<&'a RawValue>,
    #[serde(borrow)]
    outcome: Option<&'a RawValue>,
    #[serde(borrow)]
    exit_code: Option<&'a RawValue>,
}

/// A `system/init` event: who the client says it is.
#[derive(Debug, Deserialize)]
struct Init {
    session_id: String,
    claude_code_version: String,
    model: Option<String>,
    /// Where Claude Code ran, which a relative tool path is resolved against.
    cwd: Option<PathBuf>,
}

/// A `result` event.
#[derive(Debug, Deserialize)]
struct Ending<'a> {
    session_id: String,
    subtype: String,
    is_error: bool,
    /// The final message, or an API error in Claude Code's words.
    result: Option<String>,
    /// What went wrong, on the result an error ends with, which has no `result`.
    #[serde(default)]
    errors: Vec<String>,
    /// Tokens by model, subagents' included. Read apart, so a reshaped one leaves the
    /// ending readable.
    #[serde(rename = "modelUsage", borrow)]
    model_usage: Option<&'a RawValue>,
}

/// One model's entry in `modelUsage`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModelTokens {
    input_tokens: u64,
    output_tokens: u64,
    cache_read_input_tokens: u64,
    cache_creation_input_tokens: u64,
}

/// The state of reading one transcript.
struct Reader<'a> {
    session: String,
    version: Version,
    completion: Completion,
    model: Option<String>,
    usage: Usage,
    response: Option<String>,
    /// Whether an `init` has been seen. One that cannot be read counts: the transcript
    /// is then malformed, not unattributed.
    introduced: bool,
    /// A matching result appeared before an introduction. This is not itself a
    /// provenance error: if no introduction follows, it proves only that the client
    /// never reached the session boundary.
    ended_before_introduction: bool,
    /// Why the transcript cannot say how the session ended, if it cannot.
    unusable: Option<Unusable>,
    calls: Calls,
    hooks: Hooks,
    skills: &'a [InstalledSkill],
}

/// Reads the transcript at `path`, of `session` run by Claude Code `version` in
/// `project`, for its completion and how it shows each of `skills` reaching the agent.
pub(super) fn read(
    path: &Path,
    project: &Path,
    session: Uuid,
    version: Version,
    skills: &[InstalledSkill],
) -> Reading {
    let mut reader = Reader::new(project, session, version, skills);
    match File::open(path) {
        Ok(file) => reader.lines(BufReader::new(file), path),
        Err(source) => reader.unreadable(TranscriptError::Read {
            path: path.to_owned(),
            source,
        }),
    }
    reader.reading()
}

/// [`read`], for a transcript held in memory.
#[cfg(test)]
pub(super) fn read_text(
    text: &str,
    project: &Path,
    session: Uuid,
    version: Version,
    skills: &[InstalledSkill],
) -> Reading {
    let mut reader = Reader::new(project, session, version, skills);
    reader.lines(text.as_bytes(), Path::new("transcript.jsonl"));
    reader.reading()
}

impl<'a> Reader<'a> {
    fn new(
        project: &'a Path,
        session: Uuid,
        version: Version,
        skills: &'a [InstalledSkill],
    ) -> Self {
        Self {
            session: session.to_string(),
            version,
            completion: Completion::Missing,
            model: None,
            usage: Usage::Unknown,
            response: None,
            introduced: false,
            ended_before_introduction: false,
            unusable: None,
            calls: Calls::new(project),
            hooks: Hooks::new(),
            skills,
        }
    }

    /// Reads `transcript`, found at `path`, a line at a time, since tool results can make
    /// it large. A line longer than [`MAX_LINE`] is malformed and skipped unread, since
    /// the client chose its size; reading goes on, so a later mismatch still shows.
    fn lines(&mut self, mut transcript: impl BufRead, path: &Path) {
        let mut line = Vec::new();
        for number in 1.. {
            match jsonl::next_line(&mut transcript, &mut line) {
                Ok(Line::End) => break,
                Ok(Line::Read) => {}
                Ok(Line::TooLong) => {
                    self.unreadable(TranscriptError::Malformed {
                        line: number,
                        problem: Malformation::TooLong { limit: MAX_LINE },
                    });
                    continue;
                }
                Err(source) => {
                    let path = path.to_owned();
                    return self.unreadable(TranscriptError::Read { path, source });
                }
            }
            if line.trim_ascii().is_empty() {
                continue;
            }
            if let Err(error) = self.line(&line, number) {
                self.unreadable(error);
            }
        }
    }

    /// Reads one event. An error is a line the ending may rest on that cannot be read.
    fn line(&mut self, line: &[u8], number: usize) -> Result<(), TranscriptError> {
        let source_line = NonZeroUsize::new(number).expect("transcript lines start at one");
        let event: Event<'_> = parse(line, number)?;
        match &*event.kind {
            "system" => {
                // A subtype that is not a string names no event the adapter reads.
                let subtype = event
                    .subtype
                    .map(|raw| serde_json::from_str::<String>(raw.get()));
                match subtype {
                    Some(Ok(subtype)) if subtype == "init" => {
                        self.introduced = true;
                        self.init(parse(line, number)?, source_line);
                    }
                    // Other hook events, such as `hook_progress`, say nothing about how
                    // a run ended.
                    Some(Ok(subtype)) if matches!(&*subtype, "hook_started" | "hook_response") => {
                        let fields = HookFields {
                            hook_id: event.hook_id,
                            hook_name: event.hook_name,
                            hook_event: event.hook_event,
                            outcome: event.outcome,
                            exit_code: event.exit_code,
                        };
                        self.hook(&subtype, event.session_id, &fields, source_line);
                    }
                    _ => {}
                }
            }
            "result" => self.ending(parse(line, number)?, source_line),
            kind @ ("assistant" | "user") => {
                self.message(kind, event.session_id, event.message, source_line);
            }
            _ => {}
        }
        Ok(())
    }

    fn init(&mut self, init: Init, line: NonZeroUsize) {
        if let Some(cwd) = &init.cwd {
            self.calls.ran_in(cwd);
        }
        match init.check(&self.session, self.version) {
            Ok(()) => self.model = init.model,
            Err(error) => self.mismatched(error, Some(line)),
        }
        if self.ended_before_introduction {
            self.mismatched(ProvenanceError::Unstated, Some(line));
        }
    }

    fn ending(&mut self, ending: Ending<'_>, line: NonZeroUsize) {
        if !self.is_ours(&ending.session_id, line) {
            return;
        }
        if !self.introduced {
            self.ended_before_introduction = true;
            self.damage(Some(line));
        } else {
            self.usage = ending.usage();
            (self.completion, self.response) = ending.completion();
            self.calls.finish_at(line);
            self.hooks.finish_at(line);
        }
    }

    /// Hands a message of `kind` to the tool call evidence, if it is this session's.
    fn message(
        &mut self,
        kind: &str,
        session_id: Option<&RawValue>,
        payload: Option<&RawValue>,
        line: NonZeroUsize,
    ) {
        let session_id = session_id.map_or(Ok(None), |raw| {
            serde_json::from_str::<Option<String>>(raw.get())
        });
        let (Ok(session_id), Some(payload)) = (session_id, payload) else {
            return self.calls.damage();
        };
        match (session_id, kind) {
            (Some(session_id), _) => {
                if self.is_ours(&session_id, line) {
                    self.calls.message_at(payload, Scope::Session, line);
                }
            }
            (None, "user") => self.calls.message_at(payload, Scope::Unscoped, line),
            // Nothing says whose calls these are.
            (None, _) => self.calls.damage(),
        }
    }

    /// Hands a hook event of `subtype` to the hook evidence, if it is this session's.
    fn hook(
        &mut self,
        subtype: &str,
        session_id: Option<&RawValue>,
        fields: &HookFields<'_>,
        line: NonZeroUsize,
    ) {
        let session_id = session_id.map(|raw| serde_json::from_str::<String>(raw.get()));
        let Some(Ok(session_id)) = session_id else {
            // Nothing says whose run this is.
            return self.hooks.unattributed(line);
        };
        if self.is_ours(&session_id, line) {
            self.hooks.event(subtype, fields, line);
        }
    }

    /// Whether an event of `session_id` is this session's; another session's is a
    /// mismatch.
    fn is_ours(&mut self, session_id: &str, line: NonZeroUsize) -> bool {
        let ours = session_id == self.session;
        if !ours {
            self.mismatched(
                ProvenanceError::Session {
                    requested: self.session.clone(),
                    found: session_id.to_owned(),
                },
                Some(line),
            );
        }
        ours
    }

    /// The transcript is not this session's: it decides over any malformed line.
    fn mismatched(&mut self, error: ProvenanceError, line: Option<NonZeroUsize>) {
        if !matches!(self.unusable, Some(Unusable::Provenance(_))) {
            self.unusable = Some(error.into());
        }
        self.calls.damage();
        self.hooks.provenance_mismatch(line);
    }

    /// Part of the transcript cannot be read; the first such problem is kept. An
    /// earlier ending's usage and response may no longer be the last, so a later one
    /// must restate them.
    fn unreadable(&mut self, error: TranscriptError) {
        let line = match &error {
            TranscriptError::Malformed { line, .. } => NonZeroUsize::new(*line),
            TranscriptError::Read { .. } => None,
        };
        self.unusable.get_or_insert(error.into());
        self.usage = Usage::Unknown;
        self.response = None;
        self.damage(line);
    }

    /// Something in the transcript could hide any evidence.
    fn damage(&mut self, line: Option<NonZeroUsize>) {
        self.calls.damage();
        self.hooks.transcript_damaged(line);
    }

    fn reading(self) -> Reading {
        // Another session's summary says nothing about this one.
        let summary = match self.unusable {
            Some(Unusable::Provenance(_)) => Summary::unread(Usage::Unknown),
            _ => Summary {
                model: self.model,
                usage: self.usage,
                response: self.response,
            },
        };
        Reading {
            introduction: if self.introduced {
                SessionIntroduction::Observed
            } else {
                SessionIntroduction::NotObserved
            },
            summary,
            completion: self.unusable.map_or(Ok(self.completion), Err),
            skill_loads: Skills::new(self.skills).observations(&self.calls),
            activity: activity::activity(&self.calls),
            hooks: self.hooks.evidence(),
        }
    }
}

/// Reads `line`, the transcript's line `number`, as a `T`.
fn parse<'a, T: Deserialize<'a>>(line: &'a [u8], number: usize) -> Result<T, TranscriptError> {
    serde_json::from_slice(line).map_err(|error| TranscriptError::Malformed {
        line: number,
        problem: Malformation::from(&error),
    })
}

impl Init {
    fn check(&self, session: &str, version: Version) -> Result<(), ProvenanceError> {
        if self.session_id != session {
            return Err(ProvenanceError::Session {
                requested: session.to_owned(),
                found: self.session_id.clone(),
            });
        }
        // A version that does not parse is not the one checked, so it is a mismatch too.
        if Version::from_output(&self.claude_code_version) != Some(version) {
            return Err(ProvenanceError::Version {
                checked: version.to_string(),
                found: self.claude_code_version.clone(),
            });
        }
        Ok(())
    }
}

impl Ending<'_> {
    /// The completion, and the final message of a session that finished. Either field
    /// can say error: an API error arrives with `subtype` `success`, and the SDK's types
    /// allow an error subtype without `is_error`.
    fn completion(self) -> (Completion, Option<String>) {
        if !self.is_error && self.subtype == "success" {
            return (Completion::Finished, self.result);
        }
        // Claude Code's own words say more than the subtype, which some failures give
        // alone.
        let message = match self.result {
            Some(result) if !result.is_empty() => result,
            _ if !self.errors.is_empty() => self.errors.join("; "),
            _ => self.subtype,
        };
        (Completion::Reported(message), None)
    }

    /// The tokens over every model, unknown when `modelUsage` is missing or reshaped.
    fn usage(&self) -> Usage {
        let models = self
            .model_usage
            .map(|raw| serde_json::from_str::<HashMap<String, ModelTokens>>(raw.get()));
        let Some(Ok(models)) = models else {
            return Usage::Unknown;
        };
        models
            .values()
            .try_fold(Tokens::default(), |sum, model| {
                sum.checked_add(Tokens {
                    input: model.input_tokens,
                    output: model.output_tokens,
                    cache_read: model.cache_read_input_tokens,
                    cache_write: model.cache_creation_input_tokens,
                })
            })
            .map_or(Usage::Unknown, Usage::Reported)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::claude::fixtures::{
        FINISHED, MODEL_ERROR, SKILL_LOADED, as_session, before, edited, first, recorded_session,
        reshaped, without, without_user_sessions,
    };
    use crate::client::claude::version;

    fn completion_as(
        transcript: &str,
        session: Uuid,
        version: Version,
    ) -> Result<Completion, Unusable> {
        reading_as(transcript, session, version).completion
    }

    fn reading_as(transcript: &str, session: Uuid, version: Version) -> Reading {
        read_text(
            transcript,
            Path::new("/trial/project"),
            session,
            version,
            &[],
        )
    }

    /// As the recorded session, run by the version it was recorded with.
    fn completion(transcript: &str) -> Result<Completion, Unusable> {
        completion_as(transcript, recorded_session(), version::MINIMUM)
    }

    fn recorded_init() -> &'static str {
        first(FINISHED, "system/init")
    }

    fn recorded_result() -> &'static str {
        first(FINISHED, "result")
    }

    /// `event` with its `field` removed.
    fn without_field(event: &str, field: &str) -> String {
        edited(event, |event| {
            event.remove(field).unwrap();
        })
    }

    fn without_result(transcript: &str) -> String {
        without(transcript, "result")
    }

    /// The line number a line added after `transcript` has.
    fn next_line(transcript: &str) -> usize {
        transcript.lines().count() + 1
    }

    fn malformed_line(completion: Result<Completion, Unusable>) -> usize {
        match completion {
            Err(Unusable::Transcript(TranscriptError::Malformed { line, .. })) => line,
            other => panic!("expected a malformed transcript, got {other:?}"),
        }
    }

    #[test]
    fn a_malformed_line_is_described_without_quoting_it() {
        let long = "x".repeat(100_000);
        let result = edited(recorded_result(), |event| {
            event.insert("is_error".to_owned(), long.as_str().into());
        });
        let transcript = format!("{}\n{result}\n", recorded_init());

        let Err(Unusable::Transcript(error)) = completion(&transcript) else {
            panic!("expected a malformed transcript");
        };
        let message = error.to_string();
        assert!(message.starts_with("line 2 of the transcript is not in the expected shape"));
        assert!(!message.contains("xxx"), "{message}");
    }

    #[test]
    fn a_recorded_session_finishes() {
        assert_eq!(completion(FINISHED).unwrap(), Completion::Finished);
    }

    #[test]
    fn a_recorded_api_error_is_reported_in_claudes_words() {
        let Completion::Reported(message) = completion(MODEL_ERROR).unwrap() else {
            panic!("expected a reported error");
        };
        assert!(message.contains("not-a-model"), "{message}");
    }

    #[test]
    fn an_error_without_a_message_is_reported_by_its_subtype() {
        let result = edited(recorded_result(), |event| {
            event.insert("subtype".to_owned(), "error_max_turns".into());
            event.insert("is_error".to_owned(), true.into());
            event.remove("result").unwrap();
        });
        let transcript = format!("{}\n{result}\n", recorded_init());

        assert_eq!(
            completion(&transcript).unwrap(),
            Completion::Reported("error_max_turns".to_owned())
        );
    }

    /// The recorded result, ended with `subtype` and `errors`, without its `result`.
    fn error_result(subtype: &str, errors: &[&str]) -> String {
        edited(recorded_result(), |result| {
            result.remove("result");
            result.insert("is_error".to_owned(), true.into());
            result.insert("subtype".to_owned(), subtype.into());
            result.insert("errors".to_owned(), errors.into());
        })
    }

    #[test]
    fn an_error_is_reported_by_its_errors() {
        let result = error_result("error_during_execution", &["tool crashed", "gave up"]);
        let transcript = format!("{}\n{result}\n", recorded_init());

        assert_eq!(
            completion(&transcript).unwrap(),
            Completion::Reported("tool crashed; gave up".to_owned())
        );
    }

    #[test]
    fn an_empty_result_gives_way_to_the_errors() {
        let result = edited(
            &error_result("error_max_budget_usd", &["over budget"]),
            |result| {
                result.insert("result".to_owned(), "".into());
            },
        );
        let transcript = format!("{}\n{result}\n", recorded_init());

        assert_eq!(
            completion(&transcript).unwrap(),
            Completion::Reported("over budget".to_owned())
        );
    }

    #[test]
    fn an_error_with_no_words_is_reported_by_its_subtype() {
        let result = error_result("error_during_execution", &[]);
        let transcript = format!("{}\n{result}\n", recorded_init());

        assert_eq!(
            completion(&transcript).unwrap(),
            Completion::Reported("error_during_execution".to_owned())
        );
    }

    #[test]
    fn a_transcript_without_a_result_has_no_completion() {
        assert_eq!(
            completion(&without_result(FINISHED)).unwrap(),
            Completion::Missing
        );
    }

    #[test]
    fn an_error_subtype_is_an_error_without_is_error() {
        let result = edited(
            &error_result("error_max_turns", &["too many turns"]),
            |result| {
                result.insert("is_error".to_owned(), false.into());
            },
        );
        let transcript = format!(
            "{}
{result}
",
            recorded_init()
        );

        assert_eq!(
            completion(&transcript).unwrap(),
            Completion::Reported("too many turns".to_owned())
        );
    }

    fn summary_as(transcript: &str, session: Uuid) -> Summary {
        read_text(
            transcript,
            Path::new("/trial/project"),
            session,
            version::MINIMUM,
            &[],
        )
        .summary
    }

    fn summary(transcript: &str) -> Summary {
        summary_as(transcript, recorded_session())
    }

    /// The recorded result, with `model_usage` as its `modelUsage`.
    fn with_model_usage(model_usage: serde_json::Value) -> String {
        let result = edited(recorded_result(), |result| {
            result.insert("modelUsage".to_owned(), model_usage);
        });
        format!(
            "{}
{result}
",
            recorded_init()
        )
    }

    fn tokens(input: u64, output: u64, cache_read: u64, cache_write: u64) -> serde_json::Value {
        serde_json::json!({
            "inputTokens": input,
            "outputTokens": output,
            "cacheReadInputTokens": cache_read,
            "cacheCreationInputTokens": cache_write,
        })
    }

    #[test]
    fn a_recorded_session_is_summarized() {
        assert_eq!(
            summary(FINISHED),
            Summary {
                model: Some("claude-haiku-5-5".to_owned()),
                usage: Usage::Reported(Tokens {
                    input: 2,
                    output: 4,
                    cache_read: 16827,
                    cache_write: 16849,
                }),
                response: Some("ok".to_owned()),
            }
        );
    }

    #[test]
    fn a_recorded_api_error_used_no_tokens_and_has_no_response() {
        let summary = summary(MODEL_ERROR);

        assert_eq!(summary.usage, Usage::Reported(Tokens::default()));
        assert_eq!(summary.response, None);
    }

    #[test]
    fn usage_is_summed_over_every_model() {
        let transcript = with_model_usage(serde_json::json!({
            "main-model": tokens(1, 2, 3, 4),
            "subagent-model": tokens(10, 20, 30, 40),
        }));

        assert_eq!(
            summary(&transcript).usage,
            Usage::Reported(Tokens {
                input: 11,
                output: 22,
                cache_read: 33,
                cache_write: 44,
            })
        );
    }

    #[test]
    fn usage_that_overflows_is_unknown() {
        let transcript = with_model_usage(serde_json::json!({
            "main-model": tokens(u64::MAX, 0, 0, 0),
            "subagent-model": tokens(1, 0, 0, 0),
        }));

        assert_eq!(summary(&transcript).usage, Usage::Unknown);
    }

    #[test]
    fn a_reshaped_model_entry_leaves_usage_unknown_and_the_ending_readable() {
        let transcript =
            with_model_usage(serde_json::json!({ "main-model": { "inputTokens": "two" } }));

        assert_eq!(summary(&transcript).usage, Usage::Unknown);
        assert_eq!(completion(&transcript).unwrap(), Completion::Finished);
    }

    #[test]
    fn a_result_without_model_usage_has_unknown_usage() {
        let transcript = format!(
            "{}
{}
",
            recorded_init(),
            without_field(recorded_result(), "modelUsage")
        );

        assert_eq!(summary(&transcript).usage, Usage::Unknown);
        assert_eq!(completion(&transcript).unwrap(), Completion::Finished);
    }

    #[test]
    fn a_transcript_without_a_result_has_unknown_usage_and_no_response() {
        let summary = summary(&without_result(FINISHED));

        assert_eq!(summary.usage, Usage::Unknown);
        assert_eq!(summary.response, None);
        assert_eq!(summary.model.as_deref(), Some("claude-haiku-5-5"));
    }

    #[test]
    fn a_malformed_line_after_the_result_leaves_no_summary_of_it() {
        let summary = summary(&format!(
            "{FINISHED}not json
"
        ));

        assert_eq!(summary.usage, Usage::Unknown);
        assert_eq!(summary.response, None);
    }

    #[test]
    fn a_result_after_a_malformed_line_restates_the_summary() {
        let transcript = format!(
            "{}not json
{}
",
            without_result(FINISHED),
            recorded_result()
        );

        assert_eq!(summary(&transcript), summary(FINISHED));
    }

    #[test]
    fn another_sessions_summary_is_not_kept() {
        assert_eq!(
            summary_as(FINISHED, Uuid::nil()),
            Summary::unread(Usage::Unknown)
        );
    }

    #[test]
    fn an_unknown_event_is_skipped() {
        let transcript = format!("{{\"type\":\"new_kind\",\"field\":1}}\n{FINISHED}");

        assert_eq!(completion(&transcript).unwrap(), Completion::Finished);
    }

    #[test]
    fn a_line_that_is_not_an_event_is_malformed() {
        let complete = without_result(FINISHED);
        let transcript = format!("{complete}not json\n");

        assert_eq!(
            malformed_line(completion(&transcript)),
            next_line(&complete)
        );
    }

    #[test]
    fn a_last_line_cut_off_mid_write_is_malformed() {
        let transcript = format!("{FINISHED}{{\"type\":\"assist");

        assert_eq!(malformed_line(completion(&transcript)), next_line(FINISHED));
    }

    /// An unknown event whose line, without its newline, is `length` bytes.
    fn padded_event(length: usize) -> String {
        let empty = r#"{"type":"padding","fill":""}"#;
        let fill = "x".repeat(length - empty.len());
        format!(r#"{{"type":"padding","fill":"{fill}"}}"#)
    }

    #[test]
    fn a_line_of_the_longest_length_is_read() {
        let transcript = format!("{}\n{FINISHED}", padded_event(MAX_LINE));

        assert_eq!(completion(&transcript).unwrap(), Completion::Finished);
    }

    #[test]
    fn a_longer_line_is_malformed() {
        let transcript = format!("{}\n{FINISHED}", padded_event(MAX_LINE + 1));

        assert_eq!(malformed_line(completion(&transcript)), 1);
    }

    #[test]
    fn a_mismatch_after_a_longer_line_still_shows() {
        let other = Uuid::new_v4();
        let transcript = format!(
            "{}\n{}\n{}\n",
            recorded_init(),
            padded_event(MAX_LINE + 1),
            as_session(recorded_result(), other)
        );

        let error = completion(&transcript).unwrap_err();

        assert!(
            matches!(&error, Unusable::Provenance(ProvenanceError::Session { found, .. }) if *found == other.to_string()),
            "{error:?}"
        );
    }

    #[test]
    fn a_blank_line_is_skipped() {
        let transcript = FINISHED.replacen('\n', "\n\n  \n", 1);

        assert_eq!(completion(&transcript).unwrap(), Completion::Finished);
    }

    #[test]
    fn a_result_without_is_error_is_malformed() {
        let transcript = r#"{"type":"result","subtype":"success","result":"ok"}"#;

        assert_eq!(malformed_line(completion(transcript)), 1);
    }

    #[test]
    fn the_first_malformed_line_is_the_one_reported() {
        let complete = without_result(FINISHED);
        let transcript = format!("{complete}not json\nnor this\n");

        assert_eq!(
            malformed_line(completion(&transcript)),
            next_line(&complete)
        );
    }

    #[test]
    fn another_sessions_transcript_is_mismatched() {
        let error = completion_as(FINISHED, Uuid::new_v4(), version::MINIMUM).unwrap_err();

        assert!(
            matches!(&error, Unusable::Provenance(ProvenanceError::Session { found, .. }) if *found == recorded_session().to_string()),
            "{error:?}"
        );
    }

    #[test]
    fn a_transcript_from_another_client_version_is_mismatched() {
        let checked = Version::from_output("2.1.400").unwrap();

        let error = completion_as(FINISHED, recorded_session(), checked).unwrap_err();

        assert!(
            matches!(&error, Unusable::Provenance(ProvenanceError::Version { found, .. }) if found == "2.1.316"),
            "{error:?}"
        );
    }

    #[test]
    fn a_mismatch_outranks_an_earlier_malformed_line() {
        let transcript = format!("not json\n{FINISHED}");

        let error = completion_as(&transcript, Uuid::new_v4(), version::MINIMUM).unwrap_err();

        assert!(
            matches!(error, Unusable::Provenance(ProvenanceError::Session { .. })),
            "{error:?}"
        );
    }

    #[test]
    fn a_matching_result_without_an_init_only_shows_no_introduction() {
        let transcript = without(FINISHED, "system/init");
        let reading = reading_as(&transcript, recorded_session(), version::MINIMUM);

        assert_eq!(reading.completion.unwrap(), Completion::Missing);
        assert_eq!(reading.introduction, SessionIntroduction::NotObserved);
    }

    #[test]
    fn a_result_before_the_init_is_unstated() {
        let transcript = format!("{}\n{FINISHED}", recorded_result());
        let reading = reading_as(&transcript, recorded_session(), version::MINIMUM);

        assert!(matches!(
            reading.completion,
            Err(Unusable::Provenance(ProvenanceError::Unstated))
        ));
        assert_eq!(reading.introduction, SessionIntroduction::Observed);
    }

    #[test]
    fn a_foreign_result_without_an_init_is_mismatched() {
        let other = Uuid::new_v4();
        let transcript = format!("{}\n", as_session(recorded_result(), other));
        let reading = reading_as(&transcript, recorded_session(), version::MINIMUM);

        assert!(matches!(
            reading.completion,
            Err(Unusable::Provenance(ProvenanceError::Session { .. }))
        ));
        assert_eq!(reading.introduction, SessionIntroduction::NotObserved);
    }

    #[test]
    fn a_foreign_message_without_an_init_is_mismatched() {
        let other = Uuid::new_v4();
        let assistant = first(FINISHED, "assistant");
        let transcript = format!("{}\n", as_session(assistant, other));
        let reading = reading_as(&transcript, recorded_session(), version::MINIMUM);

        assert!(matches!(
            reading.completion,
            Err(Unusable::Provenance(ProvenanceError::Session { .. }))
        ));
        assert_eq!(reading.introduction, SessionIntroduction::NotObserved);
    }

    #[test]
    fn transcript_damage_outranks_a_matching_result_without_an_init_in_either_order() {
        for transcript in [
            format!("not json\n{}\n", recorded_result()),
            format!("{}\nnot json\n", recorded_result()),
        ] {
            let reading = reading_as(&transcript, recorded_session(), version::MINIMUM);

            assert!(matches!(
                reading.completion,
                Err(Unusable::Transcript(TranscriptError::Malformed { .. }))
            ));
            assert_eq!(reading.introduction, SessionIntroduction::NotObserved);
        }
    }

    #[test]
    fn foreign_evidence_outranks_a_matching_result_without_an_init_in_either_order() {
        let foreign = as_session(first(FINISHED, "assistant"), Uuid::new_v4());
        for transcript in [
            format!("{}\n{foreign}\n", recorded_result()),
            format!("{foreign}\n{}\n", recorded_result()),
        ] {
            let reading = reading_as(&transcript, recorded_session(), version::MINIMUM);

            assert!(matches!(
                reading.completion,
                Err(Unusable::Provenance(ProvenanceError::Session { .. }))
            ));
            assert_eq!(reading.introduction, SessionIntroduction::NotObserved);
        }
    }

    #[test]
    fn another_sessions_result_after_this_sessions_init_is_mismatched() {
        let other = Uuid::new_v4();
        let transcript = format!(
            "{}{}\n",
            without_result(FINISHED),
            as_session(recorded_result(), other)
        );

        let error = completion(&transcript).unwrap_err();

        assert!(
            matches!(&error, Unusable::Provenance(ProvenanceError::Session { found, .. }) if *found == other.to_string()),
            "{error:?}"
        );
    }

    #[test]
    fn one_foreign_result_among_several_is_mismatched() {
        let transcript = format!(
            "{FINISHED}{}\n{}\n",
            as_session(recorded_result(), Uuid::new_v4()),
            recorded_result()
        );

        assert!(matches!(
            completion(&transcript),
            Err(Unusable::Provenance(ProvenanceError::Session { .. }))
        ));
    }

    #[test]
    fn another_sessions_message_is_mismatched() {
        let assistant = first(FINISHED, "assistant");
        let transcript = format!(
            "{}{}\n{}\n",
            without_result(FINISHED),
            as_session(assistant, Uuid::new_v4()),
            recorded_result()
        );

        assert!(matches!(
            completion(&transcript),
            Err(Unusable::Provenance(ProvenanceError::Session { .. }))
        ));
    }

    #[test]
    fn a_user_message_without_a_session_still_completes() {
        let transcript = without_user_sessions(SKILL_LOADED);

        assert_eq!(completion(&transcript).unwrap(), Completion::Finished);
    }

    #[test]
    fn a_message_claude_code_reshaped_leaves_the_ending_alone() {
        let transcript = reshaped(FINISHED, "assistant");

        assert_eq!(completion(&transcript).unwrap(), Completion::Finished);
    }

    #[test]
    fn a_system_event_without_a_subtype_is_skipped() {
        let transcript = format!("{{\"type\":\"system\"}}\n{FINISHED}");

        assert_eq!(completion(&transcript).unwrap(), Completion::Finished);
    }

    #[test]
    fn an_init_without_its_version_is_malformed() {
        let init = without_field(recorded_init(), "claude_code_version");
        let transcript = format!("{init}\n{}\n", recorded_result());
        let reading = reading_as(&transcript, recorded_session(), version::MINIMUM);

        assert_eq!(malformed_line(reading.completion), 1);
        assert_eq!(reading.introduction, SessionIntroduction::Observed);
    }

    #[test]
    fn damaged_output_without_an_init_does_not_prove_absence() {
        for transcript in [
            "not json\n".to_owned(),
            format!("{}\n", "x".repeat(MAX_LINE + 1)),
        ] {
            let reading = reading_as(&transcript, recorded_session(), version::MINIMUM);

            assert!(matches!(
                reading.completion,
                Err(Unusable::Transcript(TranscriptError::Malformed { .. }))
            ));
            assert_eq!(reading.introduction, SessionIntroduction::NotObserved);
        }
    }

    #[test]
    fn a_result_without_a_session_is_malformed() {
        let result = without_field(recorded_result(), "session_id");
        let transcript = format!("{}\n{result}\n", recorded_init());

        assert_eq!(malformed_line(completion(&transcript)), 2);
    }

    #[test]
    fn a_client_that_stops_before_init_has_no_completion() {
        let hook = r#"{"type":"system","subtype":"hook_started","hook_event":"SessionStart","session_id":"00000000-0000-4000-8000-000000000000"}"#;
        let transcript = format!("{}{hook}\n", before(FINISHED, "system/init"));

        assert_eq!(completion(&transcript).unwrap(), Completion::Missing);
    }

    #[test]
    fn a_missing_transcript_is_unreadable() {
        let dir = tempfile::TempDir::new().unwrap();
        let missing = dir.path().join("claude.stdout.log");

        let reading = read(
            &missing,
            Path::new("/trial/project"),
            recorded_session(),
            version::MINIMUM,
            &[],
        );

        assert!(matches!(
            reading.completion,
            Err(Unusable::Transcript(TranscriptError::Read { .. }))
        ));
    }
}
