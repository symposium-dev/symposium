//! Skill-load attempts extracted from a Claude Code transcript (RFD reference,
//! "Skills used").
//!
//! This adapter recognizes an exact `Skill` identifier or a `Read` of a trusted
//! installed `SKILL.md`. It retains the call, its result, and any gap that makes
//! absence unknowable; [`crate::expect::skill_use`] interprets those facts. Shell
//! commands such as `cat SKILL.md` are not detected. Visible subagent calls count;
//! opaque delegation makes absence unknowable. Pairing calls with results is
//! [`super::calls`]' responsibility.

use std::path::Path;

use serde::Deserialize;

use super::calls::{CallResult, Scope, ToolCall};
use super::tools::{Visibility, visibility};
use crate::client::InstalledSkill;
use crate::observe::path;
use crate::observe::skill::{
    AttemptResult, Completeness, EvidenceGap, LoadMethod, SkillLoadAttempt, SkillLoads,
};

#[derive(Debug, Deserialize)]
struct SkillInput {
    skill: String,
}

#[derive(Debug, Deserialize)]
struct ReadInput {
    file_path: String,
}

/// Matches tool calls to the skills they would load.
pub(super) struct Skills<'a> {
    skills: &'a [InstalledSkill],
}

impl<'a> Skills<'a> {
    pub(super) fn new(skills: &'a [InstalledSkill]) -> Self {
        Self { skills }
    }

    fn position(&self, matches: impl Fn(usize) -> bool) -> Option<usize> {
        (0..self.skills.len()).find(|&index| matches(index))
    }

    pub(super) fn observations(&self, calls: &super::calls::Calls) -> SkillLoads {
        let mut gaps = Vec::new();
        if calls.damaged() {
            gaps.push(EvidenceGap::TranscriptDamaged);
        }
        let mut attempts = Vec::new();
        for call in calls.iter() {
            match (self.matched(call), call.scope) {
                (Ok(Some((index, method))), super::calls::Scope::Session) => {
                    let result = match call.result {
                        CallResult::Succeeded { line } => {
                            AttemptResult::Succeeded { result_line: line }
                        }
                        CallResult::Failed { line } => AttemptResult::Failed { result_line: line },
                        CallResult::Missing => AttemptResult::Unresolved,
                    };
                    attempts.push(SkillLoadAttempt {
                        skill: self.skills[index].name.clone(),
                        method,
                        call_line: call.call_line,
                        result,
                    });
                }
                (Ok(Some(_)), super::calls::Scope::Unscoped) => {
                    gaps.push(EvidenceGap::UnattributedAttempt {
                        call_line: call.call_line,
                    });
                }
                (Err(()), _) => {
                    gaps.push(EvidenceGap::UnreadableAttempt {
                        call_line: call.call_line,
                    });
                }
                (Ok(None), scope) => match (visibility(&call.name), scope) {
                    (Visibility::Observable, _) => {}
                    (Visibility::Opaque, super::calls::Scope::Session) => {
                        gaps.push(EvidenceGap::OpaqueTool {
                            call_line: call.call_line,
                        });
                    }
                    (Visibility::Unrecognized, super::calls::Scope::Session) => {
                        gaps.push(EvidenceGap::UnrecognizedTool {
                            call_line: call.call_line,
                        });
                    }
                    (Visibility::Opaque | Visibility::Unrecognized, Scope::Unscoped) => {
                        gaps.push(EvidenceGap::UnattributedAttempt {
                            call_line: call.call_line,
                        });
                    }
                },
            }
        }
        let completeness = match calls.ending_line() {
            Some(ending_line) if gaps.is_empty() => Completeness::Complete { ending_line },
            ending_line => {
                if ending_line.is_none() {
                    gaps.push(EvidenceGap::SessionEndMissing);
                }
                Completeness::from_gaps(gaps)
            }
        };
        SkillLoads::new(attempts, completeness)
    }

