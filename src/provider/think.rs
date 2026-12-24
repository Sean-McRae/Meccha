//! Reasoning written inline in the content (`<think>…</think>`, Harmony's
//! analysis channel) by servers without a reasoning parser. While it
//! streams it is shown as thinking; once complete it is stored as a
//! Thinking block that keeps the exact raw bytes (opener, reasoning,
//! closer and the whitespace after it), so the reply is replayed
//! byte-for-byte and the server's prompt cache still matches.

use super::{Block, Delta};
use serde_json::Value;

/// The `field` of a Thinking block that came inline in the content.
pub const INLINE_FIELD: &str = "content";

/// Splits streamed text into thinking and text for display.
pub struct InlineThink {
    tags: Vec<(String, String)>,
    state: State,
    pending: String,
}

enum State {
    /// Nothing decided yet: the reply may open with a tag.
    Start,
    Inside(String),
    /// After the closer: leading whitespace is not shown.
    After,
    Plain,
}

impl InlineThink {
    pub fn new(tags: &[(String, String)]) -> InlineThink {
        let tags = tags.iter().filter(|(o, c)| !o.is_empty() && !c.is_empty()).cloned().collect();
        InlineThink { tags, state: State::Start, pending: String::new() }
    }

    pub fn reset(&mut self) {
        self.state = State::Start;
        self.pending.clear();
    }

    /// Feed a text delta; returns what to show, in order.
    pub fn push(&mut self, text: &str) -> Vec<Delta> {
        let mut out = Vec::new();
        if self.tags.is_empty() {
            if !text.is_empty() {
                out.push(Delta::Text(text.to_string()));
            }
            return out;
        }
        self.pending.push_str(text);
        loop {
            match &self.state {
                State::Start => {
                    let lead = self.pending.trim_start();
                    if lead.is_empty() {
                        return out;
                    }
                    if let Some((open, close)) = self.tags.iter().find(|(o, _)| lead.starts_with(o.as_str())) {
                        let skip = self.pending.len() - lead.len() + open.len();
                        self.pending.drain(..skip);
                        self.state = State::Inside(close.clone());
                        continue;
                    }
                    if self.tags.iter().any(|(o, _)| o.starts_with(lead)) {
                        return out;
                    }
                    self.state = State::Plain;
                }
                State::Inside(close) => {
                    if let Some(at) = self.pending.find(close.as_str()) {
                        let thinking: String = self.pending.drain(..at).collect();
                        let close_len = close.len();
                        self.pending.drain(..close_len);
                        if !thinking.is_empty() {
                            out.push(Delta::Thinking(thinking));
                        }
                        self.state = State::After;
                        continue;
                    }
                    // Hold back what may be the start of the closer.
                    let keep = (1..close.len().min(self.pending.len() + 1))
                        .rev()
                        .find(|n| self.pending.is_char_boundary(self.pending.len() - n) && close.starts_with(&self.pending[self.pending.len() - n..]))
                        .unwrap_or(0);
                    let cut = self.pending.len() - keep;
                    if cut > 0 {
                        out.push(Delta::Thinking(self.pending.drain(..cut).collect()));
                    }
                    return out;
                }
                State::After => {
                    let lead = self.pending.trim_start();
                    if lead.is_empty() {
                        self.pending.clear();
                        return out;
                    }
                    let lead = lead.to_string();
                    self.pending.clear();
                    self.state = State::Plain;
                    out.push(Delta::Text(lead));
                    return out;
                }
                State::Plain => {
                    if !self.pending.is_empty() {
                        out.push(Delta::Text(std::mem::take(&mut self.pending)));
                    }
                    return out;
                }
            }
        }
    }

    /// End of the reply: what is still held.
    pub fn finish(&mut self) -> Vec<Delta> {
        let rest = std::mem::take(&mut self.pending);
        let out = match self.state {
            State::Inside(_) if !rest.is_empty() => vec![Delta::Thinking(rest)],
            State::Start | State::Plain if !rest.is_empty() => vec![Delta::Text(rest)],
            _ => Vec::new(),
        };
        self.reset();
        out
    }
}

