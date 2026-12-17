//! Whether a Claude Code tool call can hide activity from this adapter.
//!
//! A complete evidence record is a closed-world claim: every call that ran is present in
//! the parent transcript in a form the evidence extractors can account for, or is known
//! not to contain nested tool activity. New tools therefore start out unrecognized
//! rather than silently becoming harmless.

/// How completely the parent transcript exposes a tool call's possible effects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Visibility {
    /// The parent transcript exposes the call at the boundary the extractors consume.
    Observable,
    /// The call can perform nested work that the parent transcript need not show.
    Opaque,
    /// The adapter has not classified this tool yet.
    Unrecognized,
}

/// Classifies a tool by the evidence boundary promised by Claude Code's transcript.
pub(super) fn visibility(name: &str) -> Visibility {
    match name {
        // Effects interpreted by `activity`, or reads interpreted by `loads`.
        "Write" | "Edit" | "NotebookEdit" | "Bash" | "PowerShell" | "Monitor" | "Read"
        | "Skill" => Visibility::Observable,

        // These calls do not execute nested local tools. Keeping this list explicit is
        // deliberate: a newly introduced tool must not quietly make absence meaningful.
        "Glob" | "Grep" | "LSP" | "ToolSearch" | "WebFetch" | "WebSearch" => Visibility::Observable,

        // Delegation and code-running tools can mutate files or read skills without
        // emitting their nested calls in the parent stream. Worktree tools also change
        // filesystem state outside the mutations this adapter recognizes.
        "Agent" | "Task" | "Workflow" | "REPL" | "EnterWorktree" | "ExitWorktree" => {
            Visibility::Opaque
        }
        _ => Visibility::Unrecognized,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_effects_are_observable() {
        for tool in ["Write", "Bash", "Read", "Skill", "ToolSearch"] {
            assert_eq!(visibility(tool), Visibility::Observable, "{tool}");
        }
    }

    #[test]
    fn nested_execution_is_opaque() {
        for tool in [
            "Agent",
            "Task",
            "Workflow",
            "REPL",
            "EnterWorktree",
            "ExitWorktree",
        ] {
            assert_eq!(visibility(tool), Visibility::Opaque, "{tool}");
        }
    }

    #[test]
    fn a_future_tool_is_not_assumed_harmless() {
        assert_eq!(visibility("FutureTool"), Visibility::Unrecognized);
    }
}
