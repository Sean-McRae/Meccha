//! Steps in one line each, as a model writes them quickest: `click 511,413`,
//! `click "Save"`, `type hello`, `key ctrl+s`. A line is read into the same
//! step as the long form, so that everything after it is the same, and it can
//! be done as soon as it has arrived ([`Lines`]).

use crate::Result;
use serde_json::{json, Map, Value};

/// How the lines are written, for whoever writes them first.
pub const GRAMMAR: &str = "\
click 511,413 | click \"Save\" | click 12 (also double, right, hover; with ctrl; if same; does \"sends it\")
type hello | type \"Name\": Ada | set \"Name\" = Ada | set \"Loud\" on
key ctrl+s | key down x5 | hold shift 2
drag 10,10 200,80 | drag put back | scroll down 3 | scroll down 3 at \"List\"
wait 0.5 | wait change | wait still | wait \"Saved\" | wait gone \"Saving\"
open notepad | focus \"Untitled\" | close \"Untitled\" | find words | state";

/// Text that arrives in pieces, handed on line by line.
#[derive(Default)]
pub struct Lines(String);

impl Lines {
    /// The lines that are whole now.
    pub fn push(&mut self, piece: &str) -> Vec<String> {
        self.0.push_str(piece);
        let Some(end) = self.0.rfind('\n') else { return Vec::new() };
        let rest = self.0.split_off(end + 1);
        std::mem::replace(&mut self.0, rest).lines().map(str::to_string).collect()
    }

    /// The last one, which no new line ended.
    pub fn end(self) -> Option<String> {
        Some(self.0).filter(|l| !l.trim().is_empty())
    }
}

/// Every step of a text; empty lines and those after a `#` say nothing.
pub fn steps(text: &str) -> Result<Vec<Value>> {
    text.lines().filter_map(|l| step(l).transpose()).collect()
}

