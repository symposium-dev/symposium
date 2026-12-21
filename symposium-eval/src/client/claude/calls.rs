//! Tool calls in a Claude Code transcript, each paired with its result by tool use ID.
//!
//! Each message is decoded once, into [`Calls`]: every call with its result, source
//! lines, and whether anything could hide one. Evidence extractors interpret that
//! record afterwards.

use std::borrow::Cow;
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::num::NonZeroUsize;
use std::path::Path;
use std::rc::Rc;

use serde::Deserialize;
use serde_json::value::RawValue;

/// Whose a message is, as far as the transcript says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Scope {
    /// It names this session.
    Session,
    /// It names no session, which the SDK allows for user messages. Its tool results can
    /// still answer this session's calls, which only a message of this session registers,
    /// but its calls count for nothing.
    Unscoped,
}

/// The attributable result of one tool call. A settled result always carries the
/// transcript line that settled it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CallResult {
    Succeeded { line: NonZeroUsize },
    Failed { line: NonZeroUsize },
    Missing,
}

impl CallResult {
    pub(super) fn line(self) -> Option<NonZeroUsize> {
        match self {
            Self::Succeeded { line } | Self::Failed { line } => Some(line),
            Self::Missing => None,
        }
    }
}

/// One tool call as the transcript shows it.
#[derive(Debug)]
pub(super) struct ToolCall {
    pub(super) name: String,
    /// Left to the extractors to decode, so another tool's input, in whatever shape,
    /// cannot make the stream unreadable.
    pub(super) input: Box<RawValue>,
    /// Where the session was running when it made the call, which a relative path in
    /// `input` is resolved against.
    pub(super) cwd: Rc<Path>,
    pub(super) scope: Scope,
    pub(super) result: CallResult,
    pub(super) call_line: NonZeroUsize,
}

/// A message, borrowed from its line. Its content is plain text or a list of blocks;
/// only blocks hold tool calls and results.
#[derive(Debug, Deserialize)]
struct Message<'a> {
    #[serde(borrow)]
    content: &'a RawValue,
}

/// A content block, read flat rather than as a tagged enum, which would buffer every
/// block whole: a tool result's body is skipped unread. Fields are kept raw, so a block
/// of another kind cannot fail on them.
#[derive(Debug, Deserialize)]
struct RawBlock<'a> {
    #[serde(rename = "type", borrow)]
    kind: Cow<'a, str>,
    #[serde(borrow)]
    id: Option<&'a RawValue>,
    #[serde(borrow)]
    name: Option<&'a RawValue>,
    #[serde(borrow)]
    input: Option<&'a RawValue>,
    #[serde(borrow)]
    tool_use_id: Option<&'a RawValue>,
    /// Omitted means success; `null` is present, so it reads as unknown.
    #[serde(default, borrow, deserialize_with = "present")]
    is_error: Option<&'a RawValue>,
}

/// A field that is present, even as `null`, which `Option` alone would read as absent.
fn present<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<&'de RawValue>, D::Error> {
    <&RawValue>::deserialize(deserializer).map(Some)
}

/// The blocks that matter, decoded from a [`RawBlock`].
enum Block<'a> {
    ToolUse {
        id: String,
        name: String,
        input: &'a RawValue,
    },
    ToolResult {
        tool_use_id: String,
        is_error: bool,
    },
    Other,
}

impl<'a> RawBlock<'a> {
    /// The block, or `None` when a call or result lacks a field it needs.
    fn decode(&self) -> Option<Block<'a>> {
        let text = |raw: Option<&RawValue>| serde_json::from_str::<String>(raw?.get()).ok();
        Some(match &*self.kind {
            "tool_use" => Block::ToolUse {
                id: text(self.id)?,
                name: text(self.name)?,
                input: self.input?,
            },
            "tool_result" => Block::ToolResult {
                tool_use_id: text(self.tool_use_id)?,
                is_error: match self.is_error {
                    None => false,
                    Some(raw) => serde_json::from_str(raw.get()).ok()?,
                },
            },
            _ => Block::Other,
        })
    }
}

