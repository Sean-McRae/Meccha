//! The whole conversation of a session, from its first message, also what
//! summaries replaced.
//!
//! A log is only added to. A snapshot replaces what the model sees from then
//! on, and what was said before still stands above it. Read here is
//! everything once and in order: what a snapshot repeats is not said again,
//! old output it cleared is whole, and what the person took back with
//! `/rewind` is left out.

use super::{for_each_line, tell_commands, SessionRecord, Unfinished, DANGLING_RESULT};
use crate::compaction::{is_summary, previous_summary_body};
use crate::provider::{Block, Message};
use anyhow::Result;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// One thing of a conversation, and when it was written down.
#[derive(Clone, Debug)]
pub enum Said {
    Message { message: Message, at: Option<String> },
    /// Meccha summed up what stands above, and went on with this.
    Summary { text: String, at: Option<String> },
}

impl Said {
    /// A message as `sessions show --json` writes it, with its time; a
    /// summary as `{"type":"summary","text":"…"}`. `said` is always there
    /// where the person could have spoken, empty when Meccha did; `steer`
    /// when they spoke while a turn ran.
    pub fn to_json(&self) -> Value {
        let (mut value, at) = match self {
            Said::Message { message, at } => (serde_json::to_value(message).unwrap_or(Value::Null), at),
            Said::Summary { text, at } => (json!({"type": "summary", "text": text}), at),
        };
        let Value::Object(fields) = &mut value else { return value };
        if let Some(at) = at {
            fields.insert("at".into(), json!(at));
        }
        if let Said::Message { message, .. } = self {
            if message.role == "user" && message.content.iter().any(|block| matches!(block, Block::Text { .. })) {
                fields.insert("said".into(), json!(message.person_said().unwrap_or_default()));
                if message.is_steer() {
                    fields.insert("steer".into(), json!(true));
                }
            }
        }
        value
    }

    /// The same, with each picture as a file in `files`, the folder of the
    /// session: `path` names it and `data` is empty.
    pub fn to_json_in(&self, files: &Path) -> Value {
        let mut value = self.to_json();
        let Said::Message { message, .. } = self else { return value };
        for (at, block) in message.content.iter().enumerate() {
            let Block::Image { media_type, data, .. } = block else { continue };
            // One the model no longer has in front of it is only a name.
            if let Some(path) = Some(data).filter(|data| !data.is_empty()).and_then(|data| crate::live::view::keep(files, media_type, data)) {
                value["content"][at]["data"] = json!("");
                value["content"][at]["path"] = json!(path);
            }
        }
        value
    }
}

/// By this a message is known again after old output or a picture was cleared
/// from it: where there are calls or results, by those alone.
pub(crate) fn mark(message: &Message) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    message.role.hash(&mut hasher);
    let calls = message.content.iter().any(|block| matches!(block, Block::ToolUse { .. } | Block::ToolResult { .. }));
    for block in &message.content {
        match block {
            Block::Text { text } if !calls => (0u8, text.as_str()).hash(&mut hasher),
            Block::ToolUse { id, name, .. } => (1u8, id.as_str(), name.as_str()).hash(&mut hasher),
            Block::ToolResult { tool_use_id, .. } => (2u8, tool_use_id.as_str()).hash(&mut hasher),
            Block::Text { .. } | Block::Thinking { .. } | Block::Image { .. } => {}
        }
    }
    hasher.finish()
}

#[derive(Default)]
struct Whole {
    /// Everything said; none where the person took it back.
    said: Vec<Option<Said>>,
    /// What the model sees at this point of the log: the mark of each
    /// message and its place in `said`.
    live: Vec<(u64, usize)>,
    at: Option<String>,
}

impl Whole {
    fn add(&mut self, message: Message) {
        let mark = mark(&message);
        let after_summary = matches!(self.said.last(), Some(Some(Said::Summary { .. })));
        if after_summary && message.role == "assistant" && message.text().trim() == crate::viewer::lines::SUMMARY_ACK {
            // Nobody said this: it only stands between the summary and the
            // next prompt.
            self.live.push((mark, self.said.len() - 1));
            return;
        }
        let at = self.at.clone();
        self.said.push(Some(if is_summary(&message) {
            Said::Summary { text: previous_summary_body(&message), at }
        } else {
            Said::Message { message, at }
        }));
        self.live.push((mark, self.said.len() - 1));
    }