/// One line as a step; none for an empty one.
pub fn step(line: &str) -> Result<Option<Value>> {
    let line = line.trim();
    let line = line.strip_prefix("- ").unwrap_or(line).trim();
    if line.is_empty() || line.starts_with('#') || line.starts_with("```") {
        return Ok(None);
    }
    if line.starts_with('{') {
        return serde_json::from_str(line).map(Some).map_err(|e| format!("\"{line}\" is no step: {e}"));
    }
    let (verb, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    let verb = verb.trim_end_matches(':').to_lowercase();
    let mut r = Rest(rest.trim());
    let mut out = Map::new();
    let mut put = |k: &str, v: Value| {
        out.insert(k.into(), v);
    };
    put("action", json!(verb));
    let needs = |what: &str| format!("\"{line}\": {verb} needs {what}. One line is one step, for example:\n{GRAMMAR}");
    match verb.as_str() {
        "click" | "double" | "right" | "hover" | "middle" => {
            if verb == "middle" {
                put("action", json!("click"));
                put("button", json!("middle"));
            }
            // What it does there, where nothing says so.
            if let Some(at) = r.0.rfind(" does ").filter(|at| r.0[..*at].matches('"').count() % 2 == 0) {
                put("does", json!(unquoted(r.0[at + 6..].trim())));
                r.0 = r.0[..at].trim();
            }
            // Only where it still looks as in the latest picture.
            if let Some(rest) = r.0.strip_suffix(" if same") {
                put("if", json!("same"));
                r.0 = rest.trim();
            }
            if let Some(at) = r.0.rfind(" with ").filter(|at| r.0[..*at].matches('"').count() % 2 == 0) {
                put("with", json!(r.0[at + 6..].trim()));
                r.0 = r.0[..at].trim();
            }
            // `click "+" x17`, `click 40,20 x3`: so often.
            if let Some((at, n)) = r.0.rsplit_once(" x").and_then(|(at, n)| Some((at.trim(), n.parse::<u32>().ok()?))).filter(|(at, _)| verb == "click" && at.ends_with(|c: char| c == '"' || c == ']' || c.is_ascii_digit())) {
                put("times", json!(n));
                r.0 = at;
            }
            match r.whole().ok_or_else(|| needs("a place: x,y or \"words\" or an index"))? {
                Place::At(x, y) => {
                    put("x", x);
                    put("y", y);
                }
                Place::On(v) => put("target", v),
            }
        }
        // One that is held.
        "drag" if matches!(r.0, "go on" | "put back" | "drop") => put("do", json!(std::mem::take(&mut r.0))),
        "drag" => {
            let from = r.next().ok_or_else(|| needs("two places"))?;
            r.skip("to");
            let to = r.next().ok_or_else(|| needs("two places"))?;
            match from {
                Place::At(x, y) => {
                    put("x", x);
                    put("y", y);
                }
                Place::On(v) => put("target", v),
            }
            match to {
                Place::At(x, y) => {
                    put("to_x", x);
                    put("to_y", y);
                }
                Place::On(v) => put("to", v),
            }
        }
        "scroll" => {
            for word in ["up", "down", "left", "right", "top", "bottom"] {
                if r.skip(word) {
                    put("direction", json!(word));
                    break;
                }
            }
            if let Some(n) = r.number() {
                put("amount", n);
            }
            let _ = r.skip("at") || r.skip("in");
            match r.whole() {
                Some(Place::At(x, y)) => {
                    put("x", x);
                    put("y", y);
                }
                Some(Place::On(v)) => put("target", v),
                None => {}
            }
        }
        "type" => {
            // `type "Name": Ada` names the field; anything else is the text.
            let named = r.0.starts_with('"').then(|| quoted(r.0)).flatten().and_then(|(name, rest)| Some((name, rest.trim_start().strip_prefix(':')?.trim())));
            match named {
                Some((name, text)) => {
                    put("target", json!(name));
                    put("text", json!(unquoted(text)));
                }
                None if r.0.is_empty() => return Err(needs("text")),
                None => put("text", json!(unquoted(r.0))),
            }
        }
        "set" => {
            let target = r.next().ok_or_else(|| needs("a control and a value"))?;
            let Place::On(target) = target else { return Err(needs("a control by its words or index")) };
            put("target", target);
            let value = r.0.trim_start_matches(['=', ':']).trim();
            let value = value.strip_prefix("to ").unwrap_or(value);
            if value.is_empty() {
                return Err(needs("a value"));
            }
            put("value", json!(unquoted(value)));
        }
        "key" | "press" => {
            put("action", json!("key"));
            let (keys, times) = match r.0.rsplit_once(" x") {
                Some((k, n)) if n.trim().parse::<u32>().is_ok() => (k.trim(), n.trim().parse::<u32>().ok()),
                _ => (r.0, None),
            };
            if keys.is_empty() {
                return Err(needs("keys"));
            }
            put("keys", json!(unquoted(keys)));
            if let Some(n) = times {
                put("times", json!(n));
            }
        }
        "hold" => {
            let (keys, seconds) = r.0.rsplit_once(' ').and_then(|(k, n)| Some((k.trim(), n.trim_end_matches('s').parse::<f64>().ok()?))).ok_or_else(|| needs("keys and seconds"))?;
            put("keys", json!(unquoted(keys)));
            put("seconds", json!(seconds));
        }
        "wait" => {
            if r.skip("change") {
                put("change", json!(true));
            } else if r.skip("still") {
                put("still", json!(true));
            } else if r.skip("gone") {
                put("gone", json!(unquoted(r.0)));
                r.0 = "";
            } else if r.skip("window") {
                put("window", json!(unquoted(r.0)));
                r.0 = "";
            } else if r.0.starts_with('"') {
                let (text, rest) = quoted(r.0).ok_or_else(|| needs("words, a time, change or still"))?;
                put("text", json!(text));
                r.0 = rest.trim();
            }
            if let Some(n) = r.number() {
                put("seconds", n);
            } else if !r.0.is_empty() {
                put("text", json!(r.0));
            }
        }
        "open" => {
            if r.0.is_empty() {
                return Err(needs("a program, a file or an address"));
            }
            put("name", json!(unquoted(r.0)));
        }
        "focus" | "front" | "close" | "minimise" | "maximise" | "restore" | "minimize" | "maximize" => {
            put("action", json!("window"));
            put("do", json!(verb));
            if !r.0.is_empty() {
                put("window", json!(unquoted(r.0)));
            }
        }
        "find" => put("query", json!(unquoted(r.0))),
        "state" | "screenshot" => {
            if !r.0.is_empty() {
                put("window", json!(unquoted(r.0)));
            }
        }
        _ => return Err(format!("\"{line}\" is no step. One line is one step, for example:\n{GRAMMAR}")),
    }
    Ok(Some(Value::Object(out)))
}

enum Place {
    At(Value, Value),
    On(Value),
}

/// What is still to be read of a line.
struct Rest<'a>(&'a str);