/// The blocks of `payload`, `Ok(None)` for plain text, and an error for anything else.
fn blocks(payload: &RawValue) -> Result<Option<Vec<Block<'_>>>, ()> {
    let message: Message<'_> = serde_json::from_str(payload.get()).map_err(drop)?;
    if message.content.get().starts_with('"') {
        return Ok(None);
    }
    let raw: Vec<RawBlock<'_>> = serde_json::from_str(message.content.get()).map_err(drop)?;
    raw.iter()
        .map(RawBlock::decode)
        .collect::<Option<_>>()
        .map(Some)
        .ok_or(())
}

/// Larger than the tool calls of any session; past it, calls are no longer kept.
const MAX_KEPT: usize = 64 * 1024 * 1024;

/// What a tool use ID of this session pairs with.
#[derive(Debug)]
enum Id {
    /// The call at this index in `calls`, awaiting its result.
    Open(usize),
    Answered(usize),
    /// Used by two calls, or answered twice, so no result can be attributed.
    Ambiguous,
}

impl Id {
    /// Makes the ID ambiguous, taking back any result its call was given.
    fn lose(&mut self, calls: &mut [ToolCall]) {
        if let Self::Open(earlier) | Self::Answered(earlier) = *self {
            calls[earlier].result = CallResult::Missing;
        }
        *self = Self::Ambiguous;
    }
}

/// Every tool call a transcript showed, with its result.
#[derive(Debug)]
pub(super) struct Calls {
    calls: Vec<ToolCall>,
    ids: HashMap<String, Id>,
    /// Where the session is running, as far as the transcript has said.
    cwd: Rc<Path>,
    /// The bytes of the messages whose calls are kept, at most `limit`.
    kept: usize,
    limit: usize,
    /// Whether some record that could hide a call was unreadable, not this session's,
    /// or too much to keep.
    damaged: bool,
    finished_at: Option<NonZeroUsize>,
}

impl Calls {
    /// Calls of a session that starts in `project`.
    pub(super) fn new(project: &Path) -> Self {
        Self::keeping(project, MAX_KEPT)
    }

    fn keeping(project: &Path, limit: usize) -> Self {
        Self {
            calls: Vec::new(),
            ids: HashMap::new(),
            cwd: project.into(),
            kept: 0,
            limit,
            damaged: false,
            finished_at: None,
        }
    }

    /// Reads a message's `payload`. One that cannot be decoded could hide a call.
    #[cfg(test)]
    pub(super) fn message(&mut self, payload: &RawValue, scope: Scope) {
        self.message_at(payload, scope, NonZeroUsize::MIN);
    }

    /// Reads a message's `payload` from `line`.
    pub(super) fn message_at(&mut self, payload: &RawValue, scope: Scope, line: NonZeroUsize) {
        let blocks = match blocks(payload) {
            Ok(Some(blocks)) => blocks,
            Ok(None) => return,
            Err(()) => {
                self.damaged = true;
                return;
            }
        };
        let has_calls = blocks
            .iter()
            .any(|block| matches!(block, Block::ToolUse { .. }));
        let keep = !has_calls || self.kept + payload.get().len() <= self.limit;
        if has_calls && keep {
            self.kept += payload.get().len();
        }
        if !keep {
            self.damaged = true;
        }
        for block in blocks {
            match block {
                Block::ToolUse { id, name, input } if keep => {
                    self.call(id, name, input.to_owned(), scope, line);
                }
                // Not kept, but its ID still counts, so a result cannot reach another
                // call that reused it.
                Block::ToolUse { id, .. } if scope == Scope::Session => {
                    let slot = self.ids.entry(id).or_insert(Id::Ambiguous);
                    slot.lose(&mut self.calls);
                }
                Block::ToolResult {
                    tool_use_id,
                    is_error,
                } => self.result(&tool_use_id, is_error, line),
                Block::ToolUse { .. } | Block::Other => {}
            }
        }
    }

    /// Claude Code reported running in `cwd`, for the calls that follow.
    pub(super) fn ran_in(&mut self, cwd: &Path) {
        self.cwd = cwd.into();
    }

    /// This session's `result` arrived.
    #[cfg(test)]
    pub(super) fn finish(&mut self) {
        self.finish_at(NonZeroUsize::MIN);
    }

