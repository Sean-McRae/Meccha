//! What the model has been told about the live state (date, mission, todos,
//! tasks) and when. A server reuses its work on a prompt only up to the first
//! changed byte, so nothing it has read is ever rewritten: the state goes out
//! with the newest message when it changed, as a `<turn_context>` block, and
//! that block stays where it is. The first says everything; later ones name
//! only what changed. The transcript does not hold these blocks (they are not
//! part of the conversation); they join it when a request is built.

use crate::provider::{Block, Message, TURN_CONTEXT_CLOSE, TURN_CONTEXT_OPEN};

const FULL: &str = "Live harness state (not written by the user). It holds until a later block like this one says otherwise.";
const CHANGED: &str = "Changed since the last such block; everything else still holds.";

/// Running counts (commands run, minutes used) that move on almost every
/// step: they go along with the next real change, or after this many messages.
const COUNTS: &[&str] = &["Measured by Meccha", "Charter v"];
const COUNTS_AFTER: usize = 20;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Told {
    /// Index of the message it went out with.
    at: usize,
    /// The whole state then.
    state: String,
    block: String,
    /// That message as a number, where this is kept with the session: it
    /// is never put to another.
    #[serde(default)]
    with: u64,
}

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct LiveState {
    told: Vec<Told>,
}

fn mark(message: &Message) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    serde_json::to_string(message).unwrap_or_default().hash(&mut hasher);
    hasher.finish()
}

/// How long ago the request came, in steps coarse enough that it is news only
/// now and then. Nothing for the first two minutes. A fact and nothing more:
/// told that somebody is waiting, or that a time is "over", a model stops
/// early and leaves the work half done.
pub fn time_spent(spent: std::time::Duration) -> Option<String> {
    let minutes = spent.as_secs() / 60;
    let step = [2, 5, 10, 15, 20, 30, 45, 60].into_iter().rev().find(|s| minutes >= *s)?;
    let step = if minutes >= 60 { minutes / 30 * 30 } else { step };
    Some(format!("Since the request came: {step} minutes or more"))
}

/// Whether a model that was told `old` knows `new`: running counts wait.
pub fn says_same(old: &str, new: &str) -> bool {
    changes(old, new, false).is_none()
}

/// The state as one block that says everything.
pub fn whole(state: &str) -> String {
    wrap(FULL, state)
}

fn wrap(head: &str, body: &str) -> String {
    format!("{TURN_CONTEXT_OPEN}\n{head}\n{}\n{TURN_CONTEXT_CLOSE}", body.trim())
}

impl LiveState {
    /// To be kept with the session (see [`Self::restored`]).
    pub fn marked(&self, messages: &[Message]) -> LiveState {
        LiveState { told: self.told.iter().map(|t| Told { with: messages.get(t.at).map_or(0, mark), ..t.clone() }).collect() }
    }

    /// What an earlier run of this session told, as far as `messages` still
    /// are what it went out with.
    pub fn restored(mut self, messages: &[Message]) -> LiveState {
        let there = self.told.iter().take_while(|t| messages.get(t.at).is_some_and(|m| mark(m) == t.with)).count();
        self.told.truncate(there);
        self
    }

    /// How often something was told, and with which message last.
    pub fn count_and_last(&self) -> (usize, usize) {
        (self.told.len(), self.told.last().map_or(0, |t| t.at))
    }

    /// The history was rewritten, so the server reads it again anyway: say
    /// everything afresh with the next request.
    pub fn forget(&mut self) {
        self.told.clear();
    }

    /// Only the first `count` messages are left.
    pub fn keep_first(&mut self, count: usize) {
        self.told.retain(|t| t.at < count);
    }

    /// The model is told `state` with the newest message, if it is news.
    pub fn tell(&mut self, messages: &[Message], state: &str) {
        self.keep_first(messages.len());
        if let Some(block) = self.news(messages, state) {
            self.told.push(Told { at: messages.len() - 1, state: state.to_string(), block, with: 0 });
        }
    }

    /// What the newest message would have to say so that the model knows
    /// `state`; `None` when it does already.
    fn news(&self, messages: &[Message], state: &str) -> Option<String> {
        if messages.last().is_none_or(|m| m.role != "user") {
            return None;
        }
        let Some(last) = self.told.iter().rfind(|t| t.at < messages.len()) else {
            return Some(whole(state));
        };
        let changed = changes(&last.state, state, messages.len() - 1 - last.at >= COUNTS_AFTER)?;
        let all = whole(state);
        let block = wrap(CHANGED, &changed);
        Some(if block.len() * 2 > all.len() { all } else { block })
    }

    /// The start of `history` that `messages` is, as the model gets it: with
    /// every block it was told in its place, and the news in `state` last.
    pub fn send(&self, messages: &[Message], state: &str) -> Vec<Message> {
        let mut out = self.replay(messages);
        if let (Some(news), Some(last)) = (self.news(messages, state), out.last_mut()) {
            last.content.push(Block::Text { text: news });
        }
        out
    }

