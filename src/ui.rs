//! Host interaction traits. The agent loop calls these methods; headless runs
//! use a deny-only prompter, while the interactive REPL supplies a terminal one.

use anyhow::Result;
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PermissionChoice {
    Allow,
    /// Allow and remember the scope from `permissions::session_grant`.
    AllowAlways,
    /// Allow (and remember, when `always`) with the user's note for the
    /// model (`tab` on an approval row).
    AllowWithNote { note: String, always: bool },
    Deny,
    /// Deny, with the user's note on what to do instead.
    DenyWithFeedback(String),
    /// Deny and stop the running turn so the user can say what to do
    /// instead (Esc, Ctrl+C, or the deny row with no note).
    Interrupt,
}

/// Prefix of a tool result the user approved with a note.
pub const USER_APPROVED_NOTE_PREFIX: &str = "User approved with a note:";

/// Prefix of every tool result produced by a user's denial. The renderer
/// relies on it to avoid repeating the dialog's own outcome line.
pub const USER_DENIED_PREFIX: &str = "User denied";

/// Tool result text sent to the model when the user denies a call.
pub fn denial_message(tool: &str, feedback: Option<&str>) -> String {
    let note = feedback.map(str::trim).filter(|f| !f.is_empty());
    if tool == "ExitPlanMode" {
        let base = format!(
            "{USER_DENIED_PREFIX} ExitPlanMode: the plan was not approved and plan mode stays on. \
Refine the plan"
        );
        return match note {
            Some(note) => format!("{base}. The user said: {note}"),
            None => format!("{base}, or ask the user what to change."),
        };
    }
    match note {
        Some(note) => format!(
            "{USER_DENIED_PREFIX} {tool}: the tool did not run. The user said: {note}"
        ),
        None => format!(
            "{USER_DENIED_PREFIX} {tool}: the tool did not run. Do not retry the same call; \
continue without it if possible, or ask the user how to proceed."
        ),
    }
}

/// Tool result for a call the user rejected while stopping the turn.
pub fn interrupted_denial_message(tool: &str) -> String {
    format!(
        "{USER_DENIED_PREFIX} {tool}: the user rejected this tool call and stopped the turn. \
The tool did not run (no file was changed, no command ran). Do not retry it or try a workaround; \
wait for the user's next message, which says what to do instead."
    )
}

/// Tool result for calls in the same batch that never ran because the user
/// stopped the turn at an earlier call's dialog.
pub const NOT_RUN_MESSAGE: &str = "Not run: the user stopped the turn before this tool call ran.";

pub trait Prompter: Send + Sync {
    fn ask_permission(&self, tool: &str, input: &Value, reason: &str) -> PermissionChoice;
    /// A subagent (e.g. `Explore`) needs approval; same dialog, labeled.
    fn ask_subagent_permission(&self, _agent: &str, tool: &str, input: &Value, reason: &str) -> PermissionChoice {
        self.ask_permission(tool, input, reason)
    }
    fn ask_question(&self, questions: &Value) -> Result<String, String>;
}

#[derive(Clone, Debug, Default)]
pub struct DenyPrompter;

impl Prompter for DenyPrompter {
    fn ask_permission(&self, _tool: &str, _input: &Value, _reason: &str) -> PermissionChoice {
        PermissionChoice::Deny
    }

    fn ask_question(&self, _questions: &Value) -> Result<String, String> {
        Err("interactive questions are unavailable in this mode; make a reasonable assumption or ask in the final response".to_string())
    }
}