    /// This session's `result` arrived at `line`.
    pub(super) fn finish_at(&mut self, line: NonZeroUsize) {
        self.finished_at = Some(line);
    }

    /// Something in the transcript could hide a call.
    pub(super) fn damage(&mut self) {
        self.damaged = true;
    }

    fn call(
        &mut self,
        id: String,
        name: String,
        input: Box<RawValue>,
        scope: Scope,
        line: NonZeroUsize,
    ) {
        let index = self.calls.len();
        self.calls.push(ToolCall {
            name,
            input,
            cwd: Rc::clone(&self.cwd),
            scope,
            result: CallResult::Missing,
            call_line: line,
        });
        if scope != Scope::Session {
            return;
        }
        match self.ids.entry(id) {
            Entry::Vacant(slot) => {
                slot.insert(Id::Open(index));
            }
            Entry::Occupied(mut slot) => slot.get_mut().lose(&mut self.calls),
        }
    }

    fn result(&mut self, id: &str, is_error: bool, line: NonZeroUsize) {
        let Some(slot) = self.ids.get_mut(id) else {
            return;
        };
        match *slot {
            Id::Open(index) => {
                self.calls[index].result = if is_error {
                    CallResult::Failed { line }
                } else {
                    CallResult::Succeeded { line }
                };
                *slot = Id::Answered(index);
            }
            Id::Answered(_) => slot.lose(&mut self.calls),
            Id::Ambiguous => {}
        }
    }

    /// Every call, in transcript order.
    pub(super) fn iter(&self) -> impl Iterator<Item = &ToolCall> {
        self.calls.iter()
    }

    /// Whether nothing could have hidden a call: no damage, and the session ended.
    #[cfg(test)]
    pub(super) fn complete(&self) -> bool {
        self.finished_at.is_some() && !self.damaged
    }

    pub(super) fn damaged(&self) -> bool {
        self.damaged
    }

