//! What Meccha saw happen, held against a finish.
//!
//! Before an answer goes to the person, the harness compares it with what
//! it observed itself: a file of which only the beginning was read, a file
//! the request names that is not there, one that was made and does not open,
//! a program changed after its last run, a last command that failed,
//! something made and never once used. No
//! opinion and no "check yourself": measured, those help little and break
//! right answers, while facts from outside help models of every size. It is
//! said once for each fact, and the model decides what it means.

use crate::provider::{Block, Message};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub const OPEN: &str = "<what_happened>";

pub fn enabled(app: &crate::config::AppConfigFile) -> bool {
    // Scripted conversations in tests must not lose replies to this.
    app.finish_check.unwrap_or(!cfg!(test))
}

/// One tool call of this turn with its result.
struct Step<'a> {
    name: &'a str,
    input: &'a Value,
    text: String,
    result: &'a str,
    failed: bool,
}

fn steps<'a>(turn: impl Iterator<Item = &'a Message> + Clone) -> Vec<Step<'a>> {
    let blocks = || turn.clone().flat_map(|m| &m.content);
    let results: BTreeMap<&str, (&str, bool)> = blocks().filter_map(|b| match b {
        Block::ToolResult { tool_use_id, content, is_error } => Some((tool_use_id.as_str(), (content.as_str(), *is_error))),
        _ => None,
    }).collect();
    blocks().filter_map(|b| match b {
        Block::ToolUse { id, name, input } => {
            let (result, failed) = results.get(id.as_str()).copied()?;
            Some(Step { name, input, text: input.to_string(), result, failed })
        }
        _ => None,
    }).collect()
}

fn name_of(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// `[showing lines 1–97 of 33,523 …`: the first and last line shown, and all.
fn shown(result: &str) -> Option<(usize, usize, usize)> {
    let foot = &result[result.rfind("[showing lines ")? + 15..];
    let mut n = foot.split(|c: char| !c.is_ascii_digit() && c != ',').filter(|p| p.chars().any(|c| c.is_ascii_digit())).map(|p| p.replace(',', "").parse().unwrap_or(0));
    Some((n.next()?, n.next()?, n.next()?))
}

fn command<'a>(s: &Step<'a>) -> Option<&'a str> {
    (s.name == "Bash").then(|| s.input["command"].as_str()).flatten()
}

fn clip(text: &str) -> String {
    let line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
    let short: String = line.chars().take(100).collect();
    if short.len() < text.trim().len() { format!("{short}…") } else { short }
}

/// Files under `cwd` that were made or changed since `since`.
pub(crate) fn changed(cwd: &Path, since: SystemTime) -> Vec<PathBuf> {
    ignore::WalkBuilder::new(cwd).max_depth(Some(4)).build().flatten().take(5_000)
        .filter(|e| e.file_type().is_some_and(|t| t.is_file()) && e.metadata().ok().and_then(|m| m.modified().ok()).is_some_and(|m| m >= since))
        .map(|e| e.into_path()).take(60).collect()
}

