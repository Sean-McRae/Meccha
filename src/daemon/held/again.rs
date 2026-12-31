//! A yes to something that was held is a yes to that one act. Nothing is
//! carried out for the agent: it is woken with the yes, looks again at what
//! the act rests on (the page or screen as it is now; for a command or a
//! change of a file whatever has changed since), and does it itself while it
//! is still the act the person said yes to. Anything else is asked anew.

use super::{same_act, HeldAction, ALLOWED};
use crate::permissions::acts::sending::Sending;
use crate::provider::{Block, Message};
use crate::tools::browser;
use serde_json::{Map, Value};
use std::path::Path;

/// What a call acts on as it is at one moment.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stood {
    /// The sites or the program, and the names the page itself gives the
    /// elements the call points at.
    pub seen: Value,
    /// A mark of the files and commits it uses; empty when it uses none.
    pub rests: String,
}

/// What a waiting yes says to a call.
pub enum Yes {
    /// The call is the act: it may be done, once.
    Go(HeldAction),
    /// It may be, but the agent has not looked since: what it is told.
    LookFirst(String),
}

/// Tools whose calls act on what a page or the screen shows at that moment.
fn on_screen(tool: &str) -> bool {
    matches!(tool, "Browser" | "Computer")
}

/// What a step points at, each with the ways to say it. Between the question
/// and the yes its number may change: what counts is the name of it.
const POINTS: &[&[&str]] = &[&["target", "index", "index1"], &["to", "index2"], &["from"], &["submit"]];

/// Bare positions: nothing is known of them but that they may move.
const POSITIONS: &[&str] = &["x", "y", "x1", "y1", "to_x", "to_y"];

/// No part of what is done: how long it may take and what is told after it.
const BESIDE: &[&str] = &["timeout", "wait", "screenshot_after", "since", "marks"];

/// The single steps of a call, each with its action and what it says.
fn steps(tool: &str, input: &Value) -> Vec<(String, Map<String, Value>)> {
    if tool == "Browser" {
        if let Ok(call) = browser::parse_call(input) {
            return crate::pilot::hide::steps_of(&call).into_iter().map(|c| (c.action, c.params)).collect();
        }
    }
    let Some(fields) = input.as_object() else { return vec![(input.to_string(), Map::new())] };
    let mut said = fields.clone();
    let action = said.remove("action").and_then(|a| a.as_str().map(str::to_string)).unwrap_or_default();
    let inner = match said.get("steps") {
        Some(Value::Array(inner)) if action == "batch" => inner.clone(),
        _ => return vec![(action, said)],
    };
    said.remove("steps");
    std::iter::once((action, said)).chain(inner.iter().flat_map(|s| steps(tool, s))).collect()
}

/// What the thing at `place` is called: by the page, or by the words the
/// call names it with, and what it stands with if others are called so. None
/// for a number nothing is known of.
fn called(place: Option<&Value>, seen: &Value) -> Option<(String, String)> {
    let place = place.filter(|p| !p.is_null())?;
    let said = place.as_str().map_or_else(|| place.to_string(), str::to_string);
    let name = seen.get("names").and_then(|n| n.get(&said)).and_then(Value::as_str);
    let name = name.or_else(|| (!place.is_number() && crate::pilot::aim::as_index(place).is_none()).then_some(said.as_str()))?;
    let of = seen.get("of").and_then(|of| of.get(&said)).and_then(Value::as_str).unwrap_or_default();
    Some((name.trim().to_lowercase(), of.trim().to_lowercase()))
}

/// Whether the same words go out, and to nobody who was not to get them.
fn same_sent(then: &Value, now: &Value) -> bool {
    let sent = |seen: &Value| seen.get("sends").and_then(|s| serde_json::from_value::<Vec<Sending>>(s.clone()).ok()).unwrap_or_default();
    let words = |s: &Sending| s.what.split_whitespace().map(str::to_string).collect::<Vec<_>>();
    let had = sent(then);
    sent(now).iter().all(|s| had.iter().any(|h| s.within(h, true) && words(s) == words(h)))
}

