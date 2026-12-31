//! A helper's own session for whoever looks at it: `watch`, `tell` and
//! `helper` in docs/LIVE.md. First all that was said, from its log, then each
//! event as it comes, in the shapes the session's own events have.

use super::{emit, lock};
use crate::agent::AgentEvent;
use crate::render::{stream_json, Answered};
use crate::sessions::whole::{mark, so_far, whole, Said};
use crate::tools::SubagentRecord;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

/// What a helper of this process is at.
#[derive(Default)]
struct At {
    /// The last message that passed here.
    last: Option<u64>,
    /// The reply it writes, as far as it is, in pieces: thought or text.
    writing: Vec<(bool, String)>,
    answered: Answered,
    /// Somebody looks at it: 0 is nobody, each look has its own number.
    look: u64,
    looks: u64,
    /// What passes while its log is read, a message with its mark.
    kept: Option<Vec<Passed>>,
    /// Messages the log had before their events came: all up to the last of
    /// them was in it.
    ahead: Vec<u64>,
}

type Passed = (Option<u64>, Value);

static AT: Mutex<Option<HashMap<String, At>>> = Mutex::new(None);

impl At {
    fn writes(&mut self, thinks: bool, text: &str) {
        match self.writing.last_mut() {
            Some((same, all)) if *same == thinks => all.push_str(text),
            _ => self.writing.push((thinks, text.to_string())),
        }
    }

    /// Whether what passes was not in the log that was read.
    fn is_news(&mut self, message: Option<u64>) -> bool {
        if self.ahead.is_empty() {
            return true;
        }
        let Some(message) = message else { return false };
        match self.ahead.iter().position(|mark| *mark == message) {
            Some(at) => {
                self.ahead.drain(..=at);
                false
            }
            None => {
                self.ahead.clear();
                true
            }
        }
    }
}

/// An event of the helper `id`, on its way to the one who sent it.
pub(crate) fn passes(id: &str, event: &AgentEvent) {
    let mut all = lock(&AT);
    let at = all.get_or_insert_with(HashMap::new).entry(id.to_string()).or_default();
    let message = match event {
        AgentEvent::AssistantMessage(message) | AgentEvent::UserMessage(message) => Some(mark(message)),
        _ => None,
    };
    match event {
        AgentEvent::ThinkingDelta(text) => at.writes(true, text),
        AgentEvent::TextDelta(text) => at.writes(false, text),
        AgentEvent::AssistantMessage(_) | AgentEvent::Retrying { discarded_partial: true, .. } => at.writing.clear(),
        _ => {}
    }
    if message.is_some() {
        at.last = message;
    }
    if at.look == 0 {
        return;
    }
    let Some(line) = line(id, event, &mut at.answered) else { return };
    if let Some(kept) = &mut at.kept {
        kept.push((message, line));
    } else if at.is_news(message) {
        tell_event(id, line);
    }
}

fn tell_event(id: &str, event: Value) {
    emit(json!({"type": "helper", "agent_id": id, "event": event}));
}

/// The event as the session would write its own.
fn line(id: &str, event: &AgentEvent, answered: &mut Answered) -> Option<Value> {
    if let AgentEvent::ToolProgress { call, tail } = event {
        return Some(super::events::progress(call, tail));
    }
    let mut line = stream_json(event, id, answered)?;
    if let AgentEvent::UserMessage(message) = event {
        let said = Said::Message { message: message.clone(), at: Some(chrono::Utc::now().to_rfc3339()) }.to_json();
        if let Some(message) = line.get_mut("message").and_then(Value::as_object_mut) {
            for key in ["said", "steer", "at"] {
                if let Some(value) = said.get(key) {
                    message.insert(key.to_string(), value.clone());
                }
            }
        }
    }
    if let Some(message) = line.get_mut("message") {
        without_pictures(message);
    }
    Some(line)
}

/// Pictures are most of a session's size, and a window shows its own.
fn without_pictures(message: &mut Value) {
    if let Some(content) = message.get_mut("content").and_then(Value::as_array_mut) {
        content.retain(|block| block["type"] != "image");
    }
}

/// What the kept events and the log have in common: how many of the events it
/// had, and which of its messages still come as events. `last` had passed
/// before.
fn common(last: Option<u64>, log: &[u64], kept: &[Passed]) -> (usize, Vec<u64>) {
    let from = match last {
        None => 0,
        Some(last) => log.iter().rposition(|mark| *mark == last).map_or(log.len(), |at| at + 1),
    };
    let mut ahead = &log[from..];
    let mut had = 0;
    for (index, (message, _)) in kept.iter().enumerate() {
        let Some(message) = message else { continue };
        let Some(at) = ahead.iter().position(|mark| mark == message) else {
            // Said after the log was read.
            ahead = &[];
            break;
        };
        ahead = &ahead[at + 1..];
        had = index + 1;
    }
    (if ahead.is_empty() { had } else { kept.len() }, ahead.to_vec())
}