impl Rest<'_> {
    fn skip(&mut self, word: &str) -> bool {
        let Some(rest) = self.0.strip_prefix(word).filter(|r| r.is_empty() || r.starts_with(char::is_whitespace)) else { return false };
        self.0 = rest.trim();
        true
    }

    fn number(&mut self) -> Option<Value> {
        let (one, rest) = self.0.split_once(char::is_whitespace).unwrap_or((self.0, ""));
        let n: f64 = one.trim_end_matches('s').parse().ok()?;
        self.0 = rest.trim();
        Some(json!(n))
    }

    /// `511,413`, `511 413`, `[12]`, `12`, `"Save"`, or one word.
    fn next(&mut self) -> Option<Place> {
        if self.0.starts_with('"') {
            let (name, rest) = quoted(self.0)?;
            self.0 = rest.trim();
            return Some(Place::On(json!(name)));
        }
        let point = |a: &str, b: &str| Some(Place::At(json!(a.trim().parse::<f64>().ok()?), json!(b.trim().parse::<f64>().ok()?)));
        // A blank after the comma belongs to the point.
        let end = self.0.char_indices().find(|(i, c)| c.is_whitespace() && !self.0[..*i].ends_with(',')).map_or(self.0.len(), |(i, _)| i);
        let (one, rest) = self.0.split_at(end);
        if one.is_empty() {
            return None;
        }
        self.0 = rest.trim();
        if let Some(p) = one.split_once(',').and_then(|(a, b)| point(a, b)) {
            return Some(p);
        }
        let bare = one.trim_start_matches('[').trim_end_matches(']');
        if let Ok(n) = bare.parse::<u32>() {
            let next = self.0.split_whitespace().next().unwrap_or("");
            if let Some(p) = point(bare, next) {
                self.0 = self.0[next.len()..].trim();
                return Some(p);
            }
            return Some(Place::On(json!(n)));
        }
        Some(Place::On(json!(one)))
    }

    /// All that is left names one place: `Save as copy` as well.
    fn whole(&mut self) -> Option<Place> {
        let all = self.0;
        let one = self.next()?;
        let left = std::mem::take(&mut self.0);
        Some(if left.is_empty() || all.starts_with('"') || matches!(one, Place::At(..)) { one } else { Place::On(json!(all)) })
    }
}

/// The string a text begins with, as JSON writes it, and what comes after.
fn quoted(s: &str) -> Option<(String, &str)> {
    let mut back = false;
    let end = s.char_indices().skip(1).find(|(_, c)| {
        let is = *c == '"' && !back;
        back = *c == '\\' && !back;
        is
    })?;
    let (one, rest) = s.split_at(end.0 + 1);
    let plain = || one[1..one.len() - 1].to_string();
    Some((serde_json::from_str(one).unwrap_or_else(|_| plain()), rest))
}