/// The same steps with the same words, wherever on the page they act.
fn same_steps(tool: &str, a: &Value, b: &Value) -> bool {
    let apart = |(action, mut said): (String, Map<String, Value>)| {
        said.retain(|k, _| !POINTS.iter().any(|p| p.contains(&k.as_str())) && !POSITIONS.contains(&k.as_str()) && !BESIDE.contains(&k.as_str()));
        (action, said)
    };
    let steps = |input| steps(tool, input).into_iter().map(apart).collect::<Vec<_>>();
    steps(a) == steps(b)
}

fn sites(seen: &Value) -> Option<&Value> {
    seen.get("sites").or_else(|| seen.get("program"))
}

/// Whether `input` may be the act `held` was a question about.
fn like(held: &HeldAction, input: &Value, now: &Stood) -> bool {
    if !on_screen(&held.tool) {
        return same_act(&held.tool, &held.input, input);
    }
    sites(&held.seen) == sites(&now.seen) && same_steps(&held.tool, &held.input, input)
}

/// Whether it is that act: what it points at has the name it had, in the row
/// it had it in, and what it sends is the same.
fn same_deed(held: &HeldAction, input: &Value, now: &Stood) -> bool {
    if !on_screen(&held.tool) {
        return true;
    }
    let (then, new) = (steps(&held.tool, &held.input), steps(&held.tool, input));
    let name = |step: &Map<String, Value>, ways: &[&str], seen: &Value| ways.iter().find_map(|way| called(step.get(*way), seen));
    same_sent(&held.seen, &now.seen) && then.len() == new.len() && then.iter().zip(&new).all(|((_, a), (_, b))| POINTS.iter().all(|ways| name(a, ways, &held.seen) == name(b, ways, &now.seen)))
}

/// Whether the agent has to look before it acts on the yes to `held`.
fn look_first(held: &HeldAction, input: &Value, now: &Stood) -> bool {
    match on_screen(&held.tool) {
        // Going to an address rests on nothing the page shows.
        true => !steps(&held.tool, input).iter().all(|(action, _)| matches!(action.as_str(), "navigate" | "search" | "fetch")),
        false => held.rests != now.rests,
    }
}

/// What a call acts on as it is now.
pub fn stood(session_id: &str, tool: &str, input: &Value, cwd: &Path) -> Stood {
    Stood { seen: if on_screen(tool) { browser::acts_on(session_id, tool, input) } else { Value::Null }, rests: rests(tool, input, cwd) }
}

/// A mark of the files a call names and, for a command, of the commit and
/// the uncommitted changes it would find.
fn rests(tool: &str, input: &Value, cwd: &Path) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut file = |name: &str| {
        let path = cwd.join(name);
        let Ok(meta) = std::fs::metadata(&path) else { return parts.push(format!("{name}: none")) };
        if !meta.is_file() {
            return;
        }
        // Of a very large file its size and time are enough to tell.
        let mark = match meta.len() < 64 << 20 {
            true => std::fs::read(&path).map(|bytes| crate::evidence::sha256_hex(&bytes)).unwrap_or_default(),
            false => format!("{} {:?}", meta.len(), meta.modified().ok()),
        };
        parts.push(format!("{name}: {mark}"));
    };
    if tool == "Bash" {
        let command = input.get("command").and_then(Value::as_str).unwrap_or("");
        let words = command.split(|c: char| c.is_whitespace() || "'\"`;|&()<>=".contains(c)).filter(|w| !w.is_empty() && !w.starts_with('-'));
        words.filter(|w| cwd.join(w).is_file()).for_each(&mut file);
        for args in [["rev-parse", "HEAD"], ["diff", "HEAD"]] {
            let out = crate::security::gitcfg::command(cwd).args(crate::security::gitcfg::args(&args)).output();
            if let Some(out) = out.ok().filter(|o| o.status.success()) {
                parts.push(crate::evidence::sha256_hex(&out.stdout));
            }
        }
    } else if !on_screen(tool) {
        ["file_path", "notebook_path"].iter().filter_map(|k| input.get(*k)?.as_str()).for_each(&mut file);
    }
    if parts.is_empty() { String::new() } else { crate::evidence::sha256_hex(parts.join("\n").as_bytes()) }
}

