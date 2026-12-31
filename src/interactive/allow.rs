//! The one question at the start of a mission: may commands in this project
//! run while you are away?

use crate::mission::grants::{QUESTION, QUESTION_NOTE};
use crate::select::{Choice, Dialog, SelectOutcome, SelectSpec};

/// Would the mode ask about ordinary commands at all?
pub(crate) fn worth_asking(mode: crate::config::PermissionMode) -> bool {
    use crate::config::PermissionMode::*;
    matches!(mode, Default | AcceptEdits)
}

/// The user's answer; `None` without a terminal to ask on. Esc is no.
pub(crate) fn ask_commands(color: bool) -> Option<bool> {
    let mut dialog = Dialog::open(color)?;
    let choices = vec![
        Choice::new("Yes, for this mission"),
        Choice::new("No, hold them for me").describe("it carries on with work that needs no command").closes(),
    ];
    let mut spec = SelectSpec::new(choices, color);
    spec.asks = true;
    spec.title = Some("While you are away".to_string());
    spec.question = Some(QUESTION.to_string());
    spec.body = Some(Box::new(|width: usize| crate::theme::wrap_plain(QUESTION_NOTE, width.max(20))));
    spec.type_to_edit = false;
    Some(matches!(dialog.select(&spec), SelectOutcome::Chosen { index: 0, .. }))
}