    /// The line that completed this session, if one did.
    pub(super) fn ending_line(&self) -> Option<NonZeroUsize> {
        self.finished_at
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;

    use serde_json::value::to_raw_value;
    use serde_json::{Value, json};

    use super::*;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum ToolResult {
        Succeeded,
        Failed,
        Missing,
    }

    fn call(name: &str, id: &str) -> Value {
        json!({ "type": "tool_use", "id": id, "name": name, "input": {} })
    }

    fn result(id: &str, is_error: bool) -> Value {
        json!({ "type": "tool_result", "tool_use_id": id, "is_error": is_error })
    }

    fn message(calls: &mut Calls, blocks: &[Value], scope: Scope) {
        let payload = to_raw_value(&json!({ "content": blocks })).unwrap();
        calls.message(&payload, scope);
    }

    /// `blocks`, sent as one message each, then finished.
    fn recorded(blocks: &[Value]) -> Calls {
        let mut calls = Calls::new(Path::new("/project"));
        for block in blocks {
            message(&mut calls, std::slice::from_ref(block), Scope::Session);
        }
        calls.finish();
        calls
    }

    fn results<'a>(calls: &'a Calls, name: &'a str) -> impl Iterator<Item = ToolResult> + 'a {
        calls
            .iter()
            .filter(move |call| call.name == name && call.scope == Scope::Session)
            .map(|call| match call.result {
                CallResult::Succeeded { .. } => ToolResult::Succeeded,
                CallResult::Failed { .. } => ToolResult::Failed,
                CallResult::Missing => ToolResult::Missing,
            })
    }

    #[test]
    fn each_target_follows_its_calls_results() {
        let blocks = [
            call("A", "1"),
            result("1", false),
            call("B", "2"),
            result("2", true),
        ];

        let calls = recorded(&blocks);
        assert_eq!(
            results(&calls, "A").collect::<Vec<_>>(),
            [ToolResult::Succeeded]
        );
        assert_eq!(
            results(&calls, "B").collect::<Vec<_>>(),
            [ToolResult::Failed]
        );
        assert!(recorded(&[]).iter().next().is_none());
    }

    #[test]
    fn a_call_without_its_result_is_unresolved() {
        let calls = recorded(&[call("A", "1")]);

        assert_eq!(
            results(&calls, "A").collect::<Vec<_>>(),
            [ToolResult::Missing]
        );
    }

    #[test]
    fn an_explicit_null_error_flag_does_not_claim_success() {
        use crate::client::InstalledSkill;
        use crate::client::claude::fixtures::{SKILL_FAILED, recorded_session, replaced};
        use crate::client::claude::{transcript::read_text, version};
        use crate::observe::skill::{AttemptResult, Completeness};
        use crate::task::SkillName;

        let project = Path::new("/trial/project");
        let skill = InstalledSkill::before_launch(
            SkillName::new("fixture-missing").unwrap(),
            "fixture-missing".to_owned(),
            project,
            project.join(".claude/skills/fixture-missing/SKILL.md"),
        );
        let loads = |text| {
            read_text(
                text,
                Path::new("/trial/project"),
                recorded_session(),
                version::MINIMUM,
                std::slice::from_ref(&skill),
            )
            .skill_loads
        };
        let failed = loads(SKILL_FAILED);
        assert!(matches!(
            failed.attempts()[0].result,
            AttemptResult::Failed { .. }
        ));
        assert!(matches!(
            failed.completeness(),
            Completeness::Complete { .. }
        ));
        let malformed = replaced(SKILL_FAILED, r#""is_error":true"#, r#""is_error":null"#);
        let malformed = loads(&malformed);

        assert!(matches!(
            malformed.attempts()[0].result,
            AttemptResult::Unresolved
        ));
        assert!(matches!(
            malformed.completeness(),
            Completeness::Incomplete { .. }
        ));
    }

    #[test]
    fn a_transcript_without_its_ending_cannot_show_a_target_unobserved() {
        let mut calls = Calls::new(Path::new("/project"));
        message(
            &mut calls,
            &[call("A", "1"), result("1", false)],
            Scope::Session,
        );

        assert_eq!(
            results(&calls, "A").collect::<Vec<_>>(),
            [ToolResult::Succeeded]
        );
        assert!(!calls.complete());
    }

    #[test]
    fn two_calls_with_one_id_get_no_result() {
        let blocks = [call("A", "1"), call("B", "1"), result("1", false)];

        let calls = recorded(&blocks);
        assert_eq!(
            results(&calls, "A").collect::<Vec<_>>(),
            [ToolResult::Missing]
        );
        assert_eq!(
            results(&calls, "B").collect::<Vec<_>>(),
            [ToolResult::Missing]
        );
    }

    #[test]
    fn a_call_answered_twice_gets_no_result() {
        let blocks = [call("A", "1"), result("1", false), result("1", true)];

        let calls = recorded(&blocks);
        assert_eq!(
            results(&calls, "A").collect::<Vec<_>>(),
            [ToolResult::Missing]
        );
    }

    #[test]
    fn an_unscoped_result_answers_a_call_of_this_session() {
        let mut calls = Calls::new(Path::new("/project"));
        message(&mut calls, &[call("A", "1")], Scope::Session);
        message(&mut calls, &[result("1", false)], Scope::Unscoped);
        calls.finish();

        assert_eq!(
            results(&calls, "A").collect::<Vec<_>>(),
            [ToolResult::Succeeded]
        );
    }

    #[test]
    fn an_unscoped_call_is_retained_without_session_attribution() {
        let mut unscoped = Calls::new(Path::new("/project"));
        message(
            &mut unscoped,
            &[call("A", "1"), result("1", false)],
            Scope::Unscoped,
        );
        unscoped.finish();

        let call = unscoped.iter().next().unwrap();
        assert_eq!(call.scope, Scope::Unscoped);
        assert_eq!(call.result, CallResult::Missing);
    }

    #[test]
    fn a_success_stands_beside_damage() {
        let mut calls = Calls::new(Path::new("/project"));
        message(
            &mut calls,
            &[call("A", "1"), result("1", false)],
            Scope::Session,
        );
        calls.damage();
        calls.finish();

        assert_eq!(
            results(&calls, "A").collect::<Vec<_>>(),
            [ToolResult::Succeeded]
        );
        assert!(!calls.complete());
    }

    #[test]
    fn a_dropped_call_still_makes_its_id_ambiguous() {
        let first = to_raw_value(&json!({ "content": [call("A", "1")] })).unwrap();
        let mut calls = Calls::keeping(Path::new("/project"), first.get().len());
        calls.message(&first, Scope::Session);
        message(&mut calls, &[call("B", "1")], Scope::Session);
        message(&mut calls, &[result("1", false)], Scope::Session);
        calls.finish();

        assert_eq!(
            results(&calls, "A").collect::<Vec<_>>(),
            [ToolResult::Missing]
        );
        assert!(!calls.complete());
    }

    #[test]
    fn each_call_keeps_where_the_session_ran_when_it_was_made() {
        let mut calls = Calls::new(Path::new("/project"));
        message(&mut calls, &[call("A", "1")], Scope::Session);
        calls.ran_in(Path::new("/elsewhere"));
        message(&mut calls, &[call("A", "2")], Scope::Session);

        let cwds: Vec<&Path> = calls.calls.iter().map(|call| &*call.cwd).collect();
        assert_eq!(cwds, [Path::new("/project"), Path::new("/elsewhere")]);
    }

    #[test]
    fn a_block_of_another_kind_is_skipped_whatever_its_fields() {
        let other = json!({ "type": "text", "id": 1, "name": [], "is_error": "no" });

        let blocks = [other, call("A", "1"), result("1", false)];

        let calls = recorded(&blocks);
        assert_eq!(
            results(&calls, "A").collect::<Vec<_>>(),
            [ToolResult::Succeeded]
        );
    }

    #[test]
    fn plain_text_content_holds_no_calls() {
        let mut calls = Calls::new(Path::new("/project"));
        let text = to_raw_value(&json!({ "content": "hello" })).unwrap();
        calls.message(&text, Scope::Session);
        calls.finish();

        assert!(calls.iter().next().is_none());
        assert!(calls.complete());
    }

    #[test]
    fn a_call_without_its_input_is_damage() {
        let call = json!({ "type": "tool_use", "id": "1", "name": "A" });

        let calls = recorded(&[call]);
        assert!(calls.iter().next().is_none());
        assert!(!calls.complete());
    }

    #[test]
    fn a_message_that_cannot_be_decoded_is_damage() {
        let mut calls = Calls::new(Path::new("/project"));
        calls.message(
            &to_raw_value(&json!({ "content": 1 })).unwrap(),
            Scope::Session,
        );
        calls.finish();

        assert!(calls.iter().next().is_none());
        assert!(!calls.complete());
    }

    #[test]
    fn calls_past_the_limit_are_not_kept() {
        let first = to_raw_value(&json!({ "content": [call("A", "1")] })).unwrap();
        let mut calls = Calls::keeping(Path::new("/project"), first.get().len());
        calls.message(&first, Scope::Session);
        message(
            &mut calls,
            &[call("B", "2"), result("1", false)],
            Scope::Session,
        );
        message(&mut calls, &[result("2", false)], Scope::Session);
        calls.finish();

        // The result still reaches the kept call; the call past the limit is lost.
        assert_eq!(
            results(&calls, "A").collect::<Vec<_>>(),
            [ToolResult::Succeeded]
        );
        assert!(results(&calls, "B").next().is_none());
        assert!(!calls.complete());
    }

    #[test]
    fn a_call_keeps_the_lines_of_its_use_and_result() {
        let mut calls = Calls::new(Path::new("/project"));
        let use_payload = to_raw_value(&json!({ "content": [call("A", "1")] })).unwrap();
        let result_payload = to_raw_value(&json!({ "content": [result("1", false)] })).unwrap();

        calls.message_at(&use_payload, Scope::Session, NonZeroUsize::new(4).unwrap());
        calls.message_at(
            &result_payload,
            Scope::Session,
            NonZeroUsize::new(7).unwrap(),
        );

        assert_eq!(calls.calls[0].call_line.get(), 4);
        assert_eq!(
            calls.calls[0].result,
            CallResult::Succeeded {
                line: NonZeroUsize::new(7).unwrap()
            }
        );
    }
}