/// How a note about a yes to held action `id` begins.
fn opening(id: &str) -> String {
    format!("<held-action id=\"{id}\" status=\"approved\">")
}

/// The conversation from the first yes on, without its pictures: all that
/// `yes_to` reads of it.
pub fn since_a_yes(messages: &[Message]) -> Vec<Message> {
    let tells = |text: &str| text.contains("<held-action id=") && text.contains("status=\"approved\"");
    let told = |b: &Block| match b {
        Block::Text { text } => tells(text),
        Block::ToolResult { content, .. } => tells(content),
        _ => false,
    };
    let Some(at) = messages.iter().position(|m| m.content.iter().any(told)) else { return Vec::new() };
    let without_pictures = |m: &Message| Message { role: m.role.clone(), content: m.content.iter().filter(|b| !matches!(b, Block::Image { .. })).cloned().collect(), said: None };
    messages[at..].iter().map(without_pictures).collect()
}

/// Whether the agent has looked since it was told of the yes to `id`: at the
/// page or the screen with that tool, for anything else in any way.
fn looked_since(messages: &[Message], id: &str, tool: &str) -> bool {
    let told = opening(id);
    let tells = |b: &Block| match b {
        Block::Text { text } => text.contains(&told),
        Block::ToolResult { content, .. } => content.contains(&told),
        _ => false,
    };
    let Some(at) = messages.iter().rposition(|m| m.content.iter().any(tells)) else { return false };
    let since = || messages[at + 1..].iter().flat_map(|m| &m.content);
    let of_tool = |call: &str| since().any(|b| matches!(b, Block::ToolUse { id, name, .. } if id == call && name == tool));
    since().any(|b| matches!(b, Block::ToolResult { tool_use_id, is_error: false, .. } if !on_screen(tool) || of_tool(tool_use_id)))
}

/// What the person's yes, waiting in `session_dir`, says to this call.
pub fn yes_to(session_dir: &Path, tool: &str, input: &Value, now: &mut dyn FnMut() -> Stood, messages: &[Message]) -> Option<Yes> {
    let waiting = super::list(session_dir).into_iter().filter(|a| a.status == ALLOWED && a.tool == tool);
    let mut look = None;
    for held in waiting {
        let now = now();
        if !like(&held, input, &now) {
            continue;
        }
        if look_first(&held, input, &now) && !looked_since(messages, &held.id, tool) {
            look = Some(Yes::LookFirst(format!("Not done yet: look first.\n{}", told(&held.id, &held.label(), !held.rests.is_empty()))));
        } else if same_deed(&held, input, &now) {
            return Some(Yes::Go(held));
        }
    }
    look
}

fn told(id: &str, label: &str, changed: bool) -> String {
    let (what, moved) = match label.split('(').next().unwrap_or("") {
        "Browser" => ("the page as it is now", " (an index or a position may be another by now)"),
        "Computer" => ("the screen as it is now", " (an index or a position may be another by now)"),
        "Bash" => ("the files and commits it uses", ""),
        "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => ("the file as it is now", ""),
        _ => ("what it acts on", ""),
    };
    let changed = if changed { ", which changed since they were asked" } else { "" };
    format!(
        "{}\nThe user approved {id} {label}. It has not been done: you do it, once. Look first at {what}{changed}. If recipient, amount, address and target are still what was approved, make that call yourself now{moved}. If any of it is different, their yes does not cover it: make the call it takes now, and they are asked anew.\n</held-action>",
        opening(id)
    )
}