/// Why a file does not open as what its name says, if so.
fn broken(path: &Path) -> Option<String> {
    let size = std::fs::metadata(path).ok()?.len();
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    if size == 0 {
        // Empty on purpose is ordinary for code and markers.
        return matches!(ext.as_str(), "csv" | "json" | "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "pdf" | "xlsx" | "docx" | "pptx" | "wav" | "mp3" | "stl" | "html" | "md").then(|| "is empty".into());
    }
    if size > 30 << 20 {
        return None;
    }
    let starts = |magic: &[u8]| std::fs::read(path).is_ok_and(|b| b.starts_with(magic));
    let bad = match ext.as_str() {
        "json" => return serde_json::from_slice::<serde::de::IgnoredAny>(&std::fs::read(path).ok()?).err().map(|e| format!("is not valid JSON: {e}")),
        "png" | "jpg" | "jpeg" | "gif" | "webp" => image::ImageReader::open(path).ok()?.with_guessed_format().ok()?.into_dimensions().is_err(),
        "xlsx" | "docx" | "pptx" | "zip" => !starts(b"PK"),
        "pdf" => !starts(b"%PDF"),
        "wav" => !starts(b"RIFF") && !starts(b"RF64"),
        _ => false,
    };
    bad.then(|| format!("does not open as {ext}"))
}

/// File names a request mentions. Names that read as an address or a
/// library are left out.
pub(crate) fn named(request: &str) -> Vec<&str> {
    request.split(|c: char| c.is_whitespace() || "\"'`()[]{}<>,;:!?“”‘’«»".contains(c))
        .map(|w| w.trim_end_matches('.'))
        .filter(|w| {
            let Some((stem, ext)) = name_of(w).rsplit_once('.') else { return false };
            !w.contains("//") && !w.contains('*') && !w.contains('@') && !stem.is_empty() && !w.starts_with("www.") && (2..=5).contains(&ext.len())
                && ext.chars().all(|c| c.is_ascii_alphanumeric()) && ext.chars().any(|c| c.is_ascii_alphabetic())
                && !matches!(ext.to_ascii_lowercase().as_str(), "js" | "io" | "ai" | "com" | "net" | "org" | "dev" | "co" | "app" | "edu" | "gov" | "uk" | "de")
        }).collect()
}

fn there(cwd: &Path, name: &str) -> bool {
    crate::config::resolve_user_path(name, cwd).exists()
        || ignore::WalkBuilder::new(cwd).max_depth(Some(4)).hidden(false).git_ignore(false).build().flatten().take(20_000).any(|e| e.file_name().to_string_lossy() == name_of(name))
}

/// What was seen that a finish may have missed: `messages` is the whole
/// conversation, the turn at hand starts at `from`.
pub fn facts(cwd: &Path, request: &str, messages: &[Message], from: usize, since: SystemTime) -> Vec<String> {
    let steps = steps(messages[from.min(messages.len())..].iter());
    // Every call so far, also of earlier requests, and what it brought.
    let touched = |name: &str| messages.iter().flat_map(|m| &m.content).any(|b| match b {
        Block::ToolUse { input, .. } => input.to_string().contains(name),
        _ => false,
    });
    let mut out = Vec::new();
    // Files of which only a part was looked at, and nothing else touched.
    let mut seen: BTreeMap<&str, (BTreeSet<(usize, usize)>, usize)> = BTreeMap::new();
    for s in steps.iter().filter(|s| s.name == "Read" && !s.failed) {
        if let (Some(path), Some((a, b, all))) = (s.input["file_path"].as_str(), shown(s.result)) {
            let e = seen.entry(path).or_default();
            e.0.insert((a, b));
            e.1 = all;
        }
    }
    for (path, (parts, all)) in &seen {
        let (mut lines, mut end) = (0, 0);
        for (a, b) in parts {
            lines += (b + 1).saturating_sub((*a).max(end + 1));
            end = end.max(*b);
        }
        let name = name_of(path);
        let used = steps.iter().any(|s| s.name != "Read" && s.text.contains(name));
        if lines < *all && !used {
            out.push(format!("Of {name}, {lines} of {all} lines were read, and no command or search went over the rest. Anything said about the whole file was not worked out from it."));
        }
    }
    for name in named(request).into_iter().collect::<BTreeSet<_>>() {
        if there(cwd, name) {
            // Commands that go over the whole folder may well have read it.
            let sweeps = steps.iter().any(|s| s.name == "Bash" || s.name == "Agent" || s.name == "Grep");
            if !sweeps && !touched(name_of(name)) {
                out.push(format!("The request names {name}. It is there, and nothing opened it: what it says is not known yet."));
            }
        // Only where something was done: a question about a file is no order.
        } else if !steps.is_empty() {
            out.push(format!("The request names {name}; there is no such file in {}.", cwd.display()));
        }
    }
    let acted = steps.iter().any(|s| !matches!(s.name, "Read" | "Grep" | "Glob" | "WebSearch" | "WebFetch"));
    if acted {
        for path in changed(cwd, since) {
            if let Some(why) = broken(&path) {
                out.push(format!("{} {why}.", path.strip_prefix(cwd).unwrap_or(&path).display()));
            }
        }
    }
    // The state of the last run.
    let looks = |c: &str| crate::shell::with_cwd(cwd, || crate::shell::is_read_only(c));
    let runs: Vec<(usize, &Step, &str)> = steps.iter().enumerate().filter_map(|(i, s)| Some((i, s, command(s)?))).filter(|(_, _, c)| !looks(c)).collect();
    if let Some((_, _, c)) = runs.last().filter(|(_, s, _)| s.failed) {
        out.push(format!("The last command failed: {}", clip(c)));
    }
    let last_run = runs.last().map_or(0, |(i, _, _)| *i);
    let mut stale = BTreeSet::new();
    for (i, s) in steps.iter().enumerate().filter(|(i, s)| *i > last_run && !s.failed && matches!(s.name, "Write" | "Edit" | "MultiEdit" | "SymbolEdit")) {
        let Some(name) = s.input["file_path"].as_str().map(name_of) else { continue };
        if runs.iter().any(|(j, _, c)| *j < i && c.contains(name)) && !only_words(s, name) {
            stale.insert(name);
        }
    }
    out.extend(stale.iter().map(|n| format!("{n} was changed after it was last run.")));
    out.extend(never_used(cwd, &steps, last_run, !runs.is_empty(), &stale));
    out
}

/// What runs when somebody starts it.
pub(crate) fn is_program(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, e)| matches!(e.to_ascii_lowercase().as_str(), "py" | "sh" | "bash" | "ps1" | "rb" | "pl" | "php" | "lua" | "js" | "mjs" | "cjs" | "ts" | "tsx" | "jsx" | "r" | "jl" | "go" | "rs" | "c" | "cc" | "cpp" | "java" | "kt" | "swift" | "cs"))
}

