//! Work done over by somebody who does not know how it was done.
//!
//! A result looks the same whether the rule behind it was read rightly or
//! not, and reading it over again finds nothing: the reader has already
//! decided what the rule means, and so has every test they write for it.
//! Somebody who starts from the words alone may read them differently. So
//! work that took a while is held against the words once more by a helper
//! that is told nothing about it:
//!
//! - An answer that rests on computed numbers is worked out a second time.
//! - A file made or changed after written rules (a program and what its
//!   description says, a list cleaned the way a note asks, a plan that has
//!   to keep to conditions) is tried: what must come out is written down
//!   from the words first, and only then is the work run or opened.
//!
//! The person has the answer meanwhile. Only the maker decides, from the
//! source, who is right.

use crate::config::resolve_user_path;
use crate::provider::{Block, Message};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Work shorter than this is not done twice.
const WORTH_IT: Duration = Duration::from_secs(90);

/// The report when the work does what the words say.
const NOTHING: &str = "all cases come out as the words say";

fn is_run(name: &str) -> bool {
    matches!(name, "Bash" | "BashOutput" | "Repl" | "Script" | "Terminal")
}

/// The numbers in a text that are hardly there by chance: three digits or
/// more, without separators.
fn numbers(text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for word in text.split(|c: char| !(c.is_ascii_digit() || c == '.' || c == ',')) {
        let plain: String = word.trim_matches(['.', ',']).chars().filter(|c| *c != ',').collect();
        if plain.chars().filter(char::is_ascii_digit).count() >= 3 {
            out.insert(plain);
        }
    }
    out
}

/// The files the edit tools touched: those that were made in this turn, and
/// those that were there before. A file is written anew at every change, so
/// its own dates do not tell; what the tools said does.
fn touched(turn: &[Message], cwd: &Path) -> (BTreeSet<PathBuf>, BTreeSet<PathBuf>) {
    let results: BTreeMap<&str, (&str, bool)> = turn.iter().flat_map(|m| &m.content).filter_map(|b| match b {
        Block::ToolResult { tool_use_id, content, is_error } => Some((tool_use_id.as_str(), (content.as_str(), *is_error))),
        _ => None,
    }).collect();
    let (mut made, mut changed) = (BTreeSet::new(), BTreeSet::new());
    for block in turn.iter().flat_map(|m| &m.content) {
        let Block::ToolUse { id, name, input } = block else { continue };
        let (Some(path), Some((said, false))) = (input["file_path"].as_str(), results.get(id.as_str()).copied()) else { continue };
        let new = match name.as_str() {
            "Write" => !said.starts_with("Overwrote"),
            "Edit" | "MultiEdit" | "SymbolEdit" => false,
            _ => continue,
        };
        let path = resolve_user_path(path, cwd);
        if new {
            made.insert(path);
        } else if !made.contains(&path) {
            changed.insert(path);
        }
    }
    (made, changed)
}

/// The person's files, with whether each is as it was before `since`.
fn folder(cwd: &Path, since: SystemTime) -> Vec<(PathBuf, bool)> {
    ignore::WalkBuilder::new(cwd).max_depth(Some(4)).build().flatten().take(5_000)
        .filter(|e| e.file_type().is_some_and(|t| t.is_file()))
        .filter_map(|e| { let old = e.metadata().ok()?.modified().ok()? < since; Some((e.into_path(), old)) })
        .collect()
}

fn words(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect()
}

fn list<'a>(paths: impl IntoIterator<Item = &'a PathBuf>) -> String {
    paths.into_iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ")
}

/// Work for somebody else.
#[derive(Debug)]
pub struct Job {
    task: String,
    /// The work is tried, instead of an answer worked out.
    tried: bool,
}

/// Whether the work went out to something that answers for itself: a page, a
/// server, another machine. What that said is seen, not worked out; asking it
/// again proves nothing, and may do something twice.
fn reaches_out(calls: &[(&str, &str, &Value)]) -> bool {
    static ADDRESS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"[a-zA-Z][a-zA-Z0-9+.-]*://|\blocalhost\b|\b\d{1,3}(\.\d{1,3}){3}\b|\b[\w.-]+@[\w-]+(\.[\w-]+)+").unwrap());
    calls.iter().any(|(_, name, input)| match *name {
        "WebFetch" | "WebSearch" | "Browser" | "Computer" => true,
        n if n.starts_with("mcp__") => true,
        n if is_run(n) || n == "Write" => input.as_object().is_some_and(|o| o.values().filter_map(|v| v.as_str()).any(|t| ADDRESS.is_match(t))),
        _ => false,
    })
}