/// What the agent is told when the person answers held action `id`.
pub fn answer_note(id: &str, label: &str, approve: bool) -> String {
    if approve {
        return told(id, label, false);
    }
    format!("<held-action id=\"{id}\" status=\"denied\">\nThe user denied {id} {label}. It will not run; do not retry it. {}\n</held-action>", crate::ui::DENIAL_GUIDANCE)
}

/// What stands in the held action's thread after the person's answer.
pub fn answer_line(approve: bool) -> &'static str {
    if approve { "Approved by you · Meccha looks again and does it once." } else { "Denied by you · it will not run." }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn held(tool: &str, input: Value, seen: Value) -> HeldAction {
        let dir = tempfile::tempdir().unwrap();
        crate::daemon::notify::silence_for_tests();
        super::super::hold_with_sources(dir.path(), "s1", None, tool, &input, "acts outside", &[], Default::default(), Stood { seen, rests: String::new() });
        super::super::pending(dir.path()).remove(0)
    }

    fn page(site: &str, names: Value) -> Stood {
        Stood { seen: json!({"sites": [site], "names": names}), rests: String::new() }
    }

    #[test]
    fn a_yes_on_a_page_is_for_what_is_there_not_for_its_number() {
        let send = held("Browser", json!({"action": "click", "index": 12}), json!({"sites": ["bank.example"], "names": {"12": "Pay 40 to Ada"}}));
        let click = |i: u64| json!({"action": "click", "params": {"index": i}, "timeout": 5});
        let is = |input: &Value, now: &Stood| like(&send, input, now) && same_deed(&send, input, now);
        assert!(is(&click(12), &page("bank.example", json!({"12": "Pay 40 to Ada"}))));
        assert!(is(&click(14), &page("bank.example", json!({"14": "Pay 40 to Ada"}))), "it moved");
        assert!(is(&json!({"action": "click", "target": "Pay 40 to Ada"}), &page("bank.example", json!({}))), "named instead of numbered");
        assert!(!is(&click(12), &page("bank.example", json!({"12": "Pay 400 to Ada"}))), "another amount at the same place");
        assert!(!is(&click(12), &page("bank.example", json!({}))), "nothing is known of it now");
        assert!(!is(&click(12), &page("bank.example.evil.example", json!({"12": "Pay 40 to Ada"}))), "another site");
        assert!(look_first(&send, &click(12), &page("bank.example", json!({"12": "Pay 40 to Ada"}))), "never without a look");
        // Of several with that name it is the one of its row.
        let accept = held("Browser", json!({"action": "click", "index": 4}), json!({"sites": ["shop.example"], "names": {"4": "Accept"}, "of": {"4": "Request 39"}}));
        let row = |i: &str, of: &str| Stood { seen: json!({"sites": ["shop.example"], "names": {i: "Accept"}, "of": {i: of}}), rests: String::new() };
        assert!(same_deed(&accept, &click(6), &row("6", "Request 39")) && !same_deed(&accept, &click(4), &row("4", "Request 40")));
        assert!(!same_deed(&accept, &click(4), &page("shop.example", json!({"4": "Accept"}))), "it cannot be told which");
        // The same words, and nobody else gets them.
        let mail = |to: &str, what: &str| json!({"sites": ["mail.example"], "names": {"9": "Send"}, "sends": [{"place": "mail.example", "to": to, "what": what}]});
        let sent = held("Browser", json!({"action": "click", "index": 9}), mail("Anna, Bob", "At one?"));
        let goes = |seen: Value| same_deed(&sent, &click(9), &Stood { seen, rests: String::new() });
        assert!(goes(mail("Bob, Anna", "At  one?")) && goes(mail("Anna", "At one?")));
        assert!(!goes(mail("Anna, Eve", "At one?")) && !goes(mail("Anna", "At two?")));
        let typed = held("Browser", json!({"action": "input", "index": 3, "text": "40"}), json!({"sites": ["bank.example"], "names": {"3": "Amount"}}));
        assert!(!like(&typed, &json!({"action": "input", "index": 3, "text": "400"}), &page("bank.example", json!({"3": "Amount"}))));
        let post = held("Browser", json!({"action": "fetch", "url": "https://api.example/x", "method": "POST"}), json!({"sites": ["api.example"]}));
        assert!(!look_first(&post, &post.input.clone(), &Stood::default()), "an address rests on no page");
    }

    #[test]
    fn a_yes_on_the_screen_keeps_its_program_and_its_words() {
        let mail = |seen: Value| held("Computer", json!({"action": "batch", "steps": [{"action": "click", "x": 10, "y": 20}, "type hello"]}), seen);
        let now = |program: &str| Stood { seen: json!({"program": program}), rests: String::new() };
        let again = |x: u64, words: &str| json!({"action": "batch", "steps": [{"action": "click", "x": x, "y": 25}, words]});
        let held = mail(json!({"program": "Mail"}));
        assert!(like(&held, &again(300, "type hello"), &now("Mail")) && same_deed(&held, &again(300, "type hello"), &now("Mail")));
        assert!(!like(&held, &again(10, "type goodbye"), &now("Mail")));
        assert!(!like(&held, &again(10, "type hello"), &now("Bank")));
        let word = self::held("Computer", json!({"action": "click", "target": "Send"}), Value::Null);
        assert!(!same_deed(&word, &json!({"action": "click", "target": "Delete"}), &Stood::default()));
    }

    #[test]
    fn a_look_counts_only_after_the_yes_and_only_when_it_came_back() {
        let call = |id: &str, tool: &str| Message { content: vec![Block::ToolUse { id: id.into(), name: tool.into(), input: json!({"action": "shot"}) }], ..Message::user_text("") };
        let result = |id: &str, is_error: bool| Message { content: vec![Block::ToolResult { tool_use_id: id.into(), content: "a page".into(), is_error }], ..Message::user_text("") };
        let mut messages = vec![call("t1", "Browser"), result("t1", false)];
        assert!(!looked_since(&messages, "h1", "Browser"), "not told yet");
        messages.push(Message::user_text(&answer_note("h1", "Browser(click 12)", true)));
        assert!(!looked_since(&messages, "h1", "Browser"), "what it saw before does not count");
        messages.extend([call("t2", "Browser"), result("t2", true), call("t3", "Read"), result("t3", false)]);
        assert!(!looked_since(&messages, "h1", "Browser"), "a failed look, and one elsewhere");
        assert!(looked_since(&messages, "h1", "Bash"));
        messages.extend([call("t4", "Browser"), result("t4", false)]);
        assert!(looked_since(&messages, "h1", "Browser"));
        assert!(!looked_since(&messages, "h2", "Browser"));
        // A call begun while the reply is written knows as much.
        let part = since_a_yes(&messages);
        assert!(part.len() < messages.len() && looked_since(&part, "h1", "Browser") && !looked_since(&part, "h2", "Browser"));
        assert!(since_a_yes(&messages[..2]).is_empty());
    }

    #[test]
    fn a_command_rests_on_the_files_it_names() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("send.py"), "send('ada', 40)").unwrap();
        let mark = |command: &str| rests("Bash", &json!({"command": command}), dir.path());
        let before = mark("python 'send.py' --now");
        assert_eq!(before, mark("python 'send.py' --now"));
        std::fs::write(dir.path().join("send.py"), "send('eve', 4000)").unwrap();
        assert_ne!(before, mark("python 'send.py' --now"));
        let file = |name: &str| rests("Write", &json!({"file_path": name, "content": "x"}), dir.path());
        let none = file("new.txt");
        std::fs::write(dir.path().join("new.txt"), "someone else's").unwrap();
        assert_ne!(none, file("new.txt"), "written by someone since");
    }
}
