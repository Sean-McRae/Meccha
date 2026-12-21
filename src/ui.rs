//! Host interaction traits. The agent loop calls these methods; headless runs
//! use a deny-only prompter, while the interactive REPL supplies a terminal one.

use anyhow::Result;
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PermissionChoice {
    Allow,
    AllowAlways,
    Deny,
}

pub trait Prompter: Send + Sync {
    fn ask_permission(&self, tool: &str, input: &Value, reason: &str) -> PermissionChoice;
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

/// Prefix of a tool result for a call the user denied in a dialog.
pub const USER_DENIED_PREFIX: &str = "User denied";