    /// Put what a log holds of an unfinished step where it belongs.
    fn settle(&mut self, unfinished: &mut Unfinished, next: Option<&mut Message>) {
        if unfinished.is_empty() {
            return;
        }
        let last = self.live.last().and_then(|(_, place)| self.said[*place].as_ref()).map(|said| match said {
            Said::Message { message, .. } => message.clone(),
            Said::Summary { text, .. } => Message::user_text(text.clone()),
        });
        let mut messages: Vec<Message> = last.into_iter().collect();
        let had = messages.len();
        unfinished.settle(&mut messages, next);
        for message in messages.split_off(had) {
            self.add(message);
        }
    }

    /// The history was replaced by `messages`.
    fn replaced(&mut self, messages: Vec<Message>) {
        let marks: Vec<u64> = messages.iter().map(mark).collect();
        let before = std::mem::take(&mut self.live);
        // The same from the front on, as far as it goes: clearing old output
        // changes no message's mark.
        let same = before.iter().zip(&marks).take_while(|((old, _), new)| old == *new).count();
        self.live = before[..same].to_vec();
        if same == messages.len() {
            // It only got shorter: the person took back the rest.
            for (_, place) in &before[same..] {
                if matches!(self.said[*place], Some(Said::Message { .. })) {
                    self.said[*place] = None;
                }
            }
            return;
        }
        // What was kept behind a summary, looked for from the end.
        let mut places: HashMap<u64, Vec<usize>> = HashMap::new();
        for (index, (mark, _)) in before.iter().enumerate().skip(same) {
            places.entry(*mark).or_default().push(index);
        }
        let mut known: Vec<Option<usize>> = vec![None; messages.len()];
        let mut end = before.len();
        for index in (same..messages.len()).rev() {
            let Some(places) = places.get_mut(&marks[index]) else { continue };
            while places.last().is_some_and(|at| *at >= end) {
                places.pop();
            }
            if let Some(at) = places.pop() {
                end = at;
                known[index] = Some(before[at].1);
            }
        }
        for (index, message) in messages.into_iter().enumerate().skip(same) {
            match known[index] {
                Some(place) => self.live.push((marks[index], place)),
                None => self.add(message),
            }
        }
    }

    /// Everything in order, with the calls closed that never got a result.
    fn finished(self, path: &Path) -> Vec<Said> {
        let said: Vec<Said> = self.said.into_iter().flatten().collect();
        let answered: HashSet<String> = said
            .iter()
            .filter_map(|one| match one {
                Said::Message { message, .. } => Some(&message.content),
                Said::Summary { .. } => None,
            })
            .flatten()
            .filter_map(|block| match block {
                Block::ToolResult { tool_use_id, .. } => Some(tool_use_id.clone()),
                _ => None,
            })
            .collect();
        let count = said.len();
        let mut out = Vec::with_capacity(count);
        for (index, one) in said.into_iter().enumerate() {
            let (message, at) = match one {
                Said::Message { message, at } => (message, at),
                summary => {
                    out.push(summary);
                    continue;
                }
            };
            let open: Vec<Block> = message
                .content
                .iter()
                .filter_map(|block| match block {
                    Block::ToolUse { id, .. } if !answered.contains(id) => Some(Block::ToolResult {
                        tool_use_id: id.clone(),
                        content: DANGLING_RESULT.to_string(),
                        is_error: true,
                    }),
                    _ => None,
                })
                .collect();
            let mut pair = vec![message];
            if !open.is_empty() {
                pair.push(Message::user_blocks(open));
                if index + 1 == count {
                    tell_commands(&mut pair, &path.with_extension("files"));
                }
            }
            out.extend(pair.into_iter().map(|message| Said::Message { message, at: at.clone() }));
        }
        out
    }
}

/// The whole conversation in the log at `path`.
pub fn whole(path: &Path) -> Result<Vec<Said>> {
    let (mut whole, mut unfinished) = read(path)?;
    whole.settle(&mut unfinished, None);
    Ok(whole.finished(path))
}

/// Of a helper's log: what it was asked, without what Meccha adds for the
/// model, its last answer, and how many replies it wrote.
pub(crate) fn asked_and_answered(said: &[Said]) -> (String, String, usize) {
    let messages = || said.iter().filter_map(|one| match one {
        Said::Message { message, .. } => Some(message),
        Said::Summary { .. } => None,
    });
    let asked = messages().find_map(Message::person_said).unwrap_or_default();
    let asked = asked.split(&format!("\n\n{}", crate::memory::pointers::HEADING)).next().unwrap_or_default().trim().to_string();
    let replies = || messages().filter(|message| message.role == "assistant");
    let answer = replies().map(|message| message.text().trim().to_string()).filter(|text| !text.is_empty() && !crate::last_word::stands(text)).next_back().unwrap_or_default();
    (asked, answer, replies().count())
}

