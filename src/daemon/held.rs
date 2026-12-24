//! The held-actions queue: things a daemon agent wanted to do that need the
//! human (a permission nobody can give unattended; later, irreversible or
//! external actions chosen by the missions layer). Each held action is
//! appended to `<session>/held.jsonl`, the human is notified, and the agent
//! is told to carry on with other work. The digest and `meccha daemon
//! status` list them.
//!
//! API for the missions layer: [`hold`] to queue one (returns the text for
//! the tool result), [`list`] / [`pending`] to read them, [`resolve`] to
//! record the human's answer.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};

pub const HELD_FILE: &str = "held.jsonl";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct HeldAction {
    pub id: String,
    pub tool: String,
    /// What it would act on (`permission_target`), for one-line display.
    pub target: String,
    pub input: Value,
    pub reason: String,
    pub at: String,
    pub session_id: String,
    #[serde(default)]
    pub mission_id: Option<String>,
    /// `held`, `approved` or `rejected` (later records win).
    #[serde(default = "held")]
    pub status: String,
}

fn held() -> String {
    "held".to_string()
}

pub fn held_path(session_dir: &Path) -> PathBuf {
    session_dir.join(HELD_FILE)
}

/// Queue an action for the human and notify them. Returns the tool result
/// the agent sees.
pub fn hold(session_dir: &Path, session_id: &str, mission_id: Option<&str>, tool: &str, input: &Value, reason: &str) -> String {
    let target = crate::permissions::permission_target(tool, input);
    let action = HeldAction {
        id: format!("h{}", uuid::Uuid::new_v4().simple().to_string().chars().take(8).collect::<String>()),
        tool: tool.to_string(),
        target: target.clone(),
        input: input.clone(),
        reason: reason.to_string(),
        at: super::now_iso(),
        session_id: session_id.to_string(),
        mission_id: mission_id.map(str::to_string),
        status: held(),
    };
    let _ = super::append_jsonl_synced(&held_path(session_dir), &action);
    let label = if target.is_empty() { tool.to_string() } else { format!("{tool}({target})") };
    super::notify::notify(super::notify::Kind::HeldAction, "Meccha is holding an action for you", &format!("{label}: {reason}"));
    format!(
        "Held for the human: {label} needs approval ({reason}) and nobody is at the terminal, so it was added to the held-actions queue ({}) and they were notified. Do not retry it or a variant. Carry on with other work that does not depend on it; prepare everything so it can be applied the moment it is approved.",
        action.id
    )
}

/// Every action, folded by id (the latest record of each).
pub fn list(session_dir: &Path) -> Vec<HeldAction> {
    let mut out: Vec<HeldAction> = Vec::new();
    for action in super::read_jsonl::<HeldAction>(&held_path(session_dir)) {
        match out.iter_mut().find(|a| a.id == action.id) {
            Some(existing) => *existing = action,
            None => out.push(action),
        }
    }
    out
}

pub fn pending(session_dir: &Path) -> Vec<HeldAction> {
    list(session_dir).into_iter().filter(|a| a.status == "held").collect()
}

/// The human allowed this exact call once from another terminal (`meccha
/// approve`, the panel, `ctrl+g`): consume the allowance. True when the
/// call may run now.
pub fn take_allowed(session_dir: &Path, tool: &str, input: &serde_json::Value) -> bool {
    let Some(action) = list(session_dir).into_iter().find(|a| a.status == "allowed" && a.tool == tool && a.input == *input) else {
        return false;
    };
    resolve(session_dir, &action.id, "approved")
}

/// Record the human's answer (`approved` or `rejected`).
pub fn resolve(session_dir: &Path, id: &str, status: &str) -> bool {
    let Some(mut action) = list(session_dir).into_iter().find(|a| a.id == id) else { return false };
    action.status = status.to_string();
    action.at = super::now_iso();
    super::append_jsonl_synced(&held_path(session_dir), &action).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn held_actions_are_queued_folded_and_resolved() {
        let dir = tempfile::tempdir().unwrap();
        super::super::notify::silence_for_tests();
        let text = hold(dir.path(), "s1", Some("m1"), "Bash", &serde_json::json!({"command": "git push"}), "pushes to a remote");
        assert!(text.contains("Held for the human") && text.contains("git push"), "{text}");
        let pending = pending(dir.path());
        assert_eq!(pending.len(), 1);
        assert!(resolve(dir.path(), &pending[0].id, "approved"));
        assert!(super::pending(dir.path()).is_empty());
        assert_eq!(list(dir.path())[0].status, "approved");
    }
}
