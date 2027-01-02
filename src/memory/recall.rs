//! Error-keyed recall: when a command fails the way an earlier one did and
//! that earlier failure was resolved (a later fail→pass transition, or a
//! dead end citing it), one factual line with the evidence ids is appended
//! to the failing result, once per error per session. It states what the
//! log shows; it never tells the agent to retry, stop or change course.
//!
//! The signature of a failure is its last error-looking lines with paths
//! cut to file names and numbers and hex masked, hashed. When the hashes
//! differ, a shingle similarity at or above `memory.recallSimilarity`
//! (default 0.8) between the normalized texts still counts as the same
//! error.

use super::episodes::{self, Event};
use super::registers;
use crate::tools::{ToolContext, ToolOutcome};
use regex::Regex;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Clone, Debug, PartialEq)]
pub struct Signature {
    pub hash: String,
    /// The normalized error lines.
    pub text: String,
}

fn error_line() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(error|panick|traceback|exception|fatal|failed|failure|cannot|can't|couldn't|undefined|not found|no such|denied|segmentation|abort|assert|\bE\d{3,4}\b|\bexit status [1-9])").unwrap()
    })
}

fn masks() -> &'static [(Regex, &'static str)] {
    static RE: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    RE.get_or_init(|| {
        vec![
            // Paths keep only their last component.
            (Regex::new(r"(?:[A-Za-z]:)?(?:[\w.~-]*[/\\])+([\w.-]+)").unwrap(), "$1"),
            (Regex::new(r"0x[0-9a-fA-F]+").unwrap(), "#"),
            (Regex::new(r"\b[0-9a-f]{7,}\b").unwrap(), "#"),
            (Regex::new(r"\d+").unwrap(), "#"),
        ]
    })
}