    fn matched(&self, call: &ToolCall) -> Result<Option<(usize, LoadMethod)>, ()> {
        match call.name.as_str() {
            "Skill" => {
                let SkillInput { skill: called } =
                    SkillInput::deserialize(&*call.input).map_err(drop)?;
                Ok(self
                    .position(|index| called == self.skills[index].load_name())
                    .map(|index| (index, LoadMethod::SkillTool)))
            }
            "Read" => {
                let ReadInput { file_path } = ReadInput::deserialize(&*call.input).map_err(drop)?;
                let read = path::lexical_absolute(&call.cwd, Path::new(&file_path)).ok_or(())?;
                Ok(self
                    .position(|index| self.skills[index].matches_skill_md(&read))
                    .map(|index| (index, LoadMethod::FileRead)))
            }
            _ => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;
    use std::path::PathBuf;

    use uuid::Uuid;

    use super::*;
    use crate::client::claude::fixtures::{
        FINISHED, READ_LOADED, SKILL_FAILED, SKILL_LOADED, as_session, before, before_line_with,
        editing, first, from, line_with, recorded_session, replaced, reshaped,
        without_user_sessions,
    };
    use crate::client::claude::transcript::read_text;
    use crate::client::claude::version;
    use crate::task::SkillName;

    const PROJECT: &str = "/trial/project";

    fn skill(name: &str, dir: &str) -> InstalledSkill {
        let project = Path::new(PROJECT);
        InstalledSkill::before_launch(
            SkillName::new(name).unwrap(),
            name.to_owned(),
            project,
            project.join(".claude/skills").join(dir).join("SKILL.md"),
        )
    }

    fn greeting() -> InstalledSkill {
        skill("fixture-greeting", "fixture-greeting")
    }

    fn observations_in(transcript: &str, skills: &[InstalledSkill]) -> SkillLoads {
        read_text(
            transcript,
            Path::new(PROJECT),
            recorded_session(),
            version::MINIMUM,
            skills,
        )
        .skill_loads
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum ObservedResult {
        Succeeded,
        Failed,
        Unresolved,
    }

    fn results_for(loads: &SkillLoads, skill: &InstalledSkill) -> Vec<ObservedResult> {
        loads
            .attempts()
            .iter()
            .filter(|attempt| attempt.skill == skill.name)
            .map(|attempt| match attempt.result {
                AttemptResult::Succeeded { .. } => ObservedResult::Succeeded,
                AttemptResult::Failed { .. } => ObservedResult::Failed,
                AttemptResult::Unresolved => ObservedResult::Unresolved,
            })
            .collect()
    }

    fn assert_complete(loads: &SkillLoads) {
        assert!(
            matches!(loads.completeness(), Completeness::Complete { .. }),
            "{loads:?}"
        );
    }

    fn assert_incomplete(loads: &SkillLoads) {
        assert!(
            matches!(loads.completeness(), Completeness::Incomplete { .. }),
            "{loads:?}"
        );
    }

    /// The first line of `transcript` that contains `marker`, as another session's.
    fn foreign(transcript: &str, marker: &str) -> String {
        as_session(line_with(transcript, marker), Uuid::new_v4())
    }

    /// The installed skills, as the recorded `Read` names them.
    const READ_PATH: &str = r#""file_path":".claude/skills"#;

    /// The recorded `Read`, naming the skills directory as `skills`.
    fn reading(skills: &str) -> String {
        replaced(READ_LOADED, READ_PATH, &format!(r#""file_path":"{skills}"#))
    }

    fn assert_observation(
        transcript: &str,
        skill: InstalledSkill,
        expected: &[ObservedResult],
        complete: bool,
    ) {
        let loads = observations_in(transcript, std::slice::from_ref(&skill));
        assert_eq!(results_for(&loads, &skill), expected);
        if complete {
            assert_complete(&loads);
        } else {
            assert_incomplete(&loads);
        }
    }

    fn assert_greeting(transcript: &str, expected: &[ObservedResult], complete: bool) {
        assert_observation(transcript, greeting(), expected, complete);
    }

    fn line_of(transcript: &str, marker: &str) -> NonZeroUsize {
        let line = transcript
            .lines()
            .position(|line| line.contains(marker))
            .map(|index| index + 1)
            .unwrap();
        NonZeroUsize::new(line).unwrap()
    }

    fn gaps_in(transcript: &str) -> Vec<EvidenceGap> {
        observations_in(transcript, &[greeting()])
            .completeness()
            .gaps()
            .collect()
    }

    #[test]
    fn a_skill_call_is_retained_as_an_observation_with_its_source_lines() {
        let reading = read_text(
            SKILL_LOADED,
            Path::new(PROJECT),
            recorded_session(),
            version::MINIMUM,
            &[greeting()],
        );

        assert_eq!(
            reading.skill_loads.attempts(),
            [SkillLoadAttempt {
                skill: greeting().name,
                method: LoadMethod::SkillTool,
                call_line: line_of(SKILL_LOADED, r#""name":"Skill""#),
                result: AttemptResult::Succeeded {
                    result_line: line_of(SKILL_LOADED, r#""type":"tool_result""#),
                },
            }]
        );
        assert_eq!(
            reading.skill_loads.completeness(),
            &Completeness::Complete {
                ending_line: line_of(SKILL_LOADED, r#""type":"result""#),
            }
        );
    }

    #[test]
    fn a_read_of_a_native_bundles_payload_loads_the_skill() {
        let dir = tempfile::TempDir::new().unwrap();
        let project = dir.path();
        let payload = project.join(".claude/skills/a-plugin/skills/fixture-greeting");
        let held = bundled_greeting(project);
        let transcript = bundled_read(project, "a-plugin", "genuine skill");

        let loads = observations_in(&transcript, std::slice::from_ref(&held));

        assert_eq!(results_for(&loads, &held), [ObservedResult::Succeeded]);
        assert_complete(&loads);
        assert!(
            !payload.exists(),
            "load detection must not depend on the bundle surviving"
        );
    }

    #[test]
    fn reading_an_unrelated_bundle_does_not_load_the_genuine_skill() {
        let dir = tempfile::TempDir::new().unwrap();
        let project = dir.path();
        let genuine = write_bundled_skill(project, "a-plugin", "genuine skill");
        write_bundled_skill(project, "decoy", "unrelated text");
        let held = bundled_greeting(project);

        let loads = observations_in(
            &bundled_read(project, "decoy", "unrelated text"),
            std::slice::from_ref(&held),
        );

        assert_eq!(results_for(&loads, &held), []);
        assert_complete(&loads);
        assert_eq!(std::fs::read_to_string(genuine).unwrap(), "genuine skill");
    }

    fn write_bundled_skill(project: &Path, bundle: &str, content: &str) -> PathBuf {
        let path = project
            .join(".claude/skills")
            .join(bundle)
            .join("skills/fixture-greeting/SKILL.md");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, content).unwrap();
        path
    }

    fn bundled_greeting(project: &Path) -> InstalledSkill {
        InstalledSkill::before_launch(
            SkillName::new("fixture-greeting").unwrap(),
            "a-plugin:fixture-greeting".to_owned(),
            project,
            project.join(".claude/skills/a-plugin/skills/fixture-greeting/SKILL.md"),
        )
    }

    fn bundled_read(project: &Path, bundle: &str, content: &str) -> String {
        let transcript = editing(
            READ_LOADED,
            |line| line.contains(r#""type":"tool_result""#),
            |event| event["message"]["content"][0]["content"] = content.into(),
        );
        let transcript = replaced(
            &transcript,
            "skills/fixture-greeting/SKILL.md",
            &format!("skills/{bundle}/skills/fixture-greeting/SKILL.md"),
        );
        replaced(
            &transcript,
            PROJECT,
            &project.to_string_lossy().replace('\\', "/"),
        )
    }

    #[test]
    fn a_loose_read_does_not_load_a_skill_bound_to_a_native_bundle() {
        let held = bundled_greeting(Path::new(PROJECT));

        let loads = observations_in(READ_LOADED, std::slice::from_ref(&held));

        assert_eq!(results_for(&loads, &held), []);
        assert_complete(&loads);
    }

    #[test]
    fn a_successful_skill_call_loads_the_skill() {
        assert_greeting(SKILL_LOADED, &[ObservedResult::Succeeded], true);
    }

    #[test]
    fn a_successful_read_of_the_installed_skill_md_loads_the_skill() {
        let loads = observations_in(READ_LOADED, &[greeting()]);

        assert_eq!(
            loads.attempts(),
            [SkillLoadAttempt {
                skill: greeting().name,
                method: LoadMethod::FileRead,
                call_line: line_of(READ_LOADED, r#""name":"Read""#),
                result: AttemptResult::Succeeded {
                    result_line: line_of(READ_LOADED, r#""type":"tool_result""#),
                },
            }]
        );
        assert_complete(&loads);
    }

    #[test]
    fn incompleteness_keeps_the_reason_and_relevant_line() {
        let damaged = format!("not json\n{FINISHED}");
        assert_eq!(gaps_in(&damaged), [EvidenceGap::TranscriptDamaged]);

        let no_ending = before(FINISHED, "result");
        assert_eq!(gaps_in(&no_ending), [EvidenceGap::SessionEndMissing]);

        let unattributed = editing(
            SKILL_LOADED,
            |line| line.contains(r#""type":"tool_use""#),
            |event| {
                event["type"] = "user".into();
                event.remove("session_id").unwrap();
            },
        );
        assert_eq!(
            gaps_in(&unattributed),
            [EvidenceGap::UnattributedAttempt {
                call_line: line_of(&unattributed, r#""name":"Skill""#),
            }]
        );

        let unreadable = replaced(SKILL_LOADED, r#""skill":"fixture-greeting""#, r#""x":1"#);
        assert_eq!(
            gaps_in(&unreadable),
            [EvidenceGap::UnreadableAttempt {
                call_line: line_of(&unreadable, r#""name":"Skill""#),
            }]
        );
    }

    #[test]
    fn a_read_finds_a_skill_installed_under_a_hashed_directory() {
        let transcript = replaced(
            READ_LOADED,
            "skills/fixture-greeting/SKILL.md",
            "skills/fixture-greeting-0123abcd/SKILL.md",
        );
        let hashed = skill("fixture-greeting", "fixture-greeting-0123abcd");

        assert_observation(&transcript, hashed, &[ObservedResult::Succeeded], true);
        assert_greeting(&transcript, &[], true);
    }

    #[test]
    fn a_read_by_absolute_path_loads_the_skill() {
        let transcript = reading("/trial/project/.claude/skills");

        assert_greeting(&transcript, &[ObservedResult::Succeeded], true);
    }

    #[test]
    fn a_read_through_dot_dot_reaches_the_same_file() {
        let transcript = reading("src/../.claude/skills");

        assert_greeting(&transcript, &[ObservedResult::Succeeded], true);
    }

    #[test]
    fn a_relative_read_is_resolved_where_claude_code_ran() {
        let transcript = replaced(
            &reading("../.claude/skills"),
            r#""cwd":"/trial/project""#,
            r#""cwd":"/trial/project/src""#,
        );

        assert_greeting(&transcript, &[ObservedResult::Succeeded], true);
    }

    #[test]
    fn each_relative_read_resolves_where_claude_code_ran_when_it_was_made() {
        let call = line_with(READ_LOADED, r#""name":"Read""#);
        let result = line_with(READ_LOADED, r#""type":"tool_result""#);
        let init = line_with(READ_LOADED, r#""subtype":"init""#);
        let moved = replaced(
            init,
            r#""cwd":"/trial/project""#,
            r#""cwd":"/trial/elsewhere""#,
        );
        let id = "toolu_01516sTbHU5oWta7zdRLvjd5";
        let later_call = replaced(
            &replaced(call, id, "toolu_later"),
            "fixture-greeting",
            "fixture-elsewhere",
        );
        let later_result = replaced(result, id, "toolu_later");
        // One `Read` before an `init` that moves the session, one after it.
        let mut lines = Vec::new();
        for line in READ_LOADED.lines() {
            if line == init {
                lines.extend([call, result, &moved, &later_call, &later_result]);
            } else if line != call && line != result {
                lines.push(line);
            }
        }
        let transcript = lines.join("\n");
        let elsewhere_root = Path::new("/trial/elsewhere");
        let elsewhere = InstalledSkill::before_launch(
            SkillName::new("fixture-elsewhere").unwrap(),
            "fixture-elsewhere".to_owned(),
            elsewhere_root,
            elsewhere_root.join(".claude/skills/fixture-elsewhere/SKILL.md"),
        );

        let greeting = greeting();
        let loads = observations_in(&transcript, &[greeting.clone(), elsewhere.clone()]);

        assert_eq!(results_for(&loads, &greeting), [ObservedResult::Succeeded]);
        assert_eq!(results_for(&loads, &elsewhere), [ObservedResult::Succeeded]);
        assert_complete(&loads);
    }

    #[test]
    fn a_read_from_elsewhere_does_not_load_the_skill() {
        let transcript = replaced(
            READ_LOADED,
            r#""cwd":"/trial/project""#,
            r#""cwd":"/trial/elsewhere""#,
        );

        assert_greeting(&transcript, &[], true);
    }

    #[cfg(unix)]
    #[test]
    fn a_read_through_a_linked_directory_reaches_the_same_file() {
        let dir = tempfile::TempDir::new().unwrap();
        let real = dir.path().join("real");
        let installed = real.join(".claude/skills/fixture-greeting");
        std::fs::create_dir_all(&installed).unwrap();
        std::fs::write(installed.join("SKILL.md"), "").unwrap();
        let linked = dir.path().join("linked");
        std::os::unix::fs::symlink(&real, &linked).unwrap();
        let held = InstalledSkill::before_launch(
            SkillName::new("fixture-greeting").unwrap(),
            "fixture-greeting".to_owned(),
            &linked,
            linked.join(".claude/skills/fixture-greeting/SKILL.md"),
        );
        let transcript = reading(&format!("{}/.claude/skills", real.display()));

        assert_observation(&transcript, held, &[ObservedResult::Succeeded], true);
    }

    #[cfg(unix)]
    #[test]
    fn changing_a_link_after_a_read_does_not_relabel_the_read() {
        let dir = tempfile::TempDir::new().unwrap();
        let project = dir.path().join("project");
        let skills = project.join(".claude/skills");
        let installed = skills.join("fixture-greeting");
        std::fs::create_dir_all(&installed).unwrap();
        std::fs::write(installed.join("SKILL.md"), "genuine skill").unwrap();
        let held = InstalledSkill::before_launch(
            SkillName::new("fixture-greeting").unwrap(),
            "fixture-greeting".to_owned(),
            &project,
            installed.join("SKILL.md"),
        );
        let decoy = project.join("decoy");
        let transcript = reading(&decoy.to_string_lossy());

        // The transcript says the read happened before this link existed. Looking at the
        // post-session filesystem must not turn that earlier decoy read into a skill load.
        std::os::unix::fs::symlink(&skills, &decoy).unwrap();

        assert_observation(&transcript, held, &[], true);
    }

    #[test]
    fn a_last_line_cut_off_mid_write_makes_an_unloaded_skill_unknown() {
        let transcript = format!("{FINISHED}{{\"type\":\"assist");

        assert_greeting(&transcript, &[], false);
    }

    #[test]
    fn a_failed_skill_call_is_an_attempt() {
        let missing = skill("fixture-missing", "fixture-missing");

        assert_observation(SKILL_FAILED, missing, &[ObservedResult::Failed], true);
    }

    #[test]
    fn a_plugin_skill_is_matched_by_its_qualified_name() {
        let transcript = replaced(
            SKILL_LOADED,
            r#""skill":"fixture-greeting""#,
            r#""skill":"a-plugin:fixture-greeting""#,
        );

        assert_observation(
            &transcript,
            bundled_greeting(Path::new(PROJECT)),
            &[ObservedResult::Succeeded],
            true,
        );
    }

    #[test]
    fn another_plugins_skill_with_the_same_leaf_is_not_a_load() {
        let transcript = replaced(
            SKILL_LOADED,
            r#""skill":"fixture-greeting""#,
            r#""skill":"other-plugin:fixture-greeting""#,
        );

        assert_observation(&transcript, bundled_greeting(Path::new(PROJECT)), &[], true);
    }

    #[test]
    fn a_skill_whose_name_only_ends_the_same_is_not_loaded() {
        let transcript = replaced(
            SKILL_LOADED,
            r#""skill":"fixture-greeting""#,
            r#""skill":"other-fixture-greeting""#,
        );

        assert_greeting(&transcript, &[], true);
    }

    #[test]
    fn a_complete_session_without_a_load_is_not_observed() {
        assert_greeting(FINISHED, &[], true);
    }

    #[test]
    fn each_skill_is_decided_on_its_own() {
        let other = skill("fixture-other", "fixture-other");

        let greeting = greeting();
        let loads = observations_in(SKILL_LOADED, &[other.clone(), greeting.clone()]);

        assert_eq!(results_for(&loads, &other), []);
        assert_eq!(results_for(&loads, &greeting), [ObservedResult::Succeeded]);
        assert_complete(&loads);
    }

    #[test]
    fn a_call_cut_off_before_its_result_is_unknown() {
        let transcript = before_line_with(SKILL_LOADED, r#""type":"tool_result""#);

        assert_greeting(&transcript, &[ObservedResult::Unresolved], false);
    }

    #[test]
    fn a_stream_without_its_result_event_is_unknown() {
        let transcript = before(FINISHED, "result");

        assert_greeting(&transcript, &[], false);
    }

    #[test]
    fn a_load_stands_when_the_stream_is_then_cut_off() {
        let transcript = format!("{}{{\"type\":\"assist", before(SKILL_LOADED, "result"));

        assert_greeting(&transcript, &[ObservedResult::Succeeded], false);
    }

    #[test]
    fn an_unreadable_line_makes_an_unloaded_skill_unknown() {
        let transcript = format!("not json\n{FINISHED}");

        assert_greeting(&transcript, &[], false);
    }

    #[test]
    fn a_tool_call_that_does_not_parse_is_unknown() {
        let transcript = replaced(SKILL_LOADED, r#""id":"toolu_"#, r#""call":"toolu_"#);

        assert_greeting(&transcript, &[], false);
    }

    #[test]
    fn another_sessions_skill_load_is_not_this_sessions() {
        let transcript = format!(
            "{}{}\n{}\n{}",
            before(FINISHED, "result"),
            foreign(SKILL_LOADED, r#""type":"tool_use""#),
            foreign(SKILL_LOADED, r#""type":"tool_result""#),
            from(FINISHED, "result"),
        );

        assert_greeting(&transcript, &[], false);
    }

    #[test]
    fn another_sessions_result_does_not_complete_this_one() {
        let transcript = format!(
            "{}{}\n",
            before(FINISHED, "result"),
            as_session(first(FINISHED, "result"), Uuid::new_v4()),
        );

        assert_greeting(&transcript, &[], false);
    }

    #[test]
    fn an_irrelevant_tools_unfamiliar_input_is_not_decoded() {
        let call = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"toolu_future","name":"ToolSearch","input":[1,"two"]}]},"session_id":"00000000-0000-4000-8000-000000000000"}"#;
        let answer = r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"toolu_future","content":"ok"}]},"session_id":"00000000-0000-4000-8000-000000000000"}"#;
        let transcript = format!("{call}\n{answer}\n{FINISHED}");

        assert_greeting(&transcript, &[], true);
    }

    #[test]
    fn a_tool_result_without_a_session_answers_this_sessions_call() {
        assert_greeting(
            &without_user_sessions(SKILL_LOADED),
            &[ObservedResult::Succeeded],
            true,
        );
    }

    #[test]
    fn a_skill_call_without_a_session_is_unknown() {
        let transcript = editing(
            SKILL_LOADED,
            |line| line.contains(r#""type":"tool_use""#),
            |event| {
                event.remove("session_id").unwrap();
            },
        );

        assert_greeting(&transcript, &[], false);
    }

    #[test]
    fn a_message_that_cannot_be_decoded_makes_an_unloaded_skill_unknown() {
        assert_greeting(&reshaped(FINISHED, "assistant"), &[], false);
    }

    #[test]
    fn a_load_stands_when_a_later_message_cannot_be_decoded() {
        let reshaped = r#"{"type":"assistant","message":"a new shape","session_id":"00000000-0000-4000-8000-000000000000"}"#;
        let transcript = format!(
            "{}{reshaped}\n{}",
            before(SKILL_LOADED, "result"),
            from(SKILL_LOADED, "result")
        );

        assert_greeting(&transcript, &[ObservedResult::Succeeded], false);
    }

    #[test]
    fn an_unknown_content_block_is_ignored() {
        let block = r#"{"type":"assistant","message":{"content":[{"type":"future_block","data":[1]}]},"session_id":"00000000-0000-4000-8000-000000000000"}"#;
        let transcript = format!("{block}\n{FINISHED}");

        assert_greeting(&transcript, &[], true);
    }

    #[test]
    fn a_visible_subagents_skill_load_counts() {
        let transcript = replaced(
            SKILL_LOADED,
            r#""parent_tool_use_id":null"#,
            r#""parent_tool_use_id":"toolu_parent""#,
        );

        assert_greeting(&transcript, &[ObservedResult::Succeeded], true);
    }

    #[test]
    fn opaque_delegation_keeps_a_load_but_makes_absence_unknown() {
        let call = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"toolu_agent","name":"Agent","input":{"prompt":"inspect"}}]},"session_id":"00000000-0000-4000-8000-000000000000"}"#;
        let result = r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"toolu_agent","content":"done"}]},"session_id":"00000000-0000-4000-8000-000000000000"}"#;
        let transcript = format!(
            "{}{call}\n{result}\n{}",
            before(SKILL_LOADED, "result"),
            from(SKILL_LOADED, "result"),
        );

        assert_eq!(
            results_for(&observations_in(&transcript, &[greeting()]), &greeting()),
            [ObservedResult::Succeeded]
        );
        assert_eq!(
            gaps_in(&transcript),
            [EvidenceGap::OpaqueTool {
                call_line: line_of(&transcript, r#""name":"Agent""#),
            }]
        );
    }

    #[test]
    fn an_unrecognized_tool_makes_an_absent_skill_load_unknown() {
        let transcript = replaced(SKILL_LOADED, r#""name":"Skill""#, r#""name":"FutureTool""#);

        assert_eq!(
            gaps_in(&transcript),
            [EvidenceGap::UnrecognizedTool {
                call_line: line_of(&transcript, r#""name":"FutureTool""#),
            }]
        );
    }

    #[test]
    fn a_skill_call_without_its_name_is_unknown() {
        let transcript = replaced(SKILL_LOADED, r#""skill":"fixture-greeting""#, r#""x":1"#);

        assert_greeting(&transcript, &[], false);
    }
}