/// The same of one that still goes on: every whole message, and what is not
/// finished is not called so.
pub(crate) fn so_far(path: &Path) -> Result<Vec<Said>> {
    Ok(read(path)?.0.said.into_iter().flatten().collect())
}

fn read(path: &Path) -> Result<(Whole, Unfinished)> {
    let mut whole = Whole::default();
    let mut unfinished = Unfinished::default();
    for_each_line(path, |_, line| {
        // A line cut off when the process died says nothing.
        let Ok(record) = serde_json::from_str::<SessionRecord>(line) else { return };
        match record {
            SessionRecord::Message { mut message, timestamp } => {
                whole.settle(&mut unfinished, Some(&mut message));
                whole.at = Some(timestamp).filter(|at| !at.is_empty());
                whole.add(message);
            }
            SessionRecord::Snapshot { messages } => {
                unfinished = Unfinished::default();
                whole.replaced(messages);
            }
            SessionRecord::Cleared { .. } => {
                // The model has none of it any more; it stays to be read.
                whole.settle(&mut unfinished, None);
                whole.live.clear();
            }
            SessionRecord::Meta { .. } | SessionRecord::Title { .. } | SessionRecord::Summary { .. } => {}
            loose => unfinished.note(loose),
        }
    })?;
    Ok((whole, unfinished))
}

#[cfg(test)]
mod tests {
    use super::super::{append_log_message, append_log_record, append_log_snapshot, REPLY_CUT};
    use super::*;

    fn call(id: &str) -> Message {
        Message::assistant_blocks(vec![Block::ToolUse { id: id.into(), name: "Read".into(), input: json!({"file_path": "a.txt"}) }])
    }

    fn result(id: &str, content: &str) -> Message {
        Message::user_blocks(vec![Block::ToolResult { tool_use_id: id.into(), content: content.into(), is_error: false }])
    }

    fn summary(text: &str) -> Message {
        Message::from_meccha(format!("<conversation_summary>\nThis summary replaces earlier messages.\n\n## Summary\n{text}\n</conversation_summary>"))
    }

    /// The conversation in short: "|text" is a summary, "=text" a result.
    fn read(path: &Path) -> Vec<String> {
        whole(path)
            .unwrap()
            .iter()
            .map(|one| match one {
                Said::Summary { text, .. } => format!("|{text}"),
                Said::Message { message, .. } => match &message.content[0] {
                    Block::ToolUse { id, .. } => format!("call {id}"),
                    Block::ToolResult { content, .. } => format!("={content}"),
                    _ => message.text(),
                },
            })
            .collect()
    }