/// Normalize one error line: paths to their file names, numbers and hex
/// to `#`, whitespace collapsed, lower-cased.
pub fn normalize_line(line: &str) -> String {
    let mut text = line.trim().to_string();
    for (re, with) in masks() {
        text = re.replace_all(&text, *with).into_owned();
    }
    text.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// The lines that say what went wrong.
pub fn error_lines(output: &str) -> Vec<String> {
    output.lines().filter(|l| !l.trim_start().starts_with("Exit code:") && error_line().is_match(l)).map(str::to_string).collect()
}

/// The signature of a failed command's output, if it has error lines.
pub fn signature(output: &str) -> Option<Signature> {
    let lines: Vec<String> = error_lines(output)
        .iter()
        .map(|l| normalize_line(&crate::tools::truncate_text(l, 400)))
        .filter(|l| l.len() >= 6)
        .collect();
    if lines.is_empty() {
        return None;
    }
    let mut last: Vec<String> = Vec::new();
    for line in lines.iter().rev() {
        if !last.contains(line) {
            last.push(line.clone());
        }
        if last.len() == 3 {
            break;
        }
    }
    last.reverse();
    let text = last.join("\n");
    Some(Signature { hash: super::content_hash(text.as_bytes()), text })
}

#[derive(Clone, Debug)]
struct Failure {
    id: String,
    ts: String,
    hash: String,
    text: String,
}

/// How far a log was read, and the end of what was read: once it was cleared
/// it may be as long again with other things in it.
#[derive(Default, Clone)]
struct Mark {
    upto: u64,
    end: Vec<u8>,
}

/// So much of the end is kept, more than an event has in common with others.
const END: usize = 512;

#[derive(Default, Clone)]
struct Index {
    read: HashMap<PathBuf, Mark>,
    failures: Vec<Failure>,
    /// failed event id → (fail_to_pass event id, passing event id, command)
    fixed: HashMap<String, (String, String, String)>,
}

static INDEX: Mutex<Option<HashMap<PathBuf, Arc<Index>>>> = Mutex::new(None);

/// The whole lines that came to a log since; `None` when what was read of it
/// is no longer there.
fn since(path: &Path, mark: &Mark) -> Option<Vec<u8>> {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let mut file = std::fs::File::open(path).ok()?;
    file.seek(SeekFrom::Start(mark.upto - mark.end.len() as u64)).ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    let new = bytes.strip_prefix(mark.end.as_slice())?;
    let whole = new.iter().rposition(|b| *b == b'\n').map_or(0, |at| at + 1);
    Some(new[..whole].to_vec())
}

impl Index {
    /// Take in what the logs have that was not read yet. False when something
    /// that was read is gone.
    fn catch_up(&mut self, logs: &[PathBuf]) -> bool {
        let there: HashSet<&PathBuf> = logs.iter().collect();
        if self.read.keys().any(|path| !there.contains(path)) {
            return false;
        }
        for path in logs {
            let mark = self.read.get(path).cloned().unwrap_or_default();
            let long = std::fs::metadata(path).map_or(0, |meta| meta.len());
            if long == mark.upto {
                continue;
            }
            let Some(new) = (long > mark.upto).then(|| since(path, &mark)).flatten() else {
                if mark.upto == 0 {
                    continue;
                }
                return false;
            };
            for event in new.split(|b| *b == b'\n').filter_map(|line| serde_json::from_slice::<Event>(line).ok()) {
                self.note(event);
            }
            let upto = mark.upto + new.len() as u64;
            let mut end = mark.end;
            end.extend_from_slice(&new[new.len().saturating_sub(END)..]);
            end.drain(..end.len().saturating_sub(END));
            self.read.insert(path.clone(), Mark { upto, end });
        }
        true
    }

    fn note(&mut self, event: Event) {
        let field = |name: &str| event.data.get(name).and_then(Value::as_str);
        match event.kind.as_str() {
            "command" => {
                let (Some(hash), Some(text)) = (field("sig"), field("sig_text")) else { return };
                self.failures.push(Failure { id: event.id.clone(), ts: event.ts.clone(), hash: hash.to_string(), text: text.to_string() });
            }
            "fail_to_pass" => {
                let failed = field("failed").unwrap_or("");
                if !failed.is_empty() {
                    self.fixed.insert(failed.to_string(), (event.id.clone(), field("passed").unwrap_or("").to_string(), field("command").unwrap_or("").to_string()));
                }
            }
            _ => {}
        }
    }
}

/// The logs only grow, and every command that fails asks: what was read once
/// is not read again, however long the project has gone on.
fn index(root: &Path) -> Arc<Index> {
    let logs = episodes::logs(root);
    let mut guard = INDEX.lock().unwrap();
    let known = guard.get_or_insert_with(HashMap::new).entry(root.to_path_buf()).or_default();
    if !Arc::make_mut(known).catch_up(&logs) {
        *known = Arc::default();
        Arc::make_mut(known).catch_up(&logs);
    }
    known.clone()
}

fn similar(a: &str, b: &str) -> f64 {
    let (x, y) = (crate::org::discovery::shingles(a), crate::org::discovery::shingles(b));
    if x.is_empty() || y.is_empty() {
        return 0.0;
    }
    x.intersection(&y).count() as f64 / x.union(&y).count() as f64
}

/// The recall line for a failure with this signature, if the log holds an
/// earlier one that was resolved.
pub fn recall_line(root: &Path, sig: &Signature, threshold: f64, of_brain: Vec<registers::DeadEnd>) -> Option<String> {
    let index = index(root);
    let mut dead_ends = registers::dead_ends(root);
    dead_ends.extend(of_brain);
    let matches: Vec<&Failure> = index.failures.iter().filter(|f| f.hash == sig.hash || similar(&f.text, &sig.text) >= threshold).collect();
    // The most recent resolved match.
    for failure in matches.iter().rev() {
        let date = failure.ts.get(..10).unwrap_or("");
        if let Some((_, passed, command)) = index.fixed.get(&failure.id) {
            return Some(format!(
                "[Meccha: seen before: ep:{} failed the same way ({date}); it passed after ep:{passed}: $ {}]",
                failure.id,
                crate::tools::truncate_text(&super::codes::for_another_chat(command), 200)
            ));
        }
        let cite = format!("ep:{}", failure.id);
        if let Some(dead) = dead_ends.iter().rev().find(|d| d.evidence.iter().any(|e| e == &cite)) {
            return Some(format!(
                "[Meccha: seen before: ep:{} failed the same way ({date}); dead end {} cites it: tried {}; failed because {}]",
                failure.id,
                dead.id,
                crate::tools::truncate_text(&super::codes::for_another_chat(&dead.tried), 160),
                crate::tools::truncate_text(&super::codes::for_another_chat(&dead.why), 200)
            ));
        }
    }
    None
}

/// Signature fields for a failed command's episode event.
pub fn episode_fields(output: &str) -> Option<(String, String)> {
    signature(output).map(|s| (s.hash, s.text))
}

/// The recall line for a finished call, at most once per error per agent
/// session. Bash and finished background tasks only.
pub fn error_recall(ctx: &ToolContext, name: &str, input: &Value, outcome: &ToolOutcome) -> Option<String> {
    let failed = match name {
        "Bash" => outcome.is_error || outcome.output.lines().rev().any(|l| l.trim().strip_prefix("Exit code: ").is_some_and(|c| c.trim() != "0")),
        "BashOutput" => outcome.output.lines().next().is_some_and(|l| l.contains(" [exited ") && !l.contains(" [exited 0")),
        _ => false,
    };
    if !failed || input.get("run_in_background").and_then(Value::as_bool).unwrap_or(false) {
        return None;
    }
    let sig = signature(&outcome.output)?;
    let threshold = ctx.runtime.loaded.settings.memory.limits().recall_similarity;
    let line = recall_line(&super::project_root(&ctx.cwd), &sig, threshold, crate::brain::tool::dead_ends(ctx))?;
    ctx.state.memory.deliver_once(&ctx.session_id, &format!("sig:{}", sig.hash)).then_some(line)
}

/// Events with failure signatures, for tests and tools.
pub fn failures_logged(root: &Path) -> usize {
    episodes::read_all(root).iter().filter(|e: &&Event| e.data.get("sig").is_some()).count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::execute_tool;
    use serde_json::json;

    #[test]
    fn signatures_ignore_paths_numbers_and_noise() {
        let a = signature("Compiling x\nerror[E0432]: unresolved import `crate::foo` at /home/a/proj/src/lib.rs:12:5\nwarning: unused\n\nExit code: 101").unwrap();
        let b = signature("Compiling y\nerror[E0432]: unresolved import `crate::foo` at /tmp/other/src/lib.rs:99:1\nExit code: 101").unwrap();
        assert_eq!(a.hash, b.hash, "{a:?} {b:?}");
        assert!(a.text.contains("lib.rs:#:#"), "{}", a.text);
        assert!(signature("all good\nExit code: 1").is_none());
        let c = signature("thread 'main' panicked at src/main.rs:3:5:\nindex out of bounds: the len is 3 but the index is 7").unwrap();
        assert!(c.text.contains("panicked"));
    }

    #[tokio::test]
    async fn a_failure_fixed_before_is_recalled_once_with_its_evidence() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = crate::tools::tests::test_context(dir.path());
        // Session one: fails, then the same command passes.
        let fail = "error: linker `cc` not found at /usr/bin/cc-wrap\n\nExit code: 1";
        crate::memory::observe_tool(&ctx, "Bash", &json!({"command": "cargo build --release"}), &ToolOutcome::err(fail));
        crate::memory::observe_tool(&ctx, "Bash", &json!({"command": "cargo build --release"}), &ToolOutcome::ok("Finished\n\nExit code: 0"));
        let root = crate::memory::project_root(dir.path());
        assert_eq!(failures_logged(&root), 1);
        // A later session hits the same error (different path): one line,
        // with the ids, and no advice.
        let mut later = crate::tools::tests::test_context(dir.path());
        later.session_id = "second-session".into();
        let out = execute_tool(&later, "Bash", &json!({"command": "printf 'error: linker `cc` not found at /opt/tools/cc-wrap\\n'; exit 1"})).await;
        let line = out.output.lines().find(|l| l.starts_with("[Meccha: seen before:")).unwrap_or_else(|| panic!("{}", out.output)).to_string();
        assert!(line.contains("failed the same way") && line.contains("it passed after ep:") && line.ends_with("$ cargo build --release]"), "{line}");
        assert!(!line.to_lowercase().contains("try") && !line.to_lowercase().contains("should"), "{line}");
        let again = execute_tool(&later, "Bash", &json!({"command": "printf 'error: linker `cc` not found at /srv/cc-wrap\\n'; exit 1"})).await;
        assert!(!again.output.contains("[Meccha: seen before:"), "once per session: {}", again.output);
        // An unrelated failure recalls nothing.
        let other = execute_tool(&later, "Bash", &json!({"command": "printf 'error: disk quota exceeded\\n'; exit 1"})).await;
        assert!(!other.output.contains("[Meccha: seen before:"));
    }

    #[test]
    fn only_what_came_to_the_logs_is_read_and_what_was_cleared_is_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join(".meccha/memory");
        let mem = crate::memory::SessionMemory::default();
        let fails = |what: &str| {
            let sig = signature(&format!("error: {what} went wrong")).unwrap();
            let mut event = Event::new("command", format!("$ {what}"));
            event.data = json!({"command": what, "ok": false, "sig": sig.hash, "sig_text": sig.text});
            episodes::append_at(&root, "s1", &mem, event).unwrap()
        };
        let known = || index(&root).failures.iter().map(|f| f.id.clone()).collect::<Vec<_>>();
        assert!(known().is_empty());
        let first = fails("alpha");
        assert_eq!(known(), [first.clone()]);
        let second = fails("beta");
        assert_eq!(known(), [first, second], "each once");
        let log = episodes::logs(&root).pop().unwrap();
        let read = index(&root).read[&log].upto;
        assert_eq!(read, std::fs::metadata(&log).unwrap().len());
        // A line that is still being written waits for its end.
        use std::io::Write as _;
        std::fs::File::options().append(true).open(&log).unwrap().write_all(b"{\"kind\":\"comm").unwrap();
        assert_eq!((known().len(), index(&root).read[&log].upto), (2, read));
        // Cleared, and longer again than before with other things in it.
        std::fs::remove_file(&log).unwrap();
        let after: Vec<String> = ["gamma", "delta", "epsilon", "zeta"].iter().map(|what| fails(what)).collect();
        assert!(std::fs::metadata(&log).unwrap().len() > read);
        assert_eq!(known(), after);
    }

    #[test]
    fn a_dead_end_citing_the_failure_is_recalled() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join(".meccha/memory");
        let mem = crate::memory::SessionMemory::default();
        let mut event = Event::new("command", "$ make\nerror: libfoo.so: cannot open shared object file");
        let sig = signature("error: libfoo.so: cannot open shared object file").unwrap();
        event.data = json!({"command": "make", "exit": 2, "ok": false, "sig": sig.hash, "sig_text": sig.text});
        let id = episodes::append_at(&root, "s1", &mem, event).unwrap();
        registers::dead_end(&root, "static linking", "libfoo has no static build", &[format!("ep:{id}")], "main", crate::memory::Trust::Trusted).unwrap();
        let near = Signature { hash: "other".into(), text: sig.text.clone() };
        let line = recall_line(&root, &near, 0.8, Vec::new()).unwrap();
        assert!(line.contains(&format!("ep:{id} failed the same way")) && line.contains("dead end d1 cites it: tried static linking"), "{line}");
    }
}
