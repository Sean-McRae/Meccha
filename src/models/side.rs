//! Side calls (summaries for compaction) routed so they cost the least:
//! to a configured small model on its own prefix, or, when the only model
//! is the main one, as the main request plus an appended instruction on
//! the main slot, so the server re-reads none of the history it holds.

use super::{CallOptions, Effort, Lane};
use crate::provider::{ChatRequest, Message, ToolDef};

/// Opens the instruction of a summary built on the main prefix.
pub const SUMMARY_MARKER: &str = "<meccha_summary_request>";

/// How a summary request is built.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SummaryRoute {
    /// Its own system prompt and a rendered transcript, to this model.
    Separate(String),
    /// The main system prompt, tools and history plus an instruction.
    Shared,
}

/// Choose the route. `prefix_tokens` estimates the main prefix (system,
/// tools, the history to summarize); `budget` is the summary's output.
pub fn summary_route(main: &str, small: Option<&str>, prefix_tokens: usize, budget: usize, window: usize, overflow: bool) -> SummaryRoute {
    if let Some(small) = small.map(str::trim).filter(|s| !s.is_empty() && *s != main) {
        return SummaryRoute::Separate(small.to_string());
    }
    // Shared only when the history fits with room to answer; after an
    // overflow it does not.
    if !overflow && prefix_tokens + budget + 512 <= window * 9 / 10 {
        SummaryRoute::Shared
    } else {
        SummaryRoute::Separate(main.to_string())
    }
}

/// The summary request on the main prefix: the same system prompt, tools
/// and messages the main loop sends, then the request for the summary (in
/// the last user message when the history ends with one, so roles still
/// alternate for strict servers).
pub fn shared_summary(model: &str, system: &str, tools: Vec<ToolDef>, history: &[Message], instructions: &str, max_tokens: u32) -> (ChatRequest, CallOptions) {
    let mut messages = history.to_vec();
    let ask = format!(
        "{SUMMARY_MARKER}\n{instructions}\n\nWrite the summary of the conversation above now, as your whole reply. Do not call any tools.\n</meccha_summary_request>"
    );
    match messages.last_mut() {
        Some(last) if last.role == "user" => last.content.push(crate::provider::Block::Text { text: ask }),
        _ => messages.push(Message::user_text(ask)),
    }
    (ChatRequest::new(model, system, messages, tools, max_tokens), CallOptions::lane(Lane::SideShared))
}

/// Options for a summary on its own prefix: its own slot and the side-call
/// effort (off where the profile maps it).
pub fn separate_options(side_effort: Option<Effort>) -> CallOptions {
    CallOptions { lane: Lane::Side, effort: side_effort }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_small_model_takes_summaries_else_the_main_prefix_is_reused() {
        assert_eq!(summary_route("big", Some("small"), 1_000, 4_000, 32_000, false), SummaryRoute::Separate("small".into()));
        assert_eq!(summary_route("big", Some("big"), 1_000, 4_000, 32_000, false), SummaryRoute::Shared);
        assert_eq!(summary_route("big", None, 30_000, 4_000, 32_000, false), SummaryRoute::Separate("big".into()), "no room");
        assert_eq!(summary_route("big", None, 1_000, 4_000, 32_000, true), SummaryRoute::Separate("big".into()), "after an overflow");
    }

    #[test]
    fn the_shared_summary_keeps_the_main_prefix_byte_for_byte() {
        let history = vec![Message::user_text("task"), Message::assistant_text("working")];
        let (req, opts) = shared_summary("m", "SYSTEM", vec![], &history, "rules", 2048);
        assert_eq!(opts.lane, Lane::SideShared);
        assert_eq!(req.system, "SYSTEM");
        assert_eq!(serde_json::to_string(&req.messages[..2]).unwrap(), serde_json::to_string(&history).unwrap());
        assert!(serde_json::to_string(&req.messages[2]).unwrap().contains(SUMMARY_MARKER));
        // Ending on a user message: the request joins it.
        let (req, _) = shared_summary("m", "SYSTEM", vec![], &history[..1], "rules", 2048);
        assert_eq!(req.messages.len(), 1);
        assert_eq!(req.messages[0].content.len(), 2);
    }
}
