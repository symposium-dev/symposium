//! The file mutations and shell commands a Claude Code transcript shows the agent asking
//! for, read from the call record after the pass.
//!
//! `Write` and `Edit` name their file in `file_path`, `NotebookEdit` in `notebook_path`;
//! `Bash`, `PowerShell` and `Monitor` run a `command`. The recorded `tools_used`
//! transcript pins all but `PowerShell` and `Monitor`, which follow Claude Code's
//! documented inputs. Opaque and unrecognized tools make absence unknowable.

use std::path::Path;

use serde::Deserialize;

use super::calls::{CallResult, Calls, Scope, ToolCall};
use super::tools::{Visibility, visibility};
use crate::observe::activity::{
    CappedText, Completeness, EvidenceGap, FileMutation, ObservedPath, ShellCommand, ToolActivity,
    ToolObservation, ToolResult,
};
use crate::observe::path;
use crate::observe::transcript::CallSpan;

/// More of a command than a reader of results needs; the rest is only counted.
const MAX_COMMAND: usize = 4 * 1024;

/// Enough to diagnose an incomplete activity record without allowing malformed calls
/// to grow it without bound. The last slot records that the limit itself was reached.
const MAX_GAPS: usize = 1024;

struct Gaps {
    values: Vec<EvidenceGap>,
    limit: usize,
}

impl Gaps {
    fn new() -> Self {
        Self::keeping(MAX_GAPS)
    }

    fn keeping(limit: usize) -> Self {
        assert!(limit > 0, "a gap record needs room for its limit marker");
        Self {
            values: Vec::new(),
            limit,
        }
    }

    fn push(&mut self, gap: EvidenceGap) {
        if self.values.len() < self.limit - 1 {
            self.values.push(gap);
        } else if self.values.len() == self.limit - 1 {
            self.values.push(EvidenceGap::ObservationLimit {
                call_line: gap.call_line(),
            });
        }
    }

    fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    fn into_vec(self) -> Vec<EvidenceGap> {
        self.values
    }
}

#[derive(Deserialize)]
struct FileInput {
    file_path: String,
}

#[derive(Deserialize)]
struct NotebookInput {
    notebook_path: String,
}

#[derive(Deserialize)]
struct CommandInput {
    command: String,
}

/// What a call would be, by its tool.
enum Kind {
    Mutation(ObservedPath),
    Command(String),
    /// A call of a tool that runs commands, without one that can be read.
    UnreadableCommand,
    /// A call whose nested effects need not appear in this transcript.
    OpaqueTool,
    /// A call this adapter cannot yet classify.
    UnrecognizedTool,
    Other,
}

pub(super) fn activity(calls: &Calls) -> ToolActivity {
    let mut observations = Vec::new();
    let mut gaps = Gaps::new();
    if calls.damaged() {
        gaps.push(EvidenceGap::TranscriptDamaged);
    }
    for call in calls.iter() {
        let kind = kind(call);
        if call.scope == Scope::Unscoped {
            // A call no session vouches for could be one this session hid.
            if !matches!(kind, Kind::Other) {
                gaps.push(EvidenceGap::UnattributedActivity {
                    call_line: call.call_line,
                });
            }
            continue;
        }
        let source = CallSpan::new(call.call_line, call.result.line());
        match kind {
            Kind::Mutation(path) => {
                observations.push(ToolObservation::FileMutation(FileMutation {
                    path,
                    result: outcome(call.result),
                    source,
                }))
            }
            Kind::Command(command) => {
                observations.push(ToolObservation::ShellCommand(ShellCommand {
                    text: CappedText::new(&command, MAX_COMMAND),
                    result: outcome(call.result),
                    source,
                }))
            }
            Kind::UnreadableCommand => gaps.push(EvidenceGap::UnreadableCommand {
                call_line: call.call_line,
            }),
            Kind::OpaqueTool => gaps.push(EvidenceGap::OpaqueTool {
                call_line: call.call_line,
            }),
            Kind::UnrecognizedTool => gaps.push(EvidenceGap::UnrecognizedTool {
                call_line: call.call_line,
            }),
            Kind::Other => {}
        }
    }
    let completeness = match calls.ending_line() {
        Some(ending_line) if gaps.is_empty() => Completeness::Complete { ending_line },
        ending_line => {
            if ending_line.is_none() {
                gaps.push(EvidenceGap::SessionEndMissing);
            }
            Completeness::from_gaps(gaps.into_vec())
        }
    };
    ToolActivity::new(observations, completeness)
}