fn is_page(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, e)| matches!(e.to_ascii_lowercase().as_str(), "html" | "htm" | "svelte" | "vue" | "jsx" | "tsx"))
}

/// Whether source of a page takes what a person presses, clicks or types.
fn takes_input(source: &str) -> bool {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r#"(?i)<(button|input|select|textarea|form)\b|\bon(click|key(down|up|press)|input|submit|pointer\w+|mouse(down|up|move)|touch\w+)\b|['"](click|key(down|up|press)|pointer(down|up|move)|mouse(down|up|move)|touch(start|move|end))['"]"#).unwrap()).is_match(source)
}

/// The files written in these steps: which step, the path, the name.
fn written<'a>(steps: &[Step<'a>]) -> Vec<(usize, &'a str, &'a str)> {
    steps.iter().enumerate()
        .filter(|(_, s)| !s.failed && matches!(s.name, "Write" | "Edit" | "MultiEdit" | "SymbolEdit"))
        .filter_map(|(i, s)| { let path = s.input["file_path"].as_str()?; Some((i, path, name_of(path))) }).collect()
}

fn source(cwd: &Path, path: &str) -> String {
    let path = crate::config::resolve_user_path(path, cwd);
    std::fs::metadata(&path).ok().filter(|m| m.len() < 4 << 20).and_then(|_| std::fs::read_to_string(&path).ok()).unwrap_or_default()
}

/// Part of a page, where pages were written.
fn is_web(name: &str, pages: bool) -> bool {
    is_page(name) || (pages && [".js", ".mjs", ".ts", ".css"].iter().any(|e| name.ends_with(e)))
}

/// A command that opens pages itself, or runs a written program that does.
fn drives(cwd: &Path, s: &Step, made: &[(usize, &str, &str)]) -> bool {
    let drives = |text: &str| ["playwright", "puppeteer", "selenium", "webdriver", "cypress", "testing-library", "Input.dispatch"].iter().any(|w| text.contains(w));
    s.name == "Bash" && (drives(&s.text) || made.iter().any(|(_, path, n)| s.text.contains(n) && drives(&source(cwd, path))))
}

