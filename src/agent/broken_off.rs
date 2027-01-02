//! What the person writes while the model thinks or writes reaches it at
//! once: the reply ends there, and the model goes on with their words behind
//! an unchanged beginning. It judges what they mean for the work; nothing
//! here reads them.
//!
//! A reply is dear, above all where one graphics card writes it, so what
//! there is of it is handed back: the text stays in the conversation as the
//! person saw it, the calls that ran stay with their results, and the thought
//! and what was written of a call come back as text. Reading that in again
//! takes a small part of the time it took to write. A thought is lost only
//! where the server does not show it.
//!
//! A server with one place for a prompt reads on to the first word before the
//! reply is broken off: what it has read by then it need not read again, and
//! nothing would be won by asking sooner.

use super::*;

/// Why a reply ends before its end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Why {
    /// The person wrote to this agent.
    TheyWrote,
    /// They said something to the main one, which needed the model.
    MadeWay,
    /// Somebody it works with wrote what its thought was begun without.
    WordCame,
    /// It said the same again and again ([`crate::circles`]); in an answer
    /// that may be `meant`. `again`: it was to choose a step after that, and
    /// thought on.
    Circles { meant: bool, again: bool },
}

/// From here on a value of a call is laid in a file, not said again.
const LONG_VALUE: usize = 1_500;

/// What has come of a reply that no message of the conversation holds yet.
#[derive(Default)]
pub(super) struct Unsaid {
    thought: String,
    /// The call that is being written, as far as it is.
    name: String,
    args: String,
    /// Calls that are whole, and how much had been thought by then.
    calls: Vec<(Block, usize)>,
}

impl Unsaid {
    pub fn hears(&mut self, delta: &Delta) {
        match delta {
            Delta::Thinking(text) => self.thought.push_str(text),
            Delta::Arguments(name, piece) => {
                if !name.is_empty() && *name != self.name {
                    self.name.clone_from(name);
                }
                self.args.push_str(piece);
            }
            Delta::Call(so_far) => {
                (self.name, self.args) = Default::default();
                if let Some(call) = so_far.last() {
                    self.calls.push((call.clone(), self.thought.len()));
                }
            }
            _ => {}
        }
    }
}

/// The strings in what there is of a JSON text: where each begins behind its
/// quote and where it ends; the last may still be open.
fn strings(raw: &str) -> Vec<(usize, usize)> {
    let (mut found, mut open, mut escaped) = (Vec::new(), None, false);
    for (at, byte) in raw.bytes().enumerate() {
        match (open, byte) {
            (Some(_), _) if escaped => escaped = false,
            (Some(_), b'\\') => escaped = true,
            (Some(from), b'"') => {
                found.push((from, at));
                open = None;
            }
            (None, b'"') => open = Some(at + 1),
            _ => {}
        }
    }
    found.extend(open.map(|from| (from, raw.len())));
    found
}

/// A string of a JSON text, as far as it is whole letters.
fn unquoted(raw: &str) -> String {
    // The longest thing cut in the middle is a letter written as two escapes.
    let ends = raw.char_indices().rev().map(|(at, _)| at).take(12);
    std::iter::once(raw.len()).chain(ends).find_map(|end| serde_json::from_str(&format!("\"{}\"", &raw[..end])).ok()).unwrap_or_else(|| raw.to_string())
}

/// The text a call carries that is too long to be said again, with what
/// stands around it in the call; and what the file is called that it is for.
fn carried(raw: &str) -> Option<(String, String, Option<String>)> {
    let strings = strings(raw);
    let (from, to) = *strings.iter().max_by_key(|(from, to)| to - from).filter(|(from, to)| to - from >= LONG_VALUE)?;
    let named = strings.windows(2).find(|two| matches!(&raw[two[0].0..two[0].1], "file_path" | "path" | "notebook_path"));
    let named = named.map(|two| unquoted(&raw[two[1].0..two[1].1])).and_then(|path| path.rsplit(['/', '\\']).next().map(str::to_string));
    Some((unquoted(&raw[from..to]), format!("{}…{}", &raw[..from], &raw[to..]), named))
}

impl Agent {
    /// Until the person wrote something that is to end the reply being
    /// written now. A `check` of what they have already goes at once.
    pub(super) async fn words_come(&self, standing: &Standing, check: bool) {
        loop {
            written_to(&self.session_id, self.depth == 0, || self.message_waits()).await;
            if check || self.runtime.provider.at_once(&self.model) {
                return;
            }
            standing.begins().await;
            // They may have taken it back by now.
            if self.message_waits() {
                return;
            }
        }
    }