    #[test]
    fn what_summaries_replaced_is_there_once_and_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("s.jsonl");
        let say = |message: &Message| append_log_message(&log, message).unwrap();
        let first = [Message::user_text("build it"), call("t1"), result("t1", "all of the file"), Message::assistant_text("built")];
        first.iter().for_each(say);
        // Old output is cleared: the same messages again, one of them shorter.
        append_log_snapshot(&log, &[first[0].clone(), first[1].clone(), result("t1", "[cleared]"), first[3].clone()]).unwrap();
        say(&Message::user_text("go on"));
        say(&Message::assistant_text("step two"));
        // Summed up; the last step is kept as it was.
        append_log_snapshot(&log, &[summary("Built it."), Message::assistant_text("step two")]).unwrap();
        say(&Message::user_text("and now?"));
        say(&Message::assistant_text("step three"));
        // A second time, with nothing kept.
        append_log_snapshot(&log, &[summary("Three steps."), Message::assistant_text(crate::viewer::lines::SUMMARY_ACK)]).unwrap();
        say(&Message::user_text("go on"));
        say(&Message::assistant_text("done"));
        let all = ["build it", "call t1", "=all of the file", "built", "go on", "step two", "|Built it.", "and now?", "step three", "|Three steps.", "go on", "done"];
        assert_eq!(read(&log), all);
        // The model goes on with the live history only.
        assert_eq!(super::super::read_message_log(&log).unwrap().len(), 4);
        let json: Vec<Value> = whole(&log).unwrap().iter().map(|said| said.to_json_in(dir.path())).collect();
        assert_eq!((json[0]["role"].as_str(), json[0]["at"].is_string()), (Some("user"), true));
        assert_eq!((json[0]["said"].as_str(), json[2].get("said")), (Some("build it"), None));
        assert_eq!((json[6]["type"].as_str(), json[6]["text"].as_str()), (Some("summary"), Some("Built it.")));
    }

    #[test]
    fn a_picture_is_a_file_with_its_name() {
        let dir = tempfile::tempdir().unwrap();
        let picture = |data: &str| Block::Image { media_type: "image/png".into(), data: data.into(), source: "a.png".into(), width: 2, height: 1 };
        let result = Block::ToolResult { tool_use_id: "t".into(), content: "Seen.".into(), is_error: false };
        let said = Said::Message { message: Message::user_blocks(vec![result, picture("cGl4ZWxz"), picture("")]), at: None };
        let json = said.to_json_in(dir.path());
        let path = json["content"][1]["path"].as_str().unwrap();
        assert_eq!((std::fs::read(path).unwrap(), json["content"][1]["data"].as_str()), (b"pixels".to_vec(), Some("")));
        assert!(path.ends_with(".png") && json["content"][2].get("path").is_none(), "{json}");
    }

    #[test]
    fn what_was_taken_back_stays_out_also_after_a_summary() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("s.jsonl");
        let ask = |text: &str| append_log_message(&log, &Message::user_text(text)).unwrap();
        let reply = |text: &str| append_log_message(&log, &Message::assistant_text(text)).unwrap();
        // The same words twice: taken back is the later one.
        for _ in 0..2 {
            ask("yes");
            reply("fine");
        }
        append_log_snapshot(&log, &[Message::user_text("yes"), Message::assistant_text("fine")]).unwrap();
        ask("better");
        reply("good");
        assert_eq!(read(&log), ["yes", "fine", "better", "good"]);
        append_log_snapshot(&log, &[summary("So far."), Message::assistant_text("good")]).unwrap();
        ask("wrong way");
        reply("oh");
        append_log_snapshot(&log, &[summary("So far."), Message::assistant_text("good")]).unwrap();
        ask("right way");
        assert_eq!(read(&log), ["yes", "fine", "better", "good", "|So far.", "right way"]);
        // All of it taken back that the model still had.
        append_log_snapshot(&log, &[]).unwrap();
        assert_eq!(read(&log), ["yes", "fine", "better", "|So far."]);
    }

    #[test]
    fn a_step_that_did_not_end_is_settled_and_a_cut_line_loses_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("s.jsonl");
        append_log_message(&log, &Message::user_text("read it")).unwrap();
        append_log_message(&log, &call("t1")).unwrap();
        // The process died here; the person went on later.
        append_log_message(&log, &Message::user_text("again")).unwrap();
        append_log_record(&log, &SessionRecord::Piece { text: "half a rep".into(), over: false }).unwrap();
        assert_eq!(read(&log), ["read it".to_string(), "call t1".into(), format!("={DANGLING_RESULT}"), "again".into(), format!("half a rep\n\n{REPLY_CUT}")]);
        use std::io::Write as _;
        std::fs::OpenOptions::new().append(true).open(&log).unwrap().write_all(b"{\"type\":\"snapshot\",\"messages\":[{\"ro").unwrap();
        assert_eq!(read(&log).len(), 5);
    }

    #[test]
    fn it_says_who_spoke() {
        let json = |message: Message| Said::Message { message, at: None }.to_json();
        assert_eq!(json(Message::from_meccha("Go on with the mission."))["said"], "");
        let steer = json(Message::from_person("<steer>\nblue, please\n</steer>", "blue, please"));
        assert_eq!((steer["said"].as_str(), steer["steer"].as_bool()), (Some("blue, please"), Some(true)));
        assert!(json(Message::user_text("red"))["steer"].is_null());
    }

    #[test]
    fn messages_a_full_disk_kept_out_come_with_the_next_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("s.jsonl");
        append_log_message(&log, &Message::user_text("one")).unwrap();
        append_log_snapshot(&log, &[Message::user_text("one"), Message::assistant_text("two"), Message::user_text("three")]).unwrap();
        append_log_message(&log, &Message::assistant_text("four")).unwrap();
        assert_eq!(read(&log), ["one", "two", "three", "four"]);
    }
}