fn opens(cwd: &Path, s: &Step, made: &[(usize, &str, &str)]) -> bool {
    matches!(s.name, "Browser" | "Computer" | "Agent" | "Compare") || drives(cwd, s, made)
}

/// So many files, and so much written, is a lot to build on something
/// nobody has seen work: at most models' speed a minute or more.
const UNSEEN_WRITES: usize = 4;
const UNSEEN_CHARS: usize = 16_000;

/// While the work goes on: files a person will look at, or run, of which a
/// lot was written since anything was last opened or run. `turn` is what
/// happened since the request.
pub fn not_opened_yet<'a>(cwd: &Path, turn: impl Iterator<Item = &'a Message> + Clone) -> Option<String> {
    let steps = steps(turn);
    let made = written(&steps);
    if made.len() < UNSEEN_WRITES {
        return None;
    }
    let pages = made.iter().any(|(_, _, n)| is_page(n));
    let ran = |s: &Step| matches!(s.name, "Agent" | "Script" | "Repl" | "Terminal") || command(s).is_some_and(|c| !crate::shell::with_cwd(cwd, || crate::shell::is_read_only(c)));
    let since = |web: bool| {
        let last = steps.iter().rposition(|s| if web { opens(cwd, s, &made) } else { ran(s) });
        let new: Vec<_> = made.iter().filter(|(i, _, n)| last.is_none_or(|l| *i > l) && if web { is_web(n, pages) } else { is_program(n) && !is_web(n, pages) }).collect();
        let chars: usize = new.iter().map(|(i, _, _)| steps[*i].text.len()).sum();
        if new.len() < UNSEEN_WRITES || chars < UNSEEN_CHARS {
            return None;
        }
        let mut names: Vec<&str> = Vec::new();
        new.iter().for_each(|(_, _, n)| if !names.contains(n) { names.push(n) });
        let more = names.len().saturating_sub(8);
        let list = names.iter().take(8).copied().collect::<Vec<_>>().join(", ") + &if more > 0 { format!(" and {more} more") } else { String::new() };
        Some(match (web, last) {
            (true, None) => format!("Written and not opened yet: {list}."),
            (true, _) => format!("Written since anything was last opened: {list}."),
            (false, None) => format!("Written and not run yet: {list}."),
            (false, _) => format!("Written since anything was last run: {list}."),
        })
    };
    since(true).filter(|_| pages).or_else(|| since(false))
}

/// What was made and not used once as the person will use it: seen, not
/// supposed, and only what was made in this turn.
fn never_used(cwd: &Path, steps: &[Step], last_run: usize, ran: bool, stale: &BTreeSet<&str>) -> Vec<String> {
    let made = written(steps);
    let mut out = Vec::new();
    let pages: BTreeSet<&str> = made.iter().filter(|(_, _, n)| is_page(n)).map(|(_, _, n)| *n).collect();
    let web = |n: &str| is_web(n, !pages.is_empty());
    let last_page = made.iter().filter(|(_, _, n)| web(n)).map(|(i, _, _)| *i).max();
    if let Some(last) = last_page {
        // Pressed or clicked in the browser, or by a program that drives one.
        let acts = |s: &Step| match s.name {
            "Browser" => !s.failed && !crate::tools::browser::is_read_only(s.input) && crate::tools::browser::parse_call(s.input).is_ok_and(|c| !matches!(c.action.as_str(), "navigate" | "start" | "stop" | "js" | "evaluate" | "memory")),
            "Bash" => drives(cwd, s, &made),
            "Computer" | "Agent" => true,
            _ => false,
        };
        let opened = steps.iter().any(|s| opens(cwd, s, &made));
        let names = pages.iter().copied().collect::<Vec<_>>().join(", ");
        if !opened {
            out.push(format!("{names} was made and never opened."));
        } else if !steps[last..].iter().any(acts) && made.iter().filter(|(_, _, n)| web(n)).map(|(_, p, _)| *p).collect::<BTreeSet<_>>().into_iter().any(|p| takes_input(&source(cwd, p))) {
            let ever = steps.iter().any(acts);
            out.push(format!("{names} takes what a person presses, clicks or types, and {} in it{}.", if ever { "nothing was tried" } else { "nothing was ever pressed or clicked" }, if ever { " since its last change" } else { "" }));
        }
    }
    let idle: BTreeSet<&str> = made.iter().filter(|(i, _, n)| is_program(n) && !only_words(&steps[*i], n) && !web(n) && !stale.contains(n) && (!ran || *i > last_run)).map(|(_, _, n)| *n)
        .filter(|n| !steps.iter().skip(last_run).any(|s| matches!(s.name, "Agent" | "Script" | "Repl" | "Terminal") && s.text.contains(n))).collect();
    if !idle.is_empty() {
        let names = idle.into_iter().take(6).collect::<Vec<_>>().join(", ");
        out.push(format!("{names} {NOT_RUN}"));
    }
    out
}

