//! Pictures the model sees and nobody keeps: those of the person's camera.
//!
//! A conversation is written down in many ways: the session's file and its
//! helpers' files, a sum-up, an export. So such a picture is never in it. Its
//! block has a mark in place of the pixels and says in words what it was. The
//! pixels are in the memory of this process until the camera is shut, and are
//! put in for one request, to the server the camera was opened for.

use super::{Block, Message};
use base64::Engine as _;
use std::borrow::Cow;
use std::sync::{Mutex, MutexGuard};

struct Held {
    mark: String,
    data: String,
    /// The one server it may go to.
    to: String,
}

static HELD: Mutex<Vec<Held>> = Mutex::new(Vec::new());

/// No base64 text begins like this.
const MARK: &str = "held:";

fn held() -> MutexGuard<'static, Vec<Held>> {
    HELD.lock().unwrap_or_else(|p| p.into_inner())
}

/// Keeps `bytes` in memory. What it gives stands for them in a block's data.
pub(crate) fn hold(bytes: &[u8], to: &str) -> String {
    let mark = format!("{MARK}{}", uuid::Uuid::new_v4().simple());
    held().push(Held { mark: mark.clone(), data: base64::engine::general_purpose::STANDARD.encode(bytes), to: to.to_string() });
    mark
}

/// They are gone from now on.
pub(crate) fn let_go(marks: &[String]) {
    held().retain(|one| !marks.contains(&one.mark));
}

/// `messages` with the pixels in place, as they go to the server `to`. Where
/// they are gone, or it is another server, a line says what was there.
pub(super) fn filled<'a>(messages: &'a [Message], to: &str) -> Cow<'a, [Message]> {
    let marked = |block: &Block| matches!(block, Block::Image { data, .. } if data.starts_with(MARK));
    if !messages.iter().any(|m| m.content.iter().any(marked)) {
        return Cow::Borrowed(messages);
    }
    let held = held();
    let mut out = messages.to_vec();
    for message in out.iter_mut().filter(|m| m.content.iter().any(marked)) {
        let mut kept: Vec<Block> = Vec::with_capacity(message.content.len());
        for mut block in std::mem::take(&mut message.content) {
            if let Block::Image { data, source, .. } = &mut block {
                if data.starts_with(MARK) {
                    if let Some(one) = held.iter().find(|one| one.mark == *data && one.to == to) {
                        *data = one.data.clone();
                    } else {
                        let line = format!("[{source}]");
                        // Beside a result a text would pass for the person's.
                        match kept.last_mut() {
                            Some(Block::ToolResult { content, .. }) => *content = format!("{content}\n{line}"),
                            _ => kept.push(Block::Text { text: line }),
                        }
                        continue;
                    }
                }
            }
            kept.push(block);
        }
        message.content = kept;
    }
    Cow::Owned(out)
}

/// What a server says of a request it refused, without the pictures it
/// repeats from it: errors are written down.
pub(super) fn told(text: &str) -> String {
    /// Longer than any word, path or key.
    const LONG: usize = 200;
    // Some write a slash as `\/`.
    let coded = |c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=' | '\\');
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(coded) {
        out.push_str(&rest[..at]);
        let run = &rest[at..];
        let end = run.find(|c: char| !coded(c)).unwrap_or(run.len());
        out.push_str(if end > LONG { "…" } else { &run[..end] });
        rest = &run[end..];
    }
    out + rest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_put_in_for_one_server_and_only_while_it_is_held() {
        let bytes: Vec<u8> = (0..900u32).map(|n| (n * 7 % 251) as u8).collect();
        let coded = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let mark = hold(&bytes, "http://here");
        let picture = Block::Image { media_type: "image/jpeg".into(), data: mark.clone(), source: "a camera picture, 12:03, not kept".into(), width: 640, height: 480 };
        let result = Block::ToolResult { tool_use_id: "t".into(), content: "Seen.".into(), is_error: false };
        let messages = [Message::user_blocks(vec![result, picture])];
        // What is written down has the line and not the picture.
        let written = serde_json::to_string(&messages[0]).unwrap();
        assert!(written.contains("12:03, not kept") && !written.contains(&coded[40..100]), "{written}");
        let data = |to: &str| match filled(&messages, to)[0].content.as_slice() {
            [Block::ToolResult { content, .. }, Block::Image { data, .. }] => (content.clone(), data.clone()),
            [Block::ToolResult { content, .. }] => (content.clone(), String::new()),
            other => panic!("{other:?}"),
        };
        let gone = ("Seen.\n[a camera picture, 12:03, not kept]".to_string(), String::new());
        assert_eq!(data("http://here"), ("Seen.".into(), coded.clone()));
        assert_eq!(data("http://elsewhere"), gone);
        let_go(&[mark]);
        assert_eq!(data("http://here"), gone);
        // A server that repeats what it got.
        let said = told(&format!("400: input \"data:image/jpeg;base64,{coded}\" is too large, see https://a.example/b/c"));
        assert_eq!(said, "400: input \"data:image/jpeg;base64,…\" is too large, see https://a.example/b/c");
        assert_eq!(told(&coded.replace('/', "\\/")), "…");
        assert_eq!(told("grüße 日本"), "grüße 日本");
    }
}