fn kind(call: &ToolCall) -> Kind {
    let input = &*call.input;
    let path = |reported: Option<String>| match reported {
        Some(reported) => {
            let resolved = path::lexical_absolute(&call.cwd, Path::new(&reported));
            ObservedPath::Readable { reported, resolved }
        }
        None => ObservedPath::Unreadable,
    };
    match call.name.as_str() {
        "Write" | "Edit" => Kind::Mutation(path(
            FileInput::deserialize(input)
                .ok()
                .map(|input| input.file_path),
        )),
        "NotebookEdit" => Kind::Mutation(path(
            NotebookInput::deserialize(input)
                .ok()
                .map(|input| input.notebook_path),
        )),
        "Bash" | "PowerShell" | "Monitor" => match CommandInput::deserialize(input) {
            Ok(input) => Kind::Command(input.command),
            Err(_) => Kind::UnreadableCommand,
        },
        _ => match visibility(&call.name) {
            Visibility::Observable => Kind::Other,
            Visibility::Opaque => Kind::OpaqueTool,
            Visibility::Unrecognized => Kind::UnrecognizedTool,
        },
    }
}

fn outcome(result: CallResult) -> ToolResult {
    match result {
        CallResult::Succeeded { .. } => ToolResult::Succeeded,
        CallResult::Failed { .. } => ToolResult::Failed,
        CallResult::Missing => ToolResult::Missing,
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;
    use std::path::PathBuf;

    use super::*;
    use crate::client::claude::fixtures::{
        TOOLS_USED, before, edited, from, line_with, recorded_session, replaced, reshaped, without,
    };
    use crate::client::claude::transcript::read_text;
    use crate::client::claude::version;
    use crate::observe::activity::ToolResult;

    fn activity_of(transcript: &str) -> ToolActivity {
        read_text(
            transcript,
            Path::new("/trial/project"),
            recorded_session(),
            version::MINIMUM,
            &[],
        )
        .activity
    }

    fn line(number: usize) -> NonZeroUsize {
        NonZeroUsize::new(number).unwrap()
    }

    fn source(call: usize, result: usize) -> CallSpan {
        CallSpan::new(line(call), NonZeroUsize::new(result))
    }

    fn mutation(
        reported: &str,
        result: ToolResult,
        call: usize,
        result_line: usize,
    ) -> ToolObservation {
        ToolObservation::FileMutation(FileMutation {
            path: ObservedPath::Readable {
                reported: reported.to_owned(),
                resolved: Some(PathBuf::from(reported)),
            },
            result,
            source: source(call, result_line),
        })
    }

    fn command(text: &str, result: ToolResult, call: usize, result_line: usize) -> ToolObservation {
        ToolObservation::ShellCommand(ShellCommand {
            text: CappedText::new(text, MAX_COMMAND),
            result,
            source: source(call, result_line),
        })
    }

    fn gaps(activity: &ToolActivity) -> Vec<EvidenceGap> {
        activity.completeness().gaps().collect()
    }

    const BASH: &str = r#""name":"Bash","input":{"command":"echo three > other.txt""#;

    #[test]
    fn the_recorded_actions_are_ordered_facts_with_their_source_lines() {
        let activity = activity_of(TOOLS_USED);

        assert_eq!(
            activity.observations(),
            [
                mutation("/trial/project/notes.txt", ToolResult::Succeeded, 2, 3),
                mutation("/trial/project/notes.txt", ToolResult::Succeeded, 4, 5),
                // Claude Code refused it: the notebook had not been read first.
                mutation("/trial/project/nb.ipynb", ToolResult::Failed, 8, 9),
                command("echo three > other.txt", ToolResult::Succeeded, 10, 11,),
            ]
        );
        assert_eq!(
            activity.completeness(),
            &Completeness::Complete {
                ending_line: line(13),
            }
        );
    }

    #[test]
    fn a_relative_path_resolves_where_the_session_ran() {
        let transcript = replaced(
            TOOLS_USED,
            r#""notebook_path":"/trial/project/nb.ipynb""#,
            r#""notebook_path":"../evidence/nb.ipynb""#,
        );

        let activity = activity_of(&transcript);

        let ToolObservation::FileMutation(mutation) = &activity.observations()[2] else {
            panic!("the third relevant action is the notebook mutation");
        };
        assert_eq!(
            mutation.path,
            ObservedPath::Readable {
                reported: "../evidence/nb.ipynb".to_owned(),
                resolved: Some(PathBuf::from("/trial/evidence/nb.ipynb")),
            }
        );
    }

    #[test]
    fn a_mutation_without_a_readable_path_is_kept_as_unreadable() {
        let transcript = replaced(
            TOOLS_USED,
            r#""notebook_path":"/trial/project/nb.ipynb""#,
            r#""notebook_path":7"#,
        );

        let activity = activity_of(&transcript);

        let ToolObservation::FileMutation(mutation) = &activity.observations()[2] else {
            panic!("the third relevant action is the notebook mutation");
        };
        assert_eq!(mutation.path, ObservedPath::Unreadable);
        assert!(matches!(
            activity.completeness(),
            Completeness::Complete { .. }
        ));
    }

    #[test]
    fn a_command_that_cannot_be_read_leaves_the_record_incomplete() {
        // `Monitor` too: no recording shows a shape of it that runs nothing.
        for tool in ["Bash", "PowerShell", "Monitor"] {
            let call = format!(r#""name":"{tool}","input":{{"cmd":"x""#);

            let activity = activity_of(&replaced(TOOLS_USED, BASH, &call));

            assert_eq!(
                activity
                    .observations()
                    .iter()
                    .filter(|observation| matches!(observation, ToolObservation::ShellCommand(_)))
                    .count(),
                0,
                "{tool}"
            );
            assert_eq!(
                gaps(&activity),
                [EvidenceGap::UnreadableCommand {
                    call_line: line(10),
                }],
                "{tool}"
            );
        }
    }

    #[test]
    fn powershell_and_monitor_run_commands() {
        let as_tool = |tool: &str| {
            let call = format!(r#""name":"{tool}","input":{{"command":"echo three > other.txt""#);
            activity_of(&replaced(TOOLS_USED, BASH, &call))
                .observations()
                .iter()
                .filter(|observation| matches!(observation, ToolObservation::ShellCommand(_)))
                .count()
        };

        assert_eq!(as_tool("PowerShell"), 1);
        assert_eq!(as_tool("Monitor"), 1);
    }

    #[test]
    fn a_command_is_kept_only_to_its_limit() {
        let text = format!("echo {}é", "x".repeat(MAX_COMMAND - 6));

        let capped = CappedText::new(&text, MAX_COMMAND);

        // The `é` straddles the limit, so the prefix stops before it.
        assert_eq!(capped.prefix.len(), MAX_COMMAND - 1);
        assert_eq!(capped.original_bytes, text.len());
    }

    #[test]
    fn a_session_without_its_ending_cannot_clear_anything() {
        assert_eq!(
            gaps(&activity_of(&without(TOOLS_USED, "result"))),
            [EvidenceGap::SessionEndMissing]
        );
    }

    #[test]
    fn a_damaged_message_is_an_explicit_gap_beside_later_actions() {
        let activity = activity_of(&reshaped(TOOLS_USED, "assistant"));

        assert_eq!(activity.observations().len(), 3);
        assert_eq!(gaps(&activity), [EvidenceGap::TranscriptDamaged]);
    }

    #[test]
    fn opaque_delegation_makes_absent_activity_unknown() {
        let transcript = replaced(TOOLS_USED, r#""name":"ToolSearch""#, r#""name":"Agent""#);

        let activity = activity_of(&transcript);

        assert_eq!(activity.observations().len(), 4);
        assert_eq!(
            gaps(&activity),
            [EvidenceGap::OpaqueTool { call_line: line(6) }]
        );
    }

    #[test]
    fn an_unrecognized_tool_makes_absent_activity_unknown() {
        let transcript = replaced(
            TOOLS_USED,
            r#""name":"ToolSearch""#,
            r#""name":"FutureTool""#,
        );

        let activity = activity_of(&transcript);

        assert_eq!(
            gaps(&activity),
            [EvidenceGap::UnrecognizedTool { call_line: line(6) }]
        );
    }

    #[test]
    fn a_mutation_no_session_vouches_for_leaves_the_record_incomplete() {
        let write = line_with(TOOLS_USED, r#""name":"Write""#);
        // A user message may name no session; a call in one counts for nothing.
        let unscoped = edited(write, |event| {
            event.insert("type".to_owned(), "user".into());
            event.remove("session_id").unwrap();
        });
        let transcript = format!(
            "{}{unscoped}\n{}",
            before(TOOLS_USED, "result"),
            from(TOOLS_USED, "result")
        );
        let call_line = transcript
            .lines()
            .enumerate()
            .filter_map(|(index, line)| line.contains(r#""name":"Write""#).then_some(index + 1))
            .last()
            .and_then(NonZeroUsize::new)
            .unwrap();

        let activity = activity_of(&transcript);

        assert_eq!(activity.observations().len(), 4);
        assert_eq!(
            gaps(&activity),
            [EvidenceGap::UnattributedActivity { call_line }]
        );
    }

    #[test]
    fn too_many_gaps_are_bounded_and_keep_the_first_omitted_calls_line() {
        let mut gaps = Gaps::keeping(3);
        gaps.push(EvidenceGap::TranscriptDamaged);
        gaps.push(EvidenceGap::UnattributedActivity { call_line: line(2) });
        gaps.push(EvidenceGap::UnreadableCommand { call_line: line(3) });
        gaps.push(EvidenceGap::UnreadableCommand { call_line: line(4) });

        assert_eq!(
            gaps.into_vec(),
            [
                EvidenceGap::TranscriptDamaged,
                EvidenceGap::UnattributedActivity { call_line: line(2) },
                EvidenceGap::ObservationLimit {
                    call_line: Some(line(3)),
                },
            ]
        );
    }
}