/// Text as it is, or without the marks when they go around all of it.
fn unquoted(s: &str) -> String {
    match quoted(s).filter(|_| s.starts_with('"')) {
        Some((text, rest)) if rest.trim().is_empty() => text,
        _ => s.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_a_step() {
        let same = |line: &str, is: Value| assert_eq!(step(line).unwrap().unwrap(), is, "{line}");
        same("click 511,413", json!({"action": "click", "x": 511.0, "y": 413.0}));
        same("- click 511, 413", json!({"action": "click", "x": 511.0, "y": 413.0}));
        same("click \"Save\" with ctrl", json!({"action": "click", "target": "Save", "with": "ctrl"}));
        same("double [12]", json!({"action": "double", "target": 12}));
        same("click 511,413 with ctrl if same", json!({"action": "click", "if": "same", "with": "ctrl", "x": 511.0, "y": 413.0}));
        same("click \"+\" x17", json!({"action": "click", "target": "+", "times": 17}));
        same("click 40,20 x3", json!({"action": "click", "x": 40.0, "y": 20.0, "times": 3}));
        same("click Sony x100", json!({"action": "click", "target": "Sony x100"}));
        same("click Save as copy", json!({"action": "click", "target": "Save as copy"}));
        same("type hello, \"you\"  there", json!({"action": "type", "text": "hello, \"you\"  there"}));
        same("type \"a\\nb\"", json!({"action": "type", "text": "a\nb"}));
        same("type \"Name\": Ada", json!({"action": "type", "target": "Name", "text": "Ada"}));
        same("type C:\\new", json!({"action": "type", "text": "C:\\new"}));
        same("set \"Loud\" on", json!({"action": "set", "target": "Loud", "value": "on"}));
        same("set Name = Ada B", json!({"action": "set", "target": "Name", "value": "Ada B"}));
        same("key ctrl+s", json!({"action": "key", "keys": "ctrl+s"}));
        same("key down down x5", json!({"action": "key", "keys": "down down", "times": 5}));
        same("hold shift+w 1.5", json!({"action": "hold", "keys": "shift+w", "seconds": 1.5}));
        same("drag 10,10 200,80", json!({"action": "drag", "x": 10.0, "y": 10.0, "to_x": 200.0, "to_y": 80.0}));
        same("drag put back", json!({"action": "drag", "do": "put back"}));
        same("drag \"a.txt\" to \"Bin\"", json!({"action": "drag", "target": "a.txt", "to": "Bin"}));
        same("scroll down 3", json!({"action": "scroll", "direction": "down", "amount": 3.0}));
        same("scroll down at \"List\"", json!({"action": "scroll", "direction": "down", "target": "List"}));
        same("wait change", json!({"action": "wait", "change": true}));
        same("wait 0.5", json!({"action": "wait", "seconds": 0.5}));
        same("wait \"Saved\" 5", json!({"action": "wait", "text": "Saved", "seconds": 5.0}));
        same("click 10,20 does \"sends it\"", json!({"action": "click", "x": 10.0, "y": 20.0, "does": "sends it"}));
        same("click \"What it does here\"", json!({"action": "click", "target": "What it does here"}));
        same("open notepad", json!({"action": "open", "name": "notepad"}));
        same("close \"Untitled\"", json!({"action": "window", "do": "close", "window": "Untitled"}));
        same("{\"action\":\"state\"}", json!({"action": "state"}));
        assert!(step("  ").unwrap().is_none() && step("# first").unwrap().is_none());
        for wrong in ["fly 3", "click", "type", "drag 1,2"] {
            assert!(step(wrong).unwrap_err().contains("click \"Save\""), "{wrong}");
        }
        assert_eq!(steps(GRAMMAR.replace(" (also double, right, hover; with ctrl; if same; does \"sends it\")", "").replace(" | ", "\n").as_str()).unwrap().len(), 24);
    }

    #[test]
    fn lines_are_whole_before_they_are_done() {
        let mut l = Lines::default();
        assert!(l.push("click 1").is_empty());
        assert_eq!(l.push("0,20\ntype a\nke"), ["click 10,20", "type a"]);
        assert_eq!(l.end().as_deref(), Some("ke"));
    }
}
