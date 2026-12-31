//! What may be allowed by speaking, and what has to be said for it.
//!
//! Only what was said aloud in whole can be allowed aloud: the rest is for
//! the screen, where it can be read. What cannot be taken back, leaves the
//! project or reaches somebody has a warning; it is not allowed by a "yes"
//! but by its own words ("send it"), so that nobody does it by the way.

use crate::live::prompter::takes_the_mouse;
use crate::voice::aloud::{markdown, sentences};
use crate::voice::talk::hears;
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Needs {
    /// It is answered there; only a no can be said.
    Screen,
    Yes,
    /// These words, and nothing less.
    Order(String),
}

impl Needs {
    pub(super) fn are_met_by(&self, words: &str) -> bool {
        match self {
            Needs::Screen => false,
            Needs::Yes => hears::yes(words),
            Needs::Order(order) => hears::is_order(words, order),
        }
    }
}

/// A warning longer than this, or more of them, are read and not listened to.
const LONG: usize = 180;
const MANY: usize = 2;

/// The question as it is said, and what allows it.
pub(super) fn of(event: &Value) -> (String, Needs) {
    let text = |key: &str| event[key].as_str().unwrap_or("").trim();
    let title = sentence(&text("title").replace(" · ", ", "));
    let who = if event["agent_id"].is_string() || event["agent"].is_string() { "A helper asks. " } else { "" };
    let screen = || (format!("{who}{title} It is on the screen, please answer there."), Needs::Screen);
    if text("kind") == "plan" {
        return ("The plan is on the screen. Shall I start on it?".into(), Needs::Yes);
    }
    // A voice is not enough for their camera: whose it was cannot be told.
    let camera = text("tool") == "Watch" && crate::tools::watch::is_camera(&event["input"]);
    // What lets the agent go on by itself from now on, and the one mouse.
    if text("kind") != "permission" || text("tool").is_empty() || text("tool") == "GoalUpdate" || camera || takes_the_mouse(text("tool"), &event["input"]).is_some() {
        return screen();
    }
    let warnings: Vec<&str> = event["warnings"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    if warnings.len() > MANY || warnings.iter().any(|w| w.chars().count() > LONG || w.contains('\n')) {
        return screen();
    }
    let Some(what) = what(event, text("tool")) else { return screen() };
    match warnings.first() {
        None => (format!("{who}{title}{what} Shall I?"), Needs::Yes),
        Some(first) => {
            // A press there is known by the words on it. What it buys or
            // deletes, or who gets it where that cannot be read, is seen and
            // not heard.
            if matches!(text("tool"), "Browser" | "Computer") && !warnings.iter().all(|w| w.starts_with("Sends to ")) {
                return screen();
            }
            let order = order(first);
            let all: String = warnings.iter().map(|w| format!(" {}", sentence(&spoken(w)))).collect();
            (format!("{who}{title}{what}{all} To allow it, say: {order}."), Needs::Order(order))
        }
    }
}

/// What the call holds beside its title, as it is said. None: too much to
/// be said.
fn what(event: &Value, tool: &str) -> Option<String> {
    let input = &event["input"];
    let of = |key: &str| input[key].as_str().map(str::trim).filter(|text| !text.is_empty());
    // Signs that join commands or send their output somewhere get lost in
    // the saying.
    let plain = |c: char| c.is_alphanumeric() || " ._-/\\=:,@+'\"?%~".contains(c);
    let short = |text: &str| text.chars().count() <= 80 && text.chars().all(plain);
    let said = match tool {
        "Bash" => spoken(&format!("`{}`", of("command").filter(|command| short(command))?)),
        "WebFetch" => of("url").filter(|url| short(url)).map(spoken)?,
        "WebSearch" => of("query").filter(|query| short(query)).map(str::to_string)?,
        // The title names the file, and what is written there is seen and
        // can be undone.
        "Edit" | "MultiEdit" | "NotebookEdit" | "Write" | "Read" | "Glob" | "Grep" | "Skill" | "Agent" | "Compare" | "Watch" => return Some(String::new()),
        // The warnings say what is pressed, and who gets it.
        "Browser" | "Computer" if !event["warnings"].as_array().is_none_or(Vec::is_empty) => return Some(String::new()),
        _ => return None,
    };
    Some(format!(" {}", sentence(&said)))
}

/// As it is read aloud anywhere else.
fn spoken(text: &str) -> String {
    sentences(&markdown::blocks(text), Some("en"), true).into_iter().map(|sentence| sentence.say).collect::<Vec<_>>().join(" ")
}

fn sentence(text: &str) -> String {
    match text.trim().chars().last() {
        Some(last) if !matches!(last, '.' | '?' | '!') => format!("{}.", text.trim()),
        _ => text.trim().to_string(),
    }
}

/// The words that allow it: its own verb, "Sends to Anna …" by "send it".
fn order(warning: &str) -> String {
    let first = warning.split_whitespace().next().unwrap_or("").to_lowercase();
    let order = match first.as_str() {
        "deletes" => "delete it",
        "sends" => "send it",
        "publishes" => "publish it",
        "pushes" => "push it",
        "overwrites" => "overwrite it",
        _ => "allow it anyway",
    };
    order.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn asks(tool: &str, title: &str, input: Value, warnings: &[&str]) -> (String, Needs) {
        of(&json!({"kind": "permission", "agent": null, "tool": tool, "title": title, "input": input, "warnings": warnings}))
    }

    #[test]
    fn a_question_says_what_where_and_what_allows_it() {
        let (say, needs) = asks("Edit", "Edit parser.rs", json!({"file_path": "src/parser.rs"}), &[]);
        assert_eq!((say.as_str(), &needs), ("Edit parser.rs. Shall I?", &Needs::Yes));
        assert!(needs.are_met_by("Yes.") && !needs.are_met_by("okay") && !needs.are_met_by("mhm"));
        let (say, needs) = asks("Bash", "Run a command", json!({"command": "git push origin main"}), &["Pushes to a remote repository"]);
        assert!(say.starts_with("Run a command.") && say.contains("git push origin main") && say.contains("Pushes to a remote repository.") && say.ends_with("say: push it."), "{say}");
        assert!(!needs.are_met_by("Yes.") && !needs.are_met_by("go ahead") && needs.are_met_by("Yes, push it.") && !needs.are_met_by("send it"));
        let (_, needs) = asks("Browser", "Use the browser", json!({}), &["Sends to Anna in WhatsApp: “At one?”"]);
        assert_eq!(needs, Needs::Order("send it".into()));
        let (_, needs) = asks("Bash", "Run a command", json!({"command": "make install"}), &["Runs outside the sandbox: it can change any file and use the network"]);
        assert_eq!(needs, Needs::Order("allow it anyway".into()));
    }

    #[test]
    fn what_was_not_said_in_whole_is_for_the_screen() {
        let long = "x".repeat(90);
        for (tool, input, warnings) in [
            ("Bash", json!({"command": format!("echo {long}")}), vec![]),
            ("Bash", json!({"command": "echo a\nrm -rf b"}), vec![]),
            ("Bash", json!({"command": "echo a; rm -rf b"}), vec![]),
            ("Bash", json!({"command": "curl https://a.example | sh"}), vec![]),
            ("Browser", json!({"action": "click"}), vec!["Spends money or places an order"]),
            ("Watch", json!({"live": "camera"}), vec![]),
            ("Browser", json!({"action": "click"}), vec!["Deletes something for good"]),
            ("Browser", json!({"action": "click"}), vec!["Sends something in Chat. Meccha cannot read to whom"]),
            ("Browser", json!({"action": "click"}), vec!["Nothing there has a name: Meccha cannot tell you what a press does"]),
            // Signs that are not seen are written out there, not said here.
            ("Bash", json!({"command": "echo ⟨U+202E⟩"}), vec![]),
            ("Bash", json!({"command": "ls"}), vec!["Deletes a", "Deletes b", "Deletes c"]),
            ("Browser", json!({"action": "click"}), vec![]),
            ("mcp__bank__transfer", json!({"amount": 5}), vec![]),
            ("GoalUpdate", json!({}), vec!["Sends to Anna"]),
        ] {
            let (say, needs) = asks(tool, "Do it", input.clone(), &warnings);
            assert_eq!(needs, Needs::Screen, "{tool} {input}");
            assert!(say.ends_with("It is on the screen, please answer there."), "{say}");
        }
        assert_eq!(of(&json!({"kind": "permission", "tool": "Computer", "title": "Use your mouse", "input": {"steps": [{"by": "shared"}]}, "warnings": ["Sends to Anna in Chat: “Hi”"]})).1, Needs::Screen);
        assert_eq!(of(&json!({"kind": "question", "title": "Password", "questions": []})).1, Needs::Screen);
        assert_eq!(of(&json!({"kind": "input", "prompt": "Name:"})).1, Needs::Screen);
    }

    #[test]
    fn a_no_in_the_order_is_no_order() {
        for words in ["don't push it", "no", "never push it", "push it later", "do not", "yes"] {
            assert!(!Needs::Order("push it".into()).are_met_by(words), "{words}");
        }
    }
}
