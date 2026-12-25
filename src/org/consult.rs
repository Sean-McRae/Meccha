//! Consulting a stronger model, with a fork of the caller's context.
//!
//! Exists only when `settings.json` names a consult model different from
//! the session's (`"models": {"consult": "…"}`): otherwise there is no
//! `Consult` tool, no prompt text and no call, so ordinary sessions are
//! unchanged and the feature stays provider-agnostic (the model goes to the
//! session's provider by name).
//!
//! - **The tool.** `Consult` takes a question. Meccha sends the caller's
//!   conversation as it stands (its system prompt and messages, the same
//!   prefix the caller's own requests use, so a prompt cache keeps
//!   matching) plus the question to the consult model, with no tools, and
//!   returns the answer. The call runs in the caller's own model slot: the
//!   caller is not generating while it waits, so it never adds a stream to
//!   a slow server.
//! - **Harness-offered moments.** A weak primary often cannot tell when to
//!   ask, so Meccha offers the consult model where it already knows a
//!   judgement matters: as the collective's divergence auditor, as the
//!   merge-gate reviewer, and as the brainstorm judge
//!   (`dispatch::model_for_role`). The track record notes whether those
//!   calls held up, as for any model.

use crate::provider::{ChatRequest, Message, ToolDef};
use crate::tools::{ToolContext, ToolOutcome};
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// `"models": {…}` in settings.json.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelSettings {
    /// A stronger model to consult (absent: no Consult tool).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consult: Option<String>,
}

impl ModelSettings {
    pub fn merge(&mut self, other: ModelSettings) {
        if other.consult.is_some() {
            self.consult = other.consult;
        }
    }
}

/// The consult model, when one is configured and differs from `session`.
pub fn model(runtime: &crate::runtime::Runtime, session: &str) -> Option<String> {
    let m = runtime.loaded.settings.models.consult.as_deref()?.trim();
    (!m.is_empty() && m != session.trim()).then(|| m.to_string())
}

pub fn tool_def() -> ToolDef {
    ToolDef::new(
        "Consult",
        "Ask a stronger model one question with your whole conversation so far as its context (it sees what you see, has no tools, and answers once). Use it at a hard decision: a design choice, a bug you cannot localize, a plan you doubt. Give the question and what you need back.",
        json!({
            "type": "object",
            "properties": {
                "question": {"type": "string", "description": "The question, with what you need in the answer"}
            },
            "required": ["question"]
        }),
    )
}

/// What the caller's conversation was when it called Consult.
#[derive(Clone, Debug, Default)]
pub struct Fork {
    pub system: String,
    pub messages: Vec<Message>,
}

/// The messages to send: the fork, then the question as a user turn
/// (merged into a trailing user message when the fork ends with one, as a
/// tool-call turn does).
pub fn request_messages(fork: &Fork, question: &str) -> Vec<Message> {
    let mut messages = fork.messages.clone();
    let ask = format!(
        "<consult>\nAnother agent paused its work to consult you. Everything above is its conversation so far. Answer its question directly and concretely; you cannot run tools.\n\nQuestion: {}\n</consult>",
        question.trim()
    );
    // A trailing assistant turn that calls tools needs results first; the
    // consult answers instead, so drop that unfinished call.
    if messages.last().is_some_and(|m| m.role == "assistant") {
        messages.pop();
    }
    messages.push(Message::user_text(ask));
    messages
}

pub fn consult_tool<'a>(ctx: &'a ToolContext, input: &'a Value) -> BoxFuture<'a, ToolOutcome> {
    Box::pin(consult_tool_unboxed(ctx, input))
}

async fn consult_tool_unboxed(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let question = input.get("question").and_then(Value::as_str).map(str::trim).unwrap_or("");
    if question.is_empty() {
        return ToolOutcome::err("Consult needs a 'question'.");
    }
    let session_model = ctx.runtime.model.clone();
    let Some(model) = model(&ctx.runtime, &session_model) else {
        return ToolOutcome::err("No consult model is configured (settings: models.consult).");
    };
    let fork = ctx.state.org.fork(&ctx.session_id).unwrap_or_default();
    let request = ChatRequest {
        model: model.clone(),
        system: fork.system.clone(),
        messages: request_messages(&fork, question),
        tools: Vec::new(),
        max_tokens: ctx.runtime.max_tokens.min(4096),
        temperature: None,
    };
    match ctx.runtime.provider.complete(&request).await {
        Ok(response) => {
            ctx.state.add_usage(&response.usage);
            if let Some(m) = ctx.state.mission.lock().unwrap().as_mut().filter(|m| m.is_live()) {
                m.ext.tokens_used += response.usage.total();
            }
            let text = response.text();
            if text.trim().is_empty() {
                ToolOutcome::err(format!("{model} returned no answer."))
            } else {
                ToolOutcome::ok(format!("{model} (consulted with your conversation as context):\n{}", text.trim()))
            }
        }
        Err(err) => ToolOutcome::err(format!("Consulting {model} failed: {err:#}. Continue on your own.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_question_follows_the_forked_conversation_and_an_unfinished_tool_call_is_dropped() {
        let fork = Fork { system: "sys".into(), messages: vec![Message::user_text("fix the parser".to_string()), Message::assistant_text("calling Consult".to_string())] };
        let msgs = request_messages(&fork, "Is the lexer or the parser wrong?");
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].text(), "fix the parser");
        assert!(msgs[1].text().contains("Is the lexer or the parser wrong?") && msgs[1].text().contains("cannot run tools"));
    }
}