/// Split inline reasoning off the first text block of a finished reply.
/// The Thinking block's `raw` holds the exact bytes up to where the answer
/// starts, so `raw + text` is what the server produced.
pub fn split_inline(content: Vec<Block>, tags: &[(String, String)]) -> Vec<Block> {
    let Some(first) = content.iter().position(|b| matches!(b, Block::Text { .. })) else { return content };
    let Block::Text { text } = &content[first] else { return content };
    let lead_ws = text.len() - text.trim_start().len();
    let lead = &text[lead_ws..];
    let Some((open, close)) = tags.iter().find(|(o, c)| !o.is_empty() && !c.is_empty() && lead.starts_with(o.as_str())) else {
        return content;
    };
    let body_start = lead_ws + open.len();
    let (thinking, raw_end) = match text[body_start..].find(close.as_str()) {
        Some(at) => {
            let close_end = body_start + at + close.len();
            let after = &text[close_end..];
            let ws = after.len() - after.trim_start().len();
            (text[body_start..body_start + at].to_string(), close_end + ws)
        }
        // Cut off while still reasoning: all of it is reasoning.
        None => (text[body_start..].to_string(), text.len()),
    };
    let raw = text[..raw_end].to_string();
    let rest = text[raw_end..].to_string();
    let mut out = Vec::with_capacity(content.len() + 1);
    for (index, block) in content.into_iter().enumerate() {
        if index == first {
            out.push(Block::Thinking { thinking: thinking.clone(), signature: None, field: Some(INLINE_FIELD.to_string()), raw: Some(Value::String(raw.clone())) });
            if !rest.is_empty() {
                out.push(Block::Text { text: rest.clone() });
            }
        } else {
            out.push(block);
        }
    }
    out
}

/// The exact content bytes of an assistant message: inline reasoning's raw
/// text followed by the text blocks (joined as they always were).
pub fn replay_content(blocks: &[Block]) -> String {
    let mut inline = String::new();
    let mut text = String::new();
    for block in blocks {
        match block {
            Block::Thinking { field: Some(field), raw: Some(Value::String(raw)), .. } if field == INLINE_FIELD => inline.push_str(raw),
            Block::Text { text: t } => {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(t);
            }
            _ => {}
        }
    }
    inline + &text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags() -> Vec<(String, String)> {
        vec![("<think>".into(), "</think>".into()), ("<|channel|>analysis<|message|>".into(), "<|end|>".into())]
    }

    fn shown(deltas: &[&str]) -> (String, String) {
        let mut split = InlineThink::new(&tags());
        let mut thinking = String::new();
        let mut text = String::new();
        let mut all: Vec<Delta> = deltas.iter().flat_map(|d| split.push(d)).collect();
        all.extend(split.finish());
        for d in all {
            match d {
                Delta::Thinking(t) => thinking.push_str(&t),
                Delta::Text(t) => text.push_str(&t),
                _ => {}
            }
        }
        (thinking, text)
    }

    #[test]
    fn streamed_tags_split_across_deltas_show_as_thinking() {
        assert_eq!(shown(&["<thi", "nk>\nplan it", " out\n</th", "ink>\n\nThe answer."]), ("\nplan it out\n".into(), "The answer.".into()));
        assert_eq!(shown(&["Just text <think> later"]), ("".into(), "Just text <think> later".into()));
        assert_eq!(shown(&["  ", "<", "b>bold</b>"]), ("".into(), "  <b>bold</b>".into()));
        assert_eq!(shown(&["<|channel|>analysis<|message|>hmm<|end|>", "ok"]), ("hmm".into(), "ok".into()));
        assert_eq!(shown(&["<think>cut off mid-thought"]), ("cut off mid-thought".into(), "".into()));
    }

    #[test]
    fn stored_inline_reasoning_replays_byte_for_byte() {
        for raw in ["<think>\nplan\n</think>\n\nDone.", "\n<think>x</think>Done.  \n", "<think>only thinking</think>\n", "<think>cut"] {
            let blocks = split_inline(vec![Block::Text { text: raw.into() }], &tags());
            assert!(matches!(&blocks[0], Block::Thinking { field: Some(f), .. } if f == INLINE_FIELD), "{raw}");
            assert_eq!(replay_content(&blocks), raw, "{raw}");
        }
        let blocks = split_inline(vec![Block::Text { text: "<think>\nplan\n</think>\n\nDone.".into() }], &tags());
        assert!(matches!(&blocks[0], Block::Thinking { thinking, .. } if thinking == "\nplan\n"));
        assert!(matches!(&blocks[1], Block::Text { text } if text == "Done."));
        let plain = vec![Block::Text { text: "no tags".into() }];
        assert_eq!(replay_content(&split_inline(plain, &tags())), "no tags");
    }
}