    /// The long text a call carries is kept in a file, to be used without
    /// being written again: the call around it, and where it is.
    fn kept_text(&self, raw: &str) -> Option<(String, String)> {
        let (text, around, file) = carried(raw)?;
        let dir = self.session_dir.join("not-begun").join(uuid::Uuid::new_v4().simple().to_string());
        let safe: String = file.iter().flat_map(|f| f.chars()).filter(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ')).collect();
        let safe = safe.trim_end_matches(&['.', ' '][..]);
        let path = dir.join(if safe.is_empty() { "text.txt" } else { safe });
        std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&path, &text)).ok()?;
        let where_ = format!(
            "Its long text ({} lines, {} characters) is kept in {}. What of it is still right you take from there instead of writing it again: copy the file to its place and go on from its end.",
            text.lines().count(),
            text.chars().count(),
            path.display()
        );
        Some((around, where_))
    }

    /// A call that was not begun, as the model is told of it.
    fn as_far_as_written(&self, name: &str, raw: &str) -> String {
        match self.kept_text(raw) {
            Some((around, kept)) => format!("{name} {around}\n{kept}"),
            None => format!("{name} {raw}"),
        }
    }

    /// The result of a whole call that the person's words came before.
    pub(super) fn held_back(&self, name: &str, input: &Value) -> String {
        let said = self.not_run(HELD_BACK, name, input);
        match self.kept_text(&input.to_string()) {
            Some((_, kept)) => format!("{said} {kept}"),
            None => said,
        }
    }

    /// The line broke before the reply came to more than a thought and the
    /// beginning of a text.
    pub(super) fn goes_on_from_thought(&mut self, tx: &Option<UnboundedSender<AgentEvent>>, reply: &crate::provider::LlmResponse) {
        self.emit_tx(tx, AgentEvent::Notice("Connection lost mid-reply · going on from what had arrived".to_string()));
        self.streamed_reply.lock().unwrap().clear();
        let text = reply.text();
        let mut said = "";
        if !text.trim().is_empty() {
            let message = Message::assistant_text(text.trim_end().to_string());
            self.messages.push(message.clone());
            self.persist_message(&message);
            self.emit_tx(tx, AgentEvent::AssistantMessage(message));
            said = "Your text stands above up to its last word.\n";
        }
        let thought = reply.thought();
        self.push_harness_message(
            tx,
            format!("{BROKEN_OFF_OPEN}\nThe connection broke during your last reply; nothing was done by it.\n{said}What you had thought by then:\n<thought>\n{}\n</thought>\nGo on from there: what it settles need not be thought again.\n</reply_broken_off>", thought.trim()),
        );
    }

    /// The reply ends here. `ahead` has come to rest. Whether anything had
    /// come of it, and whether anything of it was done.
    pub(super) fn break_off(&mut self, tx: &Option<UnboundedSender<AgentEvent>>, ahead: Option<ahead::Ahead>, mut unsaid: Unsaid, held: &str, why: Why) -> (bool, bool) {
        let begun: Vec<String> = self.begun.lock().unwrap().iter().filter_map(|b| if let Block::ToolUse { id, .. } = b { Some(id.clone()) } else { None }).collect();
        let before: usize = self.begun.lock().unwrap().iter().map(|b| if let Block::Text { text } = b { text.len() } else { 0 }).sum();
        let mut streamed = std::mem::take(&mut *self.streamed_reply.lock().unwrap());
        let circles = matches!(why, Why::Circles { .. });
        if circles {
            crate::circles::once(&mut streamed, false);
            crate::circles::once(&mut unsaid.thought, true);
        }
        let theirs = why == Why::TheyWrote;
        if why == Why::MadeWay {
            swarm::order::note_broken_off(streamed.len() + unsaid.thought.len() + unsaid.args.len().max(held.len()));
        }
        let ran = self.keep_begun(tx, ahead, if circles || why == Why::WordCame { "Not finished: your reply ended here. Some of it may have happened by then, and that stands: look before you do it again." } else { "Not finished: the person wrote to you while this call ran. Some of it may have happened by then, and that stands: look before you do it again." });
        // Behind the calls that ran there is seldom more than a word.
        let text = if ran { streamed.get(before..).unwrap_or("") } else { streamed.as_str() };
        let shown = !text.trim().is_empty();
        if shown {
            let message = Message::assistant_text(text.trim_end().to_string());
            self.messages.push(message.clone());
            self.persist_message(&message);
            self.emit_tx(tx, AgentEvent::AssistantMessage(message));
        }
        let is_begun = |call: &Block| matches!(call, Block::ToolUse { id, .. } if begun.contains(id));
        let known = unsaid.calls.iter().filter(|(call, _)| is_begun(call)).map(|(_, at)| *at).max().unwrap_or(0);
        let mut said = String::new();
        if shown {
            said.push_str(if theirs { "The person has your text up to its last word above.\n" } else { "Your text stands above up to its last word.\n" });
        }
        let thought = unsaid.thought.get(known..).unwrap_or("").trim();
        if !thought.is_empty() {
            said.push_str(&format!("What you had thought by then:\n<thought>\n{thought}\n</thought>\n"));
        }
        let mut calls: Vec<String> = Vec::new();
        for (call, _) in unsaid.calls.iter().filter(|(call, _)| !is_begun(call)) {
            if let Block::ToolUse { name, input, .. } = call {
                calls.push(self.not_run(&self.as_far_as_written(name, &input.to_string()), name, input));
            }
        }
        if !unsaid.args.trim().is_empty() {
            calls.push(self.as_far_as_written(&unsaid.name, &unsaid.args));
        } else if !held.trim().is_empty() {
            calls.push(held.to_string());
        }
        if !calls.is_empty() {
            said.push_str(&format!("Written, but not begun; nothing was changed by it:\n{}\n", calls.join("\n")));
        }
        if said.is_empty() && !ran {
            return (false, false);
        }
        if let Why::Circles { meant, again } = why {
            let what = match (meant, again) {
                (true, _) => "Your reply had begun to say the same again and again, so it ends here.",
                (_, false) => "Your thought had begun to say the same again and again, so it ends here.",
                (_, true) => "That was thought once more and no step, so it ends here too.",
            };
            let on = if meant {
                "Leave that line of thought. What is settled by now is settled; take the next step: do something and let its result decide, or say in a few words what you have and what is open. If the same many times is what was asked for, write all of it: it is not ended again."
            } else {
                "Leave that line of thought. What is settled by now is settled, and what would not come to mind there does not come by more thought. Your next reply is a step, after a few lines of thought at most: look it up, run it, try it, or write down what you have. Its result decides."
            };
            self.push_harness_message(tx, format!("{BROKEN_OFF_OPEN}\n{what}\n{said}{on}\n</reply_broken_off>"));
            return (true, ran);
        }
        if why == Why::WordCame {
            self.push_harness_message(
                tx,
                format!("{BROKEN_OFF_OPEN}\nSomebody you work with wrote to you while you were thinking, and the thought was begun without it, so it ends here. What they wrote follows.\n{said}Go on from here with both: what still holds of the above need not be thought again.\n</reply_broken_off>"),
            );
            return (true, ran);
        }
        if !theirs {
            self.push_harness_message(
                tx,
                format!("{BROKEN_OFF_OPEN}\nThe model was needed for a moment for something the person said to the main agent, so your reply ends here. Your task is the same.\n{said}Go on from here: take over what is written above, and do nothing a second time.\n</reply_broken_off>"),
            );
            return (true, ran);
        }
        self.push_harness_message(
            tx,
            format!(
                "{BROKEN_OFF_OPEN}\nThe person wrote to you while you were replying, so that reply ends here. Their words follow; if none do, they took them back.\n{said}Settle what their words mean: another plan, something to answer in a line, or stop. Then go on from here with what still fits. What was done stays done: do none of it a second time.\n</reply_broken_off>"
            ),
        );
        (true, ran)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_there_is_of_a_call_is_read_wherever_it_ends() {
        let text = format!("{}ä \"q\" \\ \u{1F600} end", "a line\n".repeat(400));
        let whole = json!({"file_path": "C:\\work\\page one.html", "content": text}).to_string();
        let escaped = whole.replace('\u{1F600}', "\\ud83d\\ude00");
        for raw in [&whole, &escaped] {
            let mut last = 0;
            for end in (0..=raw.len()).filter(|end| raw.is_char_boundary(*end)) {
                let Some((kept, around, file)) = carried(&raw[..end]) else {
                    assert!(end < 1_700, "{end} of {}", raw.len());
                    continue;
                };
                assert!(text.starts_with(&kept) && kept.len() >= last, "{end}: {}", &kept[kept.len().saturating_sub(20)..]);
                assert!(around.len() < 100 && file.as_deref() == Some("page one.html"), "{around} {file:?}");
                last = kept.len();
            }
            assert_eq!(last, text.len());
        }
        assert!(carried(r#"{"command": "ls"}"#).is_none() && carried("").is_none());
    }

    #[test]
    fn a_whole_call_ends_what_was_written_of_it() {
        let mut unsaid = Unsaid::default();
        unsaid.hears(&Delta::Thinking("one".into()));
        unsaid.hears(&Delta::Arguments("Write".into(), "{\"file_path\"".into()));
        unsaid.hears(&Delta::Arguments("Write".into(), ": 1}".into()));
        assert_eq!((unsaid.name.as_str(), unsaid.args.as_str()), ("Write", "{\"file_path\": 1}"));
        unsaid.hears(&Delta::Call(vec![Block::ToolUse { id: "a".into(), name: "Write".into(), input: json!({"file_path": 1}) }]));
        assert!(unsaid.args.is_empty() && unsaid.calls.len() == 1 && unsaid.calls[0].1 == 3);
    }
}