/// The job for the second pair of hands, when the work deserves one.
/// `since` is when the turn began.
pub fn job(cwd: &Path, request: &str, turn: &[Message], answer: &str, spent: Duration, since: SystemTime) -> Option<Job> {
    if spent < WORTH_IT {
        return None;
    }
    let calls: Vec<(&str, &str, &Value)> = turn.iter().flat_map(|m| &m.content).filter_map(|b| match b {
        Block::ToolUse { id, name, input } => Some((id.as_str(), name.as_str(), input)),
        _ => None,
    }).collect();
    // Somebody else looked already.
    if calls.iter().any(|(_, name, _)| *name == "Agent") {
        return None;
    }
    let (made, changed) = touched(turn, cwd);
    let files = folder(cwd, since);
    let named: BTreeSet<&str> = crate::witness::named(request).into_iter().map(|n| n.rsplit(['/', '\\']).next().unwrap_or(n)).collect();
    let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    // Handed over: what was changed for the person, and what they named and
    // now have.
    let mut work: BTreeSet<PathBuf> = changed.clone();
    work.extend(files.iter().filter(|(p, old)| !old && named.contains(name(p).as_str())).map(|(p, _)| p.clone()));
    // The words to hold it against: files the request points at, by name or
    // as people say it ("the readme"), that nobody touched. A program is not
    // a description of what it should do.
    let asked = words(request);
    let opened = |n: &str| calls.iter().any(|(_, _, input)| input.to_string().contains(n));
    let rules: BTreeSet<PathBuf> = files.iter().filter(|(p, old)| {
        let n = name(p);
        let stem = words(n.rsplit_once('.').map_or(n.as_str(), |(s, _)| s));
        *old && !crate::witness::is_program(&n) && !changed.contains(p)
            && (named.contains(n.as_str()) || (stem.iter().any(|w| w.len() > 2) && stem.is_subset(&asked) && opened(&n)))
    }).map(|(p, _)| p.clone()).collect();

    let runs: BTreeSet<&str> = calls.iter().filter(|(_, name, _)| is_run(name)).map(|(id, _, _)| *id).collect();
    let computed: String = turn.iter().flat_map(|m| &m.content).filter_map(|b| match b {
        Block::ToolResult { tool_use_id, content, is_error: false } if runs.contains(tool_use_id.as_str()) => Some(content.as_str()),
        _ => None,
    }).collect::<Vec<_>>().join("\n");
    let figures = !numbers(answer).is_disjoint(&numbers(&computed));
    if work.is_empty() && !figures {
        work.extend(made.iter().filter(|p| p.starts_with(cwd)).cloned());
    }
    if !work.is_empty() && !rules.is_empty() {
        return Some(Job { task: trying(request, &work, &rules), tried: true });
    }
    // Work on the person's own files is a change, not an answer.
    if !changed.is_empty() || !figures || reaches_out(&calls) {
        return None;
    }
    let leave = if made.is_empty() {
        String::new()
    } else {
        format!("\nThese files are somebody else's try at it. Do not open or run them, so that yours is independent: {}\n", list(&made))
    };
    Some(Job {
        task: format!(
            "A person asked:\n\n{request}\n\nWork the answer out yourself, from the sources only, and change none of the person's files. Read every rule in the sources word by word before computing; where the words can be read two ways, take the reading closest to the words as they stand and in their order, and name the other one.{leave}\nReport briefly: every number or name asked for, each with the rule as you applied it in one line, then the places that can be read two ways with the number each reading gives. Report as soon as you have them: yours are held against a second set that is there already, so checking them yourself adds nothing."
        ),
        tried: false,
    })
}

fn trying(request: &str, work: &BTreeSet<PathBuf>, rules: &BTreeSet<PathBuf>) -> String {
    format!(
        "A person asked:\n\n{request}\n\nSomebody has done it. The work: {}\nFind out, by trying it, whether it does what the words say.\n\n1. Read the request and {} word by word. Leave the work closed until step 3: what you expect must come from the words, not from what was made of them.\n2. Write down cases, each with what must come out by the words alone. First each rule by itself, also at its edges. Then where rules meet, because that is where work goes wrong while every single rule is right: two that speak about the same thing at once; one used twice on the same thing; what one brings about being what the next starts from; an exception to an exception. For a program a case is a small input; for a list, a plan or a text it is each row, item or passage a rule speaks about. Where the words can be read two ways, take the reading closest to the words as they stand, and note the other.\n3. Now open or run the work, on all the cases in one go, in a folder of your own, and compare.\n\nChange none of the person's files. Look at a difference once more before you report it: if your case was wrong, drop it. Report only what comes out otherwise than the words say, the worst first: the words, quoted; the smallest case that shows it and how to run it; what must come out; what did. Where another reading makes it right, say so. No advice, no praise, nothing about style, nothing the words do not ask. When nothing differs, reply with only: {NOTHING}.",
        list(work), list(rules)
    )
}