/// Whether an edit left the program as it was: comments, docstrings and
/// empty lines are for people, and running them shows nothing.
fn only_words(s: &Step, name: &str) -> bool {
    static DOC: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let doc = DOC.get_or_init(|| regex::Regex::new(r#"(?ms)^[ \t]*[rRuU]?(?:""".*?"""|'''.*?''')[ \t]*$"#).unwrap());
    let hash = matches!(name.rsplit('.').next().unwrap_or(""), "py" | "sh" | "bash" | "rb" | "pl" | "ps1" | "r" | "R" | "jl");
    let code = |text: &str| -> Vec<String> {
        let text = if name.ends_with(".py") { doc.replace_all(text, "").into_owned() } else { text.to_string() };
        let speaks = |l: &str| if hash { l.starts_with('#') && !l.starts_with("#!") } else { l.starts_with("//") || (l.starts_with("/*") && l.ends_with("*/")) };
        text.lines().filter(|l| !l.trim().is_empty() && !speaks(l.trim())).map(|l| l.trim_end().to_string()).collect()
    };
    let same = |edit: &Value| edit["old_string"].as_str().zip(edit["new_string"].as_str()).is_some_and(|(old, new)| code(old) == code(new));
    match s.name {
        "Edit" => same(s.input),
        "MultiEdit" => s.input["edits"].as_array().is_some_and(|edits| !edits.is_empty() && edits.iter().all(same)),
        _ => false,
    }
}

/// A command that failed to show how it fails: nothing was changed in
/// `turn`, and the answer speaks of the very error (`outcome`).
pub fn shows_a_failure(turn: &[Message], outcome: &str, answer: &str) -> bool {
    if !written(&steps(turn.iter())).is_empty() {
        return false;
    }
    let names = |w: &&str| w.len() > 5 && (w.contains('_') || w.chars().skip(1).any(char::is_uppercase)) && w.chars().any(char::is_lowercase);
    outcome.split(|c: char| !c.is_alphanumeric() && c != '_').filter(names).any(|w| answer.contains(w))
}

const NOT_RUN: &str = "was written or changed, and nothing has run it since.";

/// A fact that stays as it is once the model has said that it means nothing:
/// the same file changed again in a later request is not brought up again.
pub fn may_stay(fact: &str) -> bool {
    fact.ends_with(NOT_RUN)
}

/// The facts as the model gets them.
pub fn message(facts: &[String]) -> String {
    format!(
        "{OPEN}\nBefore this goes to the person, what Meccha saw happen:\n{}\nIf this means that something in the answer or the files is not right yet, put that right now (work out what was assumed, run what was changed) and then give the person the full answer: they know nothing of this message. If it means nothing here, reply with only OK, and the answer above goes out as it is.\n</what_happened>",
        facts.iter().map(|f| format!("- {f}")).collect::<Vec<_>>().join("\n")
    )
}

/// The reply that leaves the answer as it was.
pub fn stands(reply: &str) -> bool {
    reply.trim().trim_matches(|c: char| !c.is_alphanumeric()).eq_ignore_ascii_case("ok")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn call(id: &str, name: &str, input: Value, result: &str, is_error: bool) -> [Message; 2] {
        [
            Message::assistant_blocks(vec![Block::ToolUse { id: id.into(), name: name.into(), input }]),
            Message::user_blocks(vec![Block::ToolResult { tool_use_id: id.into(), content: result.into(), is_error }]),
        ]
    }

    #[test]
    fn a_finish_is_held_against_what_was_seen() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path();
        std::fs::write(cwd.join("rides.csv"), "a\n").unwrap();
        let since = SystemTime::now() - std::time::Duration::from_secs(60);
        let part = "1\ta\n\n[showing lines 1–97 of 33,523, the most one call returns; use offset=98 to continue]";
        let read = call("1", "Read", json!({"file_path": "/x/rides.csv"}), part, false);
        // Named, there, and never opened; opened for an earlier request.
        let hello = [Message::user_text("How many rides are in rides.csv?".to_string())];
        assert!(facts(cwd, "How many rides are in rides.csv?", &hello, 0, since)[0].contains("nothing opened it"));
        assert!(facts(cwd, "How many rides are in rides.csv?", &read, 2, since).is_empty());
        let got = facts(cwd, "How many rides are in rides.csv?", &read, 0, since);
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(got[0].contains("97 of 33523 lines"));
        // Worked over by a command: nothing to say.
        let mut done = read.to_vec();
        done.extend(call("2", "Bash", json!({"command": "python3 count.py rides.csv"}), "33522", false));
        assert!(facts(cwd, "How many rides are in rides.csv?", &done, 0, since).is_empty());
        // Asked for and not there, made and broken, changed and not run.
        std::fs::write(cwd.join("out.json"), "{\"a\": ").unwrap();
        done.extend(call("3", "Write", json!({"file_path": "count.py", "content": "x"}), "ok", false));
        let got = facts(cwd, "Save it as totals.csv please, with node.js or from www.a.com.", &done, 0, since);
        assert_eq!(got.len(), 3, "{got:?}");
        assert!(got[0].contains("totals.csv") && got[1].starts_with("out.json is not valid JSON") && got[2].starts_with("count.py was changed"));
        done.extend(call("4", "Bash", json!({"command": "python3 count.py"}), "Traceback", true));
        assert!(facts(cwd, "", &done, 0, since).iter().any(|f| f == "The last command failed: python3 count.py"));
        assert!(stands(" OK.\n") && !stands("Okay, so the total is 5"));
    }

    #[test]
    fn words_changed_in_a_program_need_no_run() {
        let dir = tempfile::tempdir().unwrap();
        let since = SystemTime::now() - std::time::Duration::from_secs(60);
        let edit = |old: &str, new: &str, name: &str| facts(dir.path(), "", &call("1", "Edit", json!({"file_path": name, "old_string": old, "new_string": new}), "ok", false), 0, since);
        assert!(edit("def f(a):\n    return a", "def f(a):\n    \"\"\"What a is.\n\n    More.\"\"\"\n    return a", "mod1.py").is_empty());
        assert!(edit("x = 1", "# why one\n\nx = 1", "a.py").is_empty());
        assert!(edit("let x = 1;", "// why one\nlet x = 1;", "a.rs").is_empty());
        assert_eq!(edit("return a", "return a or 0", "mod1.py").len(), 1);
        assert_eq!(edit("int a;", "#define B 1\nint a;", "a.c").len(), 1);
        // A question answered by letting it fail.
        let ran = call("1", "Bash", json!({"command": "python3 -c 'mean([])'"}), "ZeroDivisionError: division by zero", true);
        let says = "ZeroDivisionError: division by zero";
        assert!(shows_a_failure(&ran, says, "It raises a `ZeroDivisionError`."));
        assert!(!shows_a_failure(&ran, says, "It returns 0."));
        let mut fixed = ran.to_vec();
        fixed.extend(call("2", "Write", json!({"file_path": "calc.py", "content": "x"}), "ok", false));
        assert!(!shows_a_failure(&fixed, says, "The ZeroDivisionError is gone."), "after a change it has to be run");
    }

    #[test]
    fn what_was_made_and_never_used_is_said() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path();
        let since = SystemTime::now() - std::time::Duration::from_secs(60);
        let wrote = |id: &str, name: &str, text: &str| { std::fs::write(cwd.join(name), text).unwrap(); call(id, "Write", json!({"file_path": name, "content": text}), "ok", false) };
        let said = |turn: &[Message]| facts(cwd, "", turn, 0, since);
        // A program nobody started; a note is no program.
        let mut turn = wrote("1", "count.py", "print(1)").to_vec();
        turn.extend(wrote("2", "notes.md", "# a"));
        assert_eq!(said(&turn), ["count.py was written or changed, and nothing has run it since."]);
        assert!(may_stay(&said(&turn)[0]) && !may_stay("The last command failed: python3 count.py"));
        turn.extend(call("3", "Bash", json!({"command": "python3 count.py"}), "1", false));
        assert!(said(&turn).is_empty(), "{:?}", said(&turn));
        // A page that takes keys: opened is not tried, tried before the last
        // change is not tried now.
        let mut turn = wrote("1", "index.html", "<script src=game.js></script>").to_vec();
        turn.extend(wrote("2", "game.js", "addEventListener('keydown', go)"));
        assert_eq!(said(&turn), ["index.html was made and never opened."]);
        turn.extend(call("3", "Browser", json!({"action": "navigate", "url": "http://localhost:1/"}), "ok", false));
        assert!(said(&turn)[0].contains("nothing was ever pressed or clicked"), "{:?}", said(&turn));
        turn.extend(call("4", "Browser", json!({"action": "play", "steps": [{"action": "key_hold", "key": "ArrowUp", "seconds": 1}]}), "ok", false));
        assert!(said(&turn).is_empty(), "{:?}", said(&turn));
        turn.extend(wrote("5", "game.js", "addEventListener('keydown', go2)"));
        assert!(said(&turn)[0].ends_with("nothing was tried in it since its last change."), "{:?}", said(&turn));
        turn.extend(call("6", "Bash", json!({"command": "node -e \"require('playwright')\""}), "ok", false));
        assert!(said(&turn).is_empty(), "{:?}", said(&turn));
        // While the work goes on: said once a lot was built and nothing opened.
        let early = |turn: &[Message]| not_opened_yet(cwd, turn.iter());
        let long = "x();\n".repeat(1_200);
        let mut turn = wrote("1", "index.html", "<script src=a.js></script>").to_vec();
        for (id, name) in [("2", "a.js"), ("3", "b.js")] {
            turn.extend(wrote(id, name, &long));
        }
        assert_eq!(early(&turn), None, "a small page is opened soon enough");
        turn.extend(wrote("4", "c.js", &long));
        assert_eq!(early(&turn).unwrap(), "Written and not opened yet: index.html, a.js, b.js, c.js.");
        turn.extend(call("5", "Bash", json!({"command": "python3 -m http.server"}), "ok", false));
        assert!(early(&turn).is_some(), "served is not seen");
        turn.extend(call("6", "Browser", json!({"action": "shot"}), "ok", false));
        assert_eq!(early(&turn), None);
        for (id, name) in [("7", "a.js"), ("8", "a.js"), ("9", "b.js"), ("10", "c.js")] {
            turn.extend(wrote(id, name, &long));
        }
        assert_eq!(early(&turn).unwrap(), "Written since anything was last opened: a.js, b.js, c.js.");
        let turn: Vec<Message> = ["a.py", "b.py", "c.py", "d.py"].iter().flat_map(|n| wrote(n, n, &long)).collect();
        assert_eq!(early(&turn).unwrap(), "Written and not run yet: a.py, b.py, c.py, d.py.");
        // A page to read needs no trying.
        let mut turn = wrote("1", "page.html", "<h1>Hello</h1>").to_vec();
        turn.extend(call("2", "Browser", json!({"action": "navigate", "url": "file:///x/page.html"}), "ok", false));
        assert!(said(&turn).is_empty(), "{:?}", said(&turn));
    }
}