/// Begin to tell all of the helper `id`, or end it.
pub(super) fn watch(id: &str, on: bool) {
    let id = id.to_string();
    let (look, last, writing) = {
        let mut all = lock(&AT);
        let at = all.get_or_insert_with(HashMap::new).entry(id.clone()).or_default();
        at.looks += 1;
        at.look = if on { at.looks } else { 0 };
        at.kept = on.then(Vec::new);
        at.ahead.clear();
        (at.look, at.last, at.writing.clone())
    };
    if !on {
        return;
    }
    // The log of a long session takes a moment to read.
    std::thread::spawn(move || {
        let found = super::state::helper_record(&id).map(|record| (record.status == "running", session(&record)));
        let mut all = lock(&AT);
        let Some(at) = all.as_mut().and_then(|all| all.get_mut(&id)).filter(|at| at.look == look) else { return };
        let mut kept = at.kept.take().unwrap_or_default();
        let (runs, (mut whole, log)) = match found {
            Ok(found) => found,
            Err(why) => {
                at.look = 0;
                return emit(json!({"type": "helper", "agent_id": id, "whole": null, "error": why}));
            }
        };
        let (had, ahead) = if runs { common(last, &log, &kept) } else { (0, Vec::new()) };
        if runs && had == 0 && ahead.is_empty() {
            whole["writing"] = writing.iter().map(|(thinks, text)| if *thinks { json!({"type": "thinking", "thinking": text}) } else { json!({"type": "text", "text": text}) }).collect();
        }
        emit(json!({"type": "helper", "agent_id": id, "whole": whole}));
        at.ahead = ahead;
        for (_, line) in kept.drain(had..) {
            tell_event(&id, line);
        }
    });
}

/// All there is of a helper: what is known about it and, as `messages`, what
/// was said, from its log. With it the mark of each message.
pub(crate) fn session(record: &SubagentRecord) -> (Value, Vec<u64>) {
    let log = Path::new(&record.session_dir).join(crate::sessions::SUBAGENT_LOG);
    let said = if record.status == "running" { so_far(&log) } else { whole(&log) }.unwrap_or_default();
    let mut value = serde_json::to_value(record).unwrap_or(Value::Null);
    if let Some(facts) = value.as_object_mut() {
        facts.remove("session_dir");
        if !said.is_empty() {
            // One that works once more was asked something before.
            let (asked, ..) = crate::sessions::whole::asked_and_answered(&said);
            if !asked.is_empty() {
                facts.insert("prompt".into(), json!(asked));
            }
            // The same once more, and shorter.
            facts.remove("entries");
            facts.remove("thinking");
            let messages: Vec<Value> = said
                .iter()
                .map(|one| {
                    let mut message = one.to_json();
                    without_pictures(&mut message);
                    message
                })
                .collect();
            facts.insert("messages".into(), json!(messages));
        }
    }
    let marks = said
        .iter()
        .filter_map(|one| match one {
            Said::Message { message, .. } => Some(mark(message)),
            Said::Summary { .. } => None,
        })
        .collect();
    (value, marks)
}

/// The person says something to a helper that works: it reads it before its
/// next step.
pub(super) fn tell(id: Value, agent: &str, text: &str) {
    let mut event = json!({"type": "got", "id": id, "what": "tell"});
    match super::state::helper_record(agent) {
        _ if text.trim().is_empty() => event["error"] = json!("there is nothing to say"),
        Ok(record) if record.status == "running" => {
            crate::agent_control::steer(agent, text);
            event["value"] = json!(true);
        }
        Ok(_) => event["error"] = json!("this helper has ended"),
        Err(why) => event["error"] = json!(why),
    }
    emit(event);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn events(marks: &[Option<u64>]) -> Vec<Passed> {
        marks.iter().map(|mark| (*mark, Value::Null)).collect()
    }

    #[test]
    fn what_the_log_had_is_not_told_twice() {
        // Nothing new in the log: every event is.
        assert_eq!(common(Some(2), &[1, 2], &events(&[None, Some(3)])), (0, vec![]));
        // The log was read after message 3, which is among the events.
        assert_eq!(common(Some(2), &[1, 2, 3], &events(&[None, Some(3), None])), (2, vec![]));
        // It has 4 as well, and that is still to come: so is what led to it.
        assert_eq!(common(Some(2), &[1, 2, 3, 4], &events(&[None, Some(3), None])), (3, vec![4]));
        // It works once more: of its earlier run nothing passed here.
        assert_eq!(common(None, &[1, 2], &events(&[Some(9), None])), (0, vec![]));
        // A message that reads differently in the log holds nothing back.
        assert_eq!(common(Some(7), &[1, 2], &events(&[None])), (0, vec![]));
    }

    #[test]
    fn events_wait_until_the_log_is_caught_up_with() {
        let mut at = At { ahead: vec![4, 5], ..At::default() };
        assert!(!at.is_news(None));
        assert!(!at.is_news(Some(4)));
        assert!(!at.is_news(None));
        assert!(!at.is_news(Some(5)));
        assert!(at.is_news(None));
        let mut at = At { ahead: vec![4], ..At::default() };
        assert!(at.is_news(Some(8)) && at.is_news(None));
    }

    #[test]
    fn a_reply_that_is_written_is_kept_in_its_pieces() {
        let mut at = At::default();
        for (thinks, text) in [(true, "Fir"), (true, "st"), (false, "It "), (false, "is.")] {
            at.writes(thinks, text);
        }
        assert_eq!(at.writing, [(true, "First".to_string()), (false, "It is.".to_string())]);
    }
}