    /// `messages` as they were sent, with nothing new said.
    pub fn replay(&self, messages: &[Message]) -> Vec<Message> {
        let mut out = messages.to_vec();
        for told in &self.told {
            if let Some(message) = out.get_mut(told.at).filter(|m| m.role == "user") {
                message.content.push(Block::Text { text: told.block.clone() });
            }
        }
        out
    }

    /// Characters the next request spends on the state.
    pub fn chars(&self, messages: &[Message], state: &str) -> usize {
        let told: usize = self.told.iter().filter(|t| t.at < messages.len()).map(|t| t.block.len()).sum();
        told + self.news(messages, state).map_or(0, |block| block.len())
    }
}

/// A line with the list items under it.
fn sections(state: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in state.lines().filter(|line| !line.trim().is_empty()) {
        match out.last_mut() {
            Some(section) if line.starts_with(['-', ' ']) => {
                section.push('\n');
                section.push_str(line);
            }
            _ => out.push(line.to_string()),
        }
    }
    out
}

/// What a section is about: its first line up to the part that varies.
fn subject(section: &str) -> &str {
    let line = section.lines().next().unwrap_or("");
    line.split([':', '(', '·']).next().unwrap_or(line).trim()
}

/// The sections of `new` that `old` did not have, whole, and the subjects it
/// no longer has. `None` when nothing moved but running counts that need not
/// be said yet (`counts`).
fn changes(old: &str, new: &str, counts: bool) -> Option<String> {
    let (old, new) = (sections(old), sections(new));
    let fresh: Vec<&String> = new.iter().filter(|s| !old.contains(s)).collect();
    let gone: Vec<&str> = old
        .iter()
        .filter(|s| !new.contains(s))
        .map(|s| subject(s))
        .filter(|subj| !fresh.iter().any(|s| subject(s) == *subj))
        .collect();
    let only_counts = fresh.iter().all(|s| {
        COUNTS.iter().any(|count| s.starts_with(count)) && old.iter().any(|before| subject(before) == subject(s))
    });
    if gone.is_empty() && (fresh.is_empty() || only_counts && !counts) {
        return None;
    }
    let mut lines: Vec<String> = fresh.into_iter().cloned().collect();
    lines.extend(gone.iter().map(|subj| format!("No longer there: {subj}")));
    Some(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(text: &str) -> Message {
        Message::user_text(text)
    }

    #[test]
    fn the_time_spent_is_told_in_coarse_steps() {
        let at = |m: u64| time_spent(std::time::Duration::from_secs(m * 60 + 59));
        let said = |m: u64| Some(format!("Since the request came: {m} minutes or more"));
        assert_eq!(at(1), None);
        assert_eq!((at(4), at(5), at(9)), (said(2), said(5), said(5)));
        assert_eq!((at(59), at(100)), (said(45), said(90)));
    }

    #[test]
    fn only_what_changed_is_said_and_running_counts_wait() {
        let old = "Current date: 2026-01-01\nStatus: active (1 / 3)\nMeasured by Meccha: 3 commands\nNext steps:\n- a\n- b\nBlockers:\n- no key\nMission rules:\n- keep going";
        assert_eq!(changes(old, old, true), None);
        let counted = old.replace("3 commands", "4 commands");
        assert_eq!(changes(old, &counted, false), None);
        assert_eq!(changes(old, &counted, true).unwrap(), "Measured by Meccha: 4 commands");
        let new = old.replace("3 commands", "9 commands").replace("- a\n", "").replace("Blockers:\n- no key\n", "");
        let said = changes(old, &new, false).unwrap();
        assert_eq!(said, "Measured by Meccha: 9 commands\nNext steps:\n- b\nNo longer there: Blockers");
    }

    #[test]
    fn what_was_said_stays_and_is_said_once() {
        let rules = format!("Mission rules:\n- {}", "keep going ".repeat(40));
        let state = |todo: &str| format!("Current date: 2026-01-01\n# Ledger\n- [open] {todo}\n{rules}");
        let mut live = LiveState::default();
        let mut history = vec![user("go")];
        live.tell(&history, &state("one"));
        let first = live.send(&history, &state("one"));
        assert_eq!(first[0].content.len(), 2, "said once, although it is asked twice");
        history.push(Message::assistant_text("ok"));
        history.push(user("more"));
        live.tell(&history, &state("one"));
        let second = live.send(&history, &state("one"));
        assert_eq!(second[2].content.len(), 1, "no news");
        history.push(Message::assistant_text("ok"));
        history.push(user("again"));
        live.tell(&history, &state("two"));
        let third = live.send(&history, &state("two"));
        let json = |m: &[Message]| serde_json::to_string(m).unwrap();
        assert_eq!(json(&third[..1]), json(&first));
        assert_eq!(json(&third[..3]), json(&second));
        let news = third[4].text();
        assert!(news.contains("[open] two") && !news.contains("keep going"), "{news}");
        // History cut back: what was said after the cut is news again.
        history.truncate(3);
        live.keep_first(3);
        assert_eq!(live.send(&history, &state("one"))[2].content.len(), 1);
        assert_eq!(live.send(&history, &state("two"))[2].content.len(), 2);
        live.forget();
        assert!(live.send(&history, &state("two"))[2].text().contains("keep going"));
    }
}
