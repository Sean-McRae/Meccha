//! Host interaction traits. The agent loop calls these methods; headless runs
//! use a deny-only prompter, while the interactive REPL supplies a terminal one.

use anyhow::Result;
use futures_util::future::BoxFuture;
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
    /// Nobody answered and the user is away (`ask_permission_while_there`).
    Away,
    /// The user switched on full autonomy meanwhile: it is no yes to this
    /// call; it is judged again, as any other now.
    Freed,
    /// Deny and stop the running turn so the user can say what to do
    /// instead (Esc, Ctrl+C, or the deny row with no note).
    Interrupt,
}

/// Prefix of a tool result the user approved with a note.
pub const USER_APPROVED_NOTE_PREFIX: &str = "User approved with a note:";

/// Prefix of every tool result produced by a user's denial. The renderer
/// relies on it to avoid repeating the dialog's own outcome line.
pub const USER_DENIED_PREFIX: &str = "User denied";

/// Added to every refusal of a tool call (a deny rule, a mode that cannot
/// ask, the user's no, a held action denied): the refusal is about the
/// action, so the same effect must not be sought another way. It adds no
/// gate and changes nothing about what is permitted.
pub const DENIAL_GUIDANCE: &str = "This is the user's decision about the action, not about the tool: the same check applies whichever tool, script or agent attempts it, so do not probe for another route. Continue with what is allowed, deliver the result, and say plainly what could not be run or checked.";

/// `Permission denied: <reason>. <guidance>` for a call a rule refused.
pub fn rule_denial_message(reason: &str) -> String {
    format!("Permission denied: {}. {DENIAL_GUIDANCE}", reason.trim_end_matches('.'))
}

/// A call that needed approval in a session that cannot ask for it.
/// `allowed` says what does run without approval, when that is known.
pub fn unattended_denial_message(label: &str, reason: &str, allowed: &str) -> String {
    format!("Permission denied for {label} ({reason}): this session cannot ask the user for approval.{allowed} {DENIAL_GUIDANCE}")
}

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
            "{USER_DENIED_PREFIX} {tool}: the tool did not run. {DENIAL_GUIDANCE} The user said: {note}"
        ),
        None => format!(
            "{USER_DENIED_PREFIX} {tool}: the tool did not run. {DENIAL_GUIDANCE} If nothing useful is left to do, ask the user how to proceed."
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

/// Who asks: the call of the model, and the helper that made it.
#[derive(Clone, Copy, Debug, Default)]
pub struct Asker<'a> {
    /// The id of the tool call; empty when there is none.
    pub call: &'a str,
    /// A helper's type and id; `None` for the agent the person talks to.
    pub helper: Option<(&'a str, &'a str)>,
}

/// One call that needs the person's word.
#[derive(Clone, Copy)]
pub struct PermissionAsk<'a> {
    pub asker: Asker<'a>,
    pub tool: &'a str,
    pub input: &'a Value,
    pub reason: &'a str,
    /// Give up once they have been away for the away limit.
    pub while_there: bool,
    /// Who judges the call, and whether it goes ahead when full autonomy is
    /// switched on while this is open. `None`: it stays open then.
    pub judge: Option<(&'a crate::permissions::PermissionEngine, bool)>,
}

pub trait Prompter: Send + Sync {
    fn ask_permission(&self, tool: &str, input: &Value, reason: &str) -> PermissionChoice;
    /// A subagent (e.g. `Explore`) needs approval; same dialog, labeled.
    fn ask_subagent_permission(&self, _agent: &str, tool: &str, input: &Value, reason: &str) -> PermissionChoice {
        self.ask_permission(tool, input, reason)
    }
    /// The same question, given up ([`PermissionChoice::Away`]) once the
    /// user has been away for the away limit.
    fn ask_permission_while_there(&self, agent: Option<&str>, tool: &str, input: &Value, reason: &str) -> PermissionChoice {
        match agent {
            Some(agent) => self.ask_subagent_permission(agent, tool, input, reason),
            None => self.ask_permission(tool, input, reason),
        }
    }
    fn ask_question(&self, questions: &Value) -> Result<String, String>;
    /// The same, left open until `gone` says nobody will answer: the answers
    /// so far, and how many of the questions they cover.
    fn ask_question_unless(&self, questions: &Value, gone: &dyn Fn() -> bool) -> Result<(String, usize), String> {
        let _ = gone;
        self.ask_question(questions).map(|answers| (answers, questions.as_array().map_or(0, Vec::len)))
    }

    /// The question about a call, for one that can wait without holding up
    /// the rest: two helpers may ask side by side. A terminal has one
    /// keyboard and asks one after the other.
    fn permission<'a>(&'a self, ask: PermissionAsk<'a>) -> BoxFuture<'a, PermissionChoice> {
        Box::pin(async move { self.permission_now(ask) })
    }

    /// The same on this thread.
    fn permission_now(&self, ask: PermissionAsk<'_>) -> PermissionChoice {
        let agent = ask.asker.helper.map(|(kind, _)| kind);
        match agent {
            _ if ask.while_there => self.ask_permission_while_there(agent, ask.tool, ask.input, ask.reason),
            Some(agent) => self.ask_subagent_permission(agent, ask.tool, ask.input, ask.reason),
            None => self.ask_permission(ask.tool, ask.input, ask.reason),
        }
    }

    /// [`Prompter::ask_question_unless`] in the same way.
    fn questions<'a>(&'a self, asker: Asker<'a>, questions: &'a Value, gone: &'a (dyn Fn() -> bool + Send + Sync)) -> BoxFuture<'a, Result<(String, usize), String>> {
        let _ = asker;
        Box::pin(async move { self.ask_question_unless(questions, gone) })
    }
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


#[cfg(test)]
mod denial_tests {
    use super::*;

    #[test]
    fn the_users_no_says_it_is_about_the_action_and_to_deliver_what_is_allowed() {
        for message in [denial_message("Bash", None), denial_message("Edit", Some("leave the config alone")), rule_denial_message("Bash needs approval."), unattended_denial_message("Bash(rm x)", "needs approval", "")] {
            assert!(message.contains(DENIAL_GUIDANCE), "{message}");
        }
        assert!(DENIAL_GUIDANCE.contains("not about the tool") && DENIAL_GUIDANCE.contains("whichever tool, script or agent attempts it"));
        assert!(DENIAL_GUIDANCE.contains("deliver the result") && DENIAL_GUIDANCE.contains("what could not be run or checked"));
        assert!(denial_message("Edit", Some("leave the config alone")).ends_with("The user said: leave the config alone"));
        assert_eq!(rule_denial_message("needs approval."), format!("Permission denied: needs approval. {DENIAL_GUIDANCE}"));
        assert!(denial_message("Bash", None).starts_with(USER_DENIED_PREFIX));
    }
}