impl Job {
    /// The call that starts the helper. It works alone: what this session
    /// remembers about the work would tell it what the maker thought.
    pub fn call(&self) -> Value {
        let about = if self.tried { "Try it against the words" } else { "Work it out a second time" };
        json!({"subagent_type": "general-purpose", "description": about, "prompt": self.task, "alone": true})
    }

    /// As the person sees it begin.
    pub fn notice(&self) -> &'static str {
        if self.tried {
            "A helper that knows only the request and the rules tries the result; you hear only if something differs."
        } else {
            "A helper that does not see this answer works it out a second time; you hear only if something differs."
        }
    }

    /// What the maker is told when the helper is done; nothing when it found
    /// nothing.
    pub fn message(&self, report: &str) -> Option<String> {
        let (open, report) = (crate::agent::REPORT_OPEN, report.split("\n[agent_id:").next().unwrap_or("").trim());
        if self.tried {
            // With whatever small words or marks around it.
            let plain = report.to_lowercase();
            if report.is_empty() || (plain.contains(NOTHING) && plain.len() < NOTHING.len() + 40) {
                return None;
            }
            return Some(format!(
                "{open}\nThe person has your answer. Somebody who knew only the request and the rules wrote down what must come out by the words, then tried your work. This came out otherwise:\n\n{report}\n\nFor each: run the case, then read the quoted words again as they stand, and what stands around them. Where your work does not do what they say, put it right and make sure that what was right still is. Where the case is wrong, leave the work as it is. If you changed something, give the person the full answer again, as if it were the first: they know nothing of this. If not, reply with only OK.\n</report_after_answer>"
            ));
        }
        (!report.is_empty()).then(|| format!(
            "{open}\nThe person has your answer. Somebody who did not see it worked the same request out from the sources alone and got:\n\n{report}\n\nCompare number by number. Where all agree, reply with only OK. Where one differs, either of you may be wrong: open the source at the rule in question, read its words again as they stand, and decide by them, not by who said it. If your answer changes, give the person the full answer again, as if it were the first: they know nothing of this. If it does not, reply with only OK.\n</report_after_answer>"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LONG: Duration = Duration::from_secs(300);

    fn turn(calls: &[(&str, Value, &str)]) -> Vec<Message> {
        calls.iter().enumerate().flat_map(|(i, (name, input, result))| {
            [
                Message::assistant_blocks(vec![Block::ToolUse { id: i.to_string(), name: name.to_string(), input: input.clone() }]),
                Message::user_blocks(vec![Block::ToolResult { tool_use_id: i.to_string(), content: result.to_string(), is_error: false }]),
            ]
        }).collect()
    }

    /// A folder with these files, and a turn that begins after they were
    /// there.
    fn place(files: &[&str]) -> (tempfile::TempDir, SystemTime) {
        let dir = tempfile::tempdir().unwrap();
        for f in files {
            std::fs::write(dir.path().join(f), "x").unwrap();
            std::fs::File::options().write(true).open(dir.path().join(f)).unwrap().set_modified(SystemTime::now() - Duration::from_secs(600)).unwrap();
        }
        (dir, SystemTime::now() - Duration::from_secs(300))
    }

    #[test]
    fn only_computed_answers_that_took_work_are_worked_out_twice() {
        let (dir, since) = place(&["trips.csv", "about.txt"]);
        let due = |request: &str, t: &[Message], answer: &str, spent| job(dir.path(), request, t, answer, spent, since);
        let sums = turn(&[("Write", json!({"file_path": "/w/sum.py"}), "Created /w/sum.py (9 bytes)."), ("Edit", json!({"file_path": "/w/sum.py"}), "Updated /w/sum.py."), ("Bash", json!({"command": "python3 sum.py"}), "total 22707.37")]);
        let ask = "How much in May? about.txt explains trips.csv.";
        let twice = due(ask, &sums, "We took £22,707.37 in May.", LONG).unwrap();
        assert!(!twice.tried && twice.task.contains(ask) && twice.task.contains("/w/sum.py"));
        assert!(!twice.task.contains("22,707") && !twice.task.contains("22707"), "it must not see the answer");
        assert!(twice.message("1. 22707.37").unwrap().contains("number by number") && twice.message(" ").is_none());
        assert!(due(ask, &sums, "We took £22,707.37.", Duration::from_secs(20)).is_none(), "quick work stays quick");
        assert!(due("How much?", &sums, "It works now.", LONG).is_none(), "no number was computed");
        // What a running system said is seen, not worked out.
        for command in ["curl -s http://127.0.0.1:8080/orders/104", "nc 10.0.0.5 25 < mail", "ssh me@db.example.org 'wc -l log'"] {
            let probe = turn(&[("Bash", json!({"command": command}), "HTTP 500, price 22707.37")]);
            assert!(due("Is my shop safe?", &probe, "Order 104 costs 22707.37 for anybody.", LONG).is_none(), "{command}");
        }
        // A changed file is written anew, so it looks new on the disk.
        std::fs::write(dir.path().join("trips.csv"), "y").unwrap();
        let fixed = turn(&[("Edit", json!({"file_path": "trips.csv"}), "Updated trips.csv."), ("Bash", json!({"command": "x"}), "total 22707.37")]);
        assert!(due("Fix the total.", &fixed, "All 22707.37 fixed.", LONG).is_none(), "a change to the person's files");
        let helped = turn(&[("Bash", json!({"command": "x"}), "total 22707.37"), ("Agent", json!({"prompt": "check"}), "fine")]);
        assert!(due(ask, &helped, "£22,707.37", LONG).is_none());
    }

    #[test]
    fn work_done_after_written_rules_is_tried_by_the_words() {
        let (dir, since) = place(&["chores.py", "README.txt", "house-style.md", "members.xlsx", "helper.py"]);
        let due = |request: &str, t: &[Message], answer: &str| job(dir.path(), request, t, answer, LONG, since).filter(|j| j.tried).map(|j| j.task);
        let path = |n: &str| dir.path().join(n).display().to_string();
        std::fs::write(dir.path().join("chores.py"), "y").unwrap();
        let fix = turn(&[("Read", json!({"file_path": path("README.txt")}), "rules"), ("Edit", json!({"file_path": path("chores.py")}), "Updated chores.py."), ("Bash", json!({"command": "x"}), "1027 days")]);
        for ask in ["chores.py is wrong, make it do what README.txt says", "my script is wrong, it should do what the readme says!"] {
            let task = due(ask, &fix, "Fixed, 1027 days checked.").unwrap();
            assert!(task.contains(&format!("The work: {}\n", path("chores.py"))) && task.contains(&format!("the request and {} word", path("README.txt"))), "{task}");
            assert!(!task.contains("1027"), "it is not told what the maker found");
        }
        // Nothing written to hold it against; another program is none.
        assert_eq!(due("make chores.py faster, like helper.py", &fix, "Done."), None);
        // Made by a script, under the name that was asked for.
        std::fs::write(dir.path().join("members-clean.xlsx"), "y").unwrap();
        let clean = turn(&[("Write", json!({"file_path": "/tmp/clean.py"}), "Created /tmp/clean.py (9 bytes)."), ("Bash", json!({"command": "python3 /tmp/clean.py"}), "136 people")]);
        let task = due("clean members.xlsx the way the second sheet says, save it as members-clean.xlsx", &clean, "136 people.").unwrap();
        assert!(task.contains(&format!("The work: {}\n", path("members-clean.xlsx"))) && task.contains(&path("members.xlsx")) && !task.contains("clean.py"), "{task}");
        // A text in the person's folder, after a guide said in other words.
        std::fs::write(dir.path().join("letter.md"), "y").unwrap();
        let letter = turn(&[("Read", json!({"file_path": path("house-style.md")}), "rules"), ("Write", json!({"file_path": path("letter.md")}), "Created letter.md (9 bytes).")]);
        assert!(due("write the letter to the council in our house style", &letter, "It is in letter.md.").unwrap().contains(&path("house-style.md")));
        assert_eq!(due("write a letter to the council", &letter, "It is in letter.md."), None);
    }

    #[test]
    fn a_try_that_finds_nothing_costs_no_reply() {
        let job = Job { task: String::new(), tried: true };
        assert_eq!(job.message("All cases come out as the words say."), None);
        assert_eq!(job.message("**all cases come out as the words say**\n\n[agent_id: 6-sub-1-8a3937, a long name of its own]"), None);
        let told = job.message("\"until … that day included\": due on the 8th, nothing came out.").unwrap();
        assert!(told.starts_with(crate::agent::REPORT_OPEN) && told.contains("due on the 8th"));
        assert!(job.message("One differs; else all cases come out as the words say. Case 4: 8 to 15, then 15 to 20 loses the first.").is_some());
        assert_eq!(job.call()["alone"], true);
    }
}
