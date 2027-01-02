//! What an earlier run of a command says about the next one.
//!
//! How long it took is how long it will take, which is worth knowing before
//! it is waited for. And a check that comes out differently although nothing
//! was changed in between tells about chance or timing, not about the work:
//! without being told, a model mends the work against it for as long as its
//! time lasts.
//!
//! What is still wrong after several changes ([`Stuck`]) is told with where
//! they were made: whoever mends the same place again and again has taken for
//! granted that the cause is there, and does not see it as a guess.
//!
//! The same for every other call ([`Calls`]): one that was made before and
//! brings what it brought before is a circle. An agent cannot see it, least
//! of all once the earlier calls have left its context. It is told, and
//! decides by itself what to do differently.

use crate::last_word::changed;
use regex::Regex;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime};

struct Ran {
    command: String,
    took: Duration,
    failed: bool,
    lines: Vec<String>,
    ended: SystemTime,
    /// The acts that had changed something by then.
    acts: u64,
}

/// Remarks nobody has measured yet with a real model. They stay silent until
/// a number says that they are worth their place.
const UNMEASURED: &[&str] = &["reason", "stuck"];

/// Whether a remark is left out, to measure what it is good for
/// (`scripts/remarks.mjs`): `MECCHA_NO_REMARK=asked` takes one away,
/// `MECCHA_TRY_REMARK=reason,stuck` brings one that is not measured yet.
pub fn left_out(remark: &str) -> bool {
    let names = |var: &str| std::env::var(var).is_ok_and(|all| all.split(',').any(|one| one.trim() == remark));
    names("MECCHA_NO_REMARK") || (!cfg!(test) && UNMEASURED.contains(&remark) && !names("MECCHA_TRY_REMARK"))
}

#[derive(Default)]
struct Inner {
    /// The last run of each command.
    ran: Vec<Ran>,
    acts: u64,
    /// The latest of those acts, when it was a command.
    last: String,
    /// Commands already said to come out by chance.
    told: Vec<String>,
}

#[derive(Default)]
pub struct Runs(Mutex<Inner>);

/// How long a command will take, by an earlier run.
#[derive(Clone, Debug, PartialEq)]
pub struct Expected {
    pub took: Duration,
    /// The numbers that differ, when it was not quite the same command.
    pub grown: Option<(String, String)>,
}

impl Expected {
    pub fn text(&self) -> String {
        let took = crate::clock::say(self.took);
        match &self.grown {
            Some((old, new)) => format!("by the earlier run with {old}, {new} takes about {took} if the time grows with it"),
            None => format!("the same command took {took} before"),
        }
    }
}

fn plain(command: &str) -> String {
    command.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A command as its words and its numbers.
fn numbers(command: &str) -> (String, Vec<String>) {
    let (mut words, mut all, mut now) = (String::new(), Vec::new(), String::new());
    for c in command.chars().chain(['\0']) {
        if c.is_ascii_digit() {
            now.push(c);
            continue;
        }
        if !now.is_empty() {
            words.push('#');
            all.push(std::mem::take(&mut now));
        }
        words.push(c);
    }
    (words, all)
}

/// A line without what differs from run to run of the same thing: times,
/// speeds and shares. Numbers in a row are none of these: a board, a list.
fn steady(line: &str) -> String {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"\d+[.,:]\d[\d.,:]*|\b\d+\s?(?:ms|us|ns|µs|s|sec|m|h|fps|%|[KMG]i?B)\b|0x[0-9a-f]+").unwrap());
    let list = |n: &str| n.split(',').count() > 2 && n.split(',').skip(1).any(|part| part.len() != 3);
    let out = re.replace_all(line.trim(), |found: &regex::Captures| if list(&found[0]) { found[0].to_string() } else { "#".to_string() });
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl Runs {
    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Something other than a command changed files.
    pub fn acted(&self) {
        let mut inner = self.inner();
        inner.acts += 1;
        inner.last.clear();
    }

    /// How many acts have changed something so far.
    pub fn acts(&self) -> u64 {
        self.inner().acts
    }

    pub fn expected(&self, command: &str) -> Option<Expected> {
        let command = plain(command);
        let inner = self.inner();
        if let Some(same) = inner.ran.iter().rev().find(|r| r.command == command) {
            return Some(Expected { took: same.took, grown: None });
        }
        let (words, new) = numbers(&command);
        inner.ran.iter().rev().find_map(|r| {
            let (other, old) = numbers(&r.command);
            if other != words || old.len() != new.len() {
                return None;
            }
            let mut differ = old.iter().zip(&new).filter(|(a, b)| a != b);
            let (a, b) = differ.next().filter(|_| differ.next().is_none())?;
            let times = b.parse::<f64>().ok()? / a.parse::<f64>().ok().filter(|a| *a > 0.0)?;
            (times > 1.0 && times < 1e6).then(|| Expected { took: r.took.mul_f64(times), grown: Some((a.clone(), b.clone())) })
        })
    }

    /// Keep how a run went. `Some` when it came out differently than the
    /// same command did before, with nothing changed in between.
    pub fn note(&self, cwd: &Path, command: &str, reads: bool, took: Duration, failed: bool, output: &str) -> Option<String> {
        let command = plain(command);
        let lines: Vec<String> = output.lines().map(steady).filter(|l| !l.is_empty()).take(400).collect();
        let mut inner = self.inner();
        let before = inner.ran.iter().position(|r| r.command == command).map(|at| inner.ran.remove(at));
        if !reads && inner.last != command {
            inner.acts += 1;
            inner.last = command.clone();
        }
        let acts = inner.acts;
        let news = before.filter(|b| b.acts == acts && !inner.told.contains(&command)).and_then(|b| {
            let words = differs(&b, failed, &lines)?;
            // Only a check of something: a program of the work, or a test suite.
            let named = command.split(|c: char| c.is_whitespace() || "\"'`;|&()<>=".contains(c)).any(|w| is_program(w) && cwd.join(w).is_file());
            if !named && !crate::evidence::is_test_command(&command) || crate::config::is_home_or_above(cwd) || changed(cwd, b.ended).iter().any(|p| is_program(&p.to_string_lossy())) {
                return None;
            }
            Some(format!("[The same command on the same code came out differently: {words}. So this check hangs on chance or timing (a seed, a clock, a wait, how busy the machine is), and says nothing about your last change. Make it certain first (a fixed seed, a clock of its own, or a count over many runs), or leave it, say so and go on; do not mend the work against it.]"))
        });
        if news.is_some() {
            inner.told.push(command.clone());
        }
        inner.ran.push(Ran { command, took, failed, lines, ended: SystemTime::now(), acts });
        news
    }
}

/// One finished call, as [`Calls`] looks at it.
pub struct Call<'a> {
    pub name: &'a str,
    pub input: &'a serde_json::Value,
    pub output: &'a str,
    /// The picture that came with it.
    pub picture: Option<&'a str>,
    pub failed: bool,
    pub reads: bool,
    pub took: Duration,
    /// [`Runs::acts`] before it began and once it was done: what it did
    /// itself is nothing that was done in between.
    pub acts: (u64, u64),
}

struct Before {
    /// How often it brought this same outcome, the last time included.
    times: usize,
    outcome: u64,
    acts: u64,
    failed: bool,
}

/// What fails, and what was changed since without ridding it of anything.
#[derive(Default)]
struct Stuck {
    faults: BTreeSet<String>,
    /// How many times it was changed and all of it still failed.
    outlasted: usize,
    /// Where something was changed since the last run, and since it stands.
    changed: Vec<String>,
    places: BTreeSet<String>,
    told: HashSet<String>,
}

/// So many changes that brought nothing are said.
const OUTLASTED: usize = 3;

/// The lines of an output that say what is wrong, as `(what is steady, the
/// line)`: not the ones that only count, or say that something was wrong.
fn faults(output: &str) -> Vec<(String, String)> {
    static WRONG: OnceLock<Regex> = OnceLock::new();
    static ONLY: OnceLock<Regex> = OnceLock::new();
    static SIGNS: OnceLock<Regex> = OnceLock::new();
    let wrong = WRONG.get_or_init(|| Regex::new(r"(?i)\w*(?:error|exception)\b|\bfail(?:s|ed|ure)?\b|\bpanicked\b|\bassert|\bexpected\b|\bmismatch|\bdiffers?\b|\bmissing\b|\bnot (?:found|equal|match|allowed|defined)|\bshould (?:be|have)\b|\binvalid\b|\bwrong\b|\bfehl(?:er|t)|^\s*(?:not ok|[✗✘✖×])").unwrap());
    let only = ONLY.get_or_init(|| Regex::new(r"(?i)^\s*(?:npm (?:err|error)|make(?:\[\d+\])?:|exit code|[=\-\s]*\d+ (?:tests? |checks? |errors?|fail))|could not compile|previous errors?|aborting|see above|tests? result|exit(?:ed)? (?:with )?(?:code|status)").unwrap());
    let signs = SIGNS.get_or_init(|| Regex::new(r"\x1b\[[0-9;]*[A-Za-z]").unwrap());
    let mut out: Vec<(String, String)> = Vec::new();
    for line in signs.replace_all(output, "").lines() {
        if line.len() > 600 || !wrong.is_match(line) || only.is_match(line) {
            continue;
        }
        let words: Vec<String> = line.to_lowercase().split(|c: char| !c.is_alphabetic() && c != '_').filter(|w| !w.is_empty()).map(str::to_string).collect();
        // An `AssertionError` alone names nothing.
        if words.iter().filter(|w| w.chars().count() > 2 && !wrong.is_match(w)).collect::<HashSet<_>>().len() < 2 {
            continue;
        }
        let steady = words.join(" ");
        if !out.iter().any(|(s, _)| *s == steady) {
            out.push((steady, line.split_whitespace().collect::<Vec<_>>().join(" ")));
        }
    }
    out
}

impl Stuck {
    /// Something was changed, in `place`.
    fn change(&mut self, place: String) {
        if !self.faults.is_empty() {
            self.changed.push(place);
        }
    }

    /// A check came out with this.
    fn checked(&mut self, output: &str, failed: bool) -> Option<String> {
        let found = faults(output);
        if found.is_empty() {
            if !failed {
                *self = Stuck { told: std::mem::take(&mut self.told), ..Stuck::default() };
            }
            return None;
        }
        let now: BTreeSet<String> = found.iter().map(|f| f.0.clone()).collect();
        let changed = std::mem::take(&mut self.changed);
        if self.faults.is_empty() || !self.faults.is_subset(&now) {
            // Another thing, or something of it is gone: that is getting on.
            *self = Stuck { faults: now, told: std::mem::take(&mut self.told), ..Stuck::default() };
            return None;
        }
        if changed.is_empty() {
            return None;
        }
        self.outlasted += 1;
        self.places.extend(changed);
        let (steady, line) = found.into_iter().find(|f| self.faults.contains(&f.0))?;
        if self.outlasted < OUTLASTED || !self.told.insert(steady) || left_out("stuck") {
            return None;
        }
        let line: String = line.chars().take(160).collect();
        let places: Vec<&str> = self.places.iter().map(String::as_str).collect();
        let places = match places[..] {
            [one] => format!("all in {one}"),
            _ if places.len() < 5 => format!("in {}", places.join(", ")),
            _ => format!("in {} places", places.len()),
        };
        Some(format!("`{line}` has outlasted {} changes, {places}, and nothing else that failed went away with them. So what they all took for granted is not shown yet. Test that by itself, with the smallest thing that could prove it wrong, before the next change; if it holds, take another way.", self.outlasted))
    }
}

#[derive(Default)]
struct Agent {
    stuck: Stuck,
    calls: HashMap<u64, Before>,
    failures: HashSet<u64>,
    /// How many of the latest calls in a row brought nothing new.
    barren: usize,
}

/// The calls of every agent of a session, and what they brought.
#[derive(Default)]
pub struct Calls(Mutex<HashMap<String, Agent>>);

/// From this many times on, the same call with the same result is said.
const TOLD_FROM: usize = 3;
/// So many calls in a row that brought nothing new are standing still.
pub const BARREN: usize = 12;
/// A call that took longer was a way to wait, which is no circle.
const A_WAIT: Duration = Duration::from_secs(10);
/// A result shorter than this says too little about what is there to tell
/// that an act changed nothing.
const TELLS: usize = 200;
const KEPT_CALLS: usize = 4_000;

/// Waiting, and keeping one's own books: the same again is what they are for.
fn keeps_books(name: &str) -> bool {
    matches!(name, "BashOutput" | "AgentWait" | "Tell" | "Wait" | "Monitor" | "ContextStatus" | "Handoff" | "TodoWrite" | "TaskCreate" | "TaskUpdate" | "TaskGet" | "TaskList" | "GoalUpdate" | "Talk" | "AskUserQuestion")
}

pub(crate) fn hash(of: impl Hash) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    of.hash(&mut hasher);
    hasher.finish()
}

/// Where a call changed something of the work.
fn place(call: &Call) -> Option<String> {
    match call.name {
        "Write" | "Edit" | "MultiEdit" | "SymbolEdit" | "NotebookEdit" => {
            let path = ["file_path", "notebook_path", "path"].iter().find_map(|k| call.input[*k].as_str())?;
            Some(path.rsplit(['/', '\\']).next().unwrap_or(path).to_string())
        }
        "Bash" => {
            static IN_PLACE: OnceLock<Regex> = OnceLock::new();
            let changes = IN_PLACE.get_or_init(|| Regex::new(r"\b(?:sed|perl)\s+(?:-\w+\s+)*-\w*i|\b(?:git (?:apply|checkout|restore|revert)|patch)\b").unwrap());
            let command = call.input["command"].as_str()?;
            changes.is_match(command).then(|| "a file changed by a command".to_string())
        }
        _ => None,
    }
}

impl Calls {
    fn agent<T>(&self, session: &str, with: impl FnOnce(&mut Agent) -> T) -> T {
        with(self.0.lock().unwrap_or_else(|p| p.into_inner()).entry(session.to_string()).or_default())
    }

    /// How many of its latest calls in a row brought nothing new.
    pub fn barren(&self, session: &str) -> usize {
        self.agent(session, |a| a.barren)
    }

    /// It begins another way.
    pub fn begin_again(&self, session: &str) {
        self.agent(session, |a| a.barren = 0);
    }

    /// What it had seen went out of its context: looking again is no circle.
    /// What failed would fail again.
    pub fn forget_looks(&self, session: &str) {
        self.agent(session, |a| {
            a.calls.retain(|_, before| before.failed);
            a.barren = 0;
        });
    }

    /// Keep what a call brought. `Some`: what the agent should know about it.
    pub fn note(&self, session: &str, call: &Call) -> Option<String> {
        if keeps_books(call.name) {
            return None;
        }
        let mut input = call.input.clone();
        if let Some(fields) = input.as_object_mut() {
            // Words about the call, not the call.
            fields.retain(|key, _| !matches!(key.as_str(), "description" | "timeout"));
        }
        let words: Vec<String> = call.output.lines().take(400).map(steady).filter(|l| !l.is_empty()).collect();
        let outcome = hash((call.failed, words, call.output.lines().skip(400).map(hash).collect::<Vec<_>>(), call.picture));
        let writes = matches!(call.name, "Write" | "Edit" | "MultiEdit" | "SymbolEdit" | "NotebookEdit");
        // What an act brought shows in a picture, a page of text, or a failure.
        let tells = call.failed || call.reads || writes || call.name == "Bash" || call.picture.is_some() || call.output.len() >= TELLS;
        let (times, untouched, barren, stuck) = self.agent(session, |agent| {
            // A test whose output goes through `tail` ends well in any case.
            let stuck = if call.name == "Bash" && (call.failed || call.input["command"].as_str().is_some_and(crate::evidence::is_test_command)) {
                agent.stuck.checked(call.output, call.failed)
            } else {
                if let Some(place) = place(call).filter(|_| !call.failed) {
                    agent.stuck.change(place);
                }
                None
            };
            if agent.calls.len() >= KEPT_CALLS {
                agent.calls.retain(|_, before| before.times > 1);
            }
            let before = agent.calls.entry(hash((call.name, input.to_string()))).or_insert(Before { times: 0, outcome, acts: call.acts.0, failed: call.failed });
            let untouched = before.acts == call.acts.0;
            before.times = if before.outcome == outcome { before.times + 1 } else { 1 };
            (before.outcome, before.acts, before.failed) = (outcome, call.acts.1, call.failed);
            let times = before.times;
            let known = call.failed && !agent.failures.insert(outcome);
            if known || times > 1 && tells {
                if call.failed || call.took < A_WAIT {
                    agent.barren += 1;
                }
            } else {
                agent.barren = 0;
            }
            (times, untouched, agent.barren, stuck)
        });
        let mut said = String::new();
        if times >= TOLD_FROM && tells && (call.failed || call.took < A_WAIT) {
            // A check that goes well again after a change is as it should be.
            let good_again = call.name == "Bash" && !call.failed && !untouched;
            if call.failed && !untouched {
                // Once: what was heard and left was judged.
                if times == TOLD_FROM {
                    said = format!("It has failed {times} times now in the same way, and what was done in between made no difference to it: the cause was not there.");
                }
            } else if writes && !call.failed {
                said = format!("The same change, {times} times now: what it changes does not stay, or was there already. Decide which state is the right one, and why, before the next.");
            } else if !good_again && (call.reads || untouched) {
                said = format!("The same call, {times} times now, with the same result each time and nothing changed in between: once more will say the same.");
            } else if !good_again {
                said = format!("The same call, {times} times now, with the same result each time: it brings about nothing here.");
            }
        }
        if let Some(stuck) = stuck {
            said = stuck;
        }
        if barren > 0 && barren % BARREN == 0 {
            if !said.is_empty() {
                said.push(' ');
            }
            said.push_str(&format!("The last {barren} calls brought nothing that was not known already. Say to yourself what you are missing and which other way there is to it; if only the person can give it, ask them."));
        }
        (!said.is_empty()).then(|| format!("[Meccha: {said}]"))
    }
}

/// What weight an objection against ending has.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Weight {
    /// It says something new, or something was done about it since.
    New,
    /// The same again, and nothing was done in between.
    Same,
    /// The same once more after that was said.
    Stands,
}

/// What was raised against ending a turn: by a hook, or by a form that the
/// answer must have. It counts for as long as it brings something new, and is
/// never passed over without a word.
#[derive(Default)]
pub struct Objections(Vec<(String, u64, bool)>);

impl Objections {
    pub fn any(&self) -> bool {
        !self.0.is_empty()
    }

    /// `acts`: how much was done by now.
    pub fn raise(&mut self, what: &str, acts: u64) -> Weight {
        let what = what.lines().map(steady).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n");
        match self.0.iter_mut().find(|o| o.0 == what) {
            Some(before) if before.1 == acts => {
                if std::mem::replace(&mut before.2, true) {
                    Weight::Stands
                } else {
                    Weight::Same
                }
            }
            Some(before) => {
                (before.1, before.2) = (acts, false);
                Weight::New
            }
            None => {
                self.0.push((what, acts, false));
                Weight::New
            }
        }
    }
}

/// In what words two runs differ, if they do: one failed, or a few lines of
/// the same report read otherwise.
fn differs(before: &Ran, failed: bool, lines: &[String]) -> Option<String> {
    let clip = |l: &str| l.chars().take(120).collect::<String>();
    let mut other = before.lines.iter().zip(lines).filter(|(a, b)| a != b);
    let first = other.next();
    let said = first.map(|(a, b)| format!("before `{}`, now `{}`", clip(a), clip(b)));
    if before.failed != failed {
        let how = |f: bool| if f { "it failed" } else { "it went well" };
        return Some(format!("before {}, now {}{}", how(before.failed), how(failed), said.map(|s| format!(" ({s})")).unwrap_or_default()));
    }
    // Another report altogether is another matter.
    let many = other.count() + 1;
    said.filter(|_| before.lines.len() == lines.len() && many * 3 <= lines.len().max(3))
}

/// What runs when somebody starts it.
fn is_program(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, e)| matches!(e.to_ascii_lowercase().as_str(), "py" | "sh" | "bash" | "ps1" | "rb" | "pl" | "php" | "lua" | "js" | "mjs" | "cjs" | "ts" | "tsx" | "jsx" | "r" | "jl" | "go" | "rs" | "c" | "cc" | "cpp" | "java" | "kt" | "swift" | "cs"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_board_is_another_result_and_another_time_is_not() {
        assert_ne!(steady(r#"{"b":"[[0,0,0],[2,0,1]]"}"#), steady(r#"{"b":"[[0,0,0],[2,1,1]]"}"#));
        assert_eq!(steady("3 passed, 1,234,567 bytes in 0.41s"), steady("3 passed, 1,234,999 bytes in 0.47s"));
    }

    #[test]
    fn a_check_that_comes_out_by_chance_is_said_once() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("test.js"), "x").unwrap();
        std::thread::sleep(Duration::from_millis(1_100));
        let runs = Runs::default();
        let run = |command: &str, failed: bool, out: &str| runs.note(dir.path(), command, false, Duration::from_secs(2), failed, out);
        assert_eq!(run("node test.js", false, "walls ok 12 ms\ndrain ok\n3 passed (0.41s)"), None);
        // Only the times differ.
        assert_eq!(run("node test.js", false, "walls ok 15 ms\ndrain ok\n3 passed (0.47s)"), None);
        let said = run("node  test.js", false, "walls ok 12 ms\ndrain FAIL\n3 passed (0.41s)").unwrap();
        assert!(said.contains("before `drain ok`, now `drain FAIL`"), "{said}");
        assert_eq!(run("node test.js", true, "walls ok 12 ms\ndrain ok\n3 passed (0.41s)"), None, "said once");
    }

    #[test]
    fn a_change_in_between_explains_the_difference() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("test.js"), "x").unwrap();
        std::thread::sleep(Duration::from_millis(1_100));
        let runs = Runs::default();
        let run = |command: &str, failed: bool| runs.note(dir.path(), command, false, Duration::from_secs(2), failed, "x");
        run("node test.js", true);
        run("npm install left-pad", false);
        assert_eq!(run("node test.js", false), None);
        runs.acted();
        assert_eq!(run("node test.js", true), None);
        // Reading in between changes nothing; a command that checks nothing
        // of the work may come out as it likes.
        runs.note(dir.path(), "cat test.js", true, Duration::from_secs(1), false, "x");
        assert!(run("node test.js", false).unwrap().contains("before it failed, now it went well"));
        run("curl localhost:1", true);
        assert_eq!(run("curl localhost:1", false), None);
        // Changed by somebody else.
        run("node test.js", false);
        let runs2 = Runs::default();
        runs2.note(dir.path(), "node test.js", false, Duration::from_secs(1), false, "x");
        std::thread::sleep(Duration::from_millis(1_100));
        std::fs::write(dir.path().join("test.js"), "y").unwrap();
        assert_eq!(runs2.note(dir.path(), "node test.js", false, Duration::from_secs(1), true, "x"), None);
    }

    #[test]
    fn an_agent_hears_that_it_goes_in_circles() {
        let calls = Calls::default();
        let note = |name: &str, input: serde_json::Value, output: &str, failed: bool, acts: u64| {
            calls.note("s", &Call { name, input: &input, output, picture: None, failed, reads: name == "Grep", took: Duration::ZERO, acts: (acts, acts) })
        };
        // The same search.
        let grep = || note("Grep", serde_json::json!({"pattern": "omega"}), "No matches found under .", false, 0);
        assert_eq!((grep(), grep()), (None, None));
        assert!(grep().unwrap().contains("The same call, 3 times now, with the same result each time and nothing changed in between"));
        assert_eq!(calls.barren("s"), 2);
        // Another agent's calls are its own.
        assert_eq!(calls.barren("t"), 0);
        // The same change there and back.
        let edit = |to: &str| note("Edit", serde_json::json!({"new_string": to}), &format!("Updated one.txt to {to}"), false, 0);
        assert_eq!((edit("a"), edit("b"), edit("a"), edit("b")), (None, None, None, None));
        assert!(edit("a").unwrap().contains("The same change, 3 times now"));
        // A failure that what was done in between does not touch.
        let check = |failed: bool, acts: u64| note("Bash", serde_json::json!({"command": "make", "description": format!("try {acts}")}), "error: x\nin 0.4s", failed, acts);
        assert_eq!((check(true, 1), check(true, 2)), (None, None));
        assert!(check(true, 3).unwrap().contains("failed 3 times now in the same way"));
        // Nothing was done in between but the same call itself.
        let slip = |acts: u64| calls.note("u", &Call { name: "Edit", input: &serde_json::json!({"old_string": "x"}), output: "old_string was not found", picture: None, failed: true, reads: false, took: Duration::ZERO, acts: (acts, acts + 1) });
        assert_eq!((slip(0), slip(1)), (None, None));
        assert!(slip(2).unwrap().contains("3 times now, with the same result each time and nothing changed in between"));
        // A check that goes well after every change says nothing.
        for acts in 4..12 {
            assert_eq!(check(false, acts), None);
        }
        // What it saw before a compaction it may look at again; what failed
        // has failed.
        assert_eq!(check(true, 12), None);
        calls.forget_looks("s");
        assert_eq!((grep(), grep(), check(true, 13)), (None, None, None));
        assert!(check(true, 14).unwrap().contains("failed 3 times now"));
        // Something new, and it begins to count from there.
        assert_eq!(note("Grep", serde_json::json!({"pattern": "alpha"}), "a.txt:1", false, 12), None);
        assert_eq!(calls.barren("s"), 0);
    }

    /// What an agent hears while it runs a check and changes `file` in between.
    fn mends(outputs: &[&str], files: &[&str]) -> Vec<Option<String>> {
        let calls = Calls::default();
        let mut acts = 0;
        outputs.iter().enumerate().map(|(at, output)| {
            if at > 0 {
                let input = serde_json::json!({"file_path": format!("/w/{}", files[(at - 1) % files.len()]), "new_string": at});
                calls.note("s", &Call { name: "Edit", input: &input, output: "Updated", picture: None, failed: false, reads: false, took: Duration::ZERO, acts: (acts, acts + 1) });
                acts += 1;
            }
            let input = serde_json::json!({"command": "sh check.sh"});
            calls.note("s", &Call { name: "Bash", input: &input, output, picture: None, failed: !output.is_empty(), reads: false, took: Duration::ZERO, acts: (acts, acts) })
        }).collect()
    }

    #[test]
    fn what_outlasts_several_changes_is_told_with_where_they_were() {
        // The numbers differ each time, the fault is the same.
        let wrong = ["FAILED test_cart.py::test_total - assert 41 == 45\n1 failed in 0.1s", "FAILED test_cart.py::test_total - assert 43 == 45\n1 failed in 0.2s", "FAILED test_cart.py::test_total - assert 47 == 45\n1 failed", "FAILED test_cart.py::test_total - assert 44 == 45\n1 failed", "FAILED test_cart.py::test_total - assert 40 == 45\n1 failed", "FAILED test_cart.py::test_total - assert 39 == 45\n1 failed"];
        let heard = mends(&wrong, &["cart.py"]);
        assert_eq!(heard[..3], [None, None, None]);
        let said = heard[3].as_deref().unwrap();
        assert!(said.contains("test_total - assert 44 == 45` has outlasted 3 changes, all in cart.py"), "{said}");
        assert_eq!(heard[4..], [None, None], "once");
        // Another field, another place each time, and another language.
        let books = ["Fehler: Summe der Einnahmen 812,40 statt 902,40", "Fehler: Summe der Einnahmen 800,00 statt 902,40", "Fehler: Summe der Einnahmen 812,40 statt 902,40", "Fehler: Summe der Einnahmen 811,40 statt 902,40"];
        assert!(mends(&books, &["mai.csv", "regeln.txt"])[3].as_deref().unwrap().contains("in mai.csv, regeln.txt"));
    }

    #[test]
    fn a_test_behind_a_pipe_counts_as_well() {
        let calls = Calls::default();
        let mut heard = None;
        for at in 0..4u64 {
            let input = serde_json::json!({"command": "pytest -q 2>&1 | tail -5"});
            let output = format!("FAILED test_tax.py::test_round - assert {at} == 9\n1 failed");
            heard = calls.note("s", &Call { name: "Bash", input: &input, output: &output, picture: None, failed: false, reads: false, took: Duration::ZERO, acts: (at, at) });
            let input = serde_json::json!({"file_path": "tax.py", "new_string": at});
            calls.note("s", &Call { name: "Edit", input: &input, output: "Updated", picture: None, failed: false, reads: false, took: Duration::ZERO, acts: (at, at + 1) });
        }
        assert!(heard.unwrap().contains("has outlasted 3 changes, all in tax.py"));
    }

    #[test]
    fn work_that_gets_on_hears_nothing() {
        // One fault after the other goes; the last was there all the time.
        let left = |n: usize| (n..8).map(|i| format!("FAILED test_{} - assert wrong_{}", ["a", "b", "c", "d", "e", "f", "g", "h"][i], ["a", "b", "c", "d", "e", "f", "g", "h"][i])).collect::<Vec<_>>().join("\n");
        let outputs: Vec<String> = (0..9).map(left).collect();
        assert!(mends(&outputs.iter().map(String::as_str).collect::<Vec<_>>(), &["a.py"]).iter().all(Option::is_none));
        // A script gets further with every change.
        let further = ["Error: no column price in sales.csv", "Error: no column day in sales.csv", "ValueError: cannot read the date of row nine", "TypeError: cannot add text and number in total", ""];
        assert!(mends(&further, &["read.py"]).iter().all(Option::is_none));
        // Only the lines that count and close are the same.
        let closing = ["error[E0308]: mismatched types in shop\nerror: could not compile `shop` due to 1 previous error", "error[E0425]: cannot find value price in this scope\nerror: could not compile `shop` due to 1 previous error", "error[E0382]: borrow of moved value basket\nerror: could not compile `shop` due to 1 previous error", "error[E0599]: no method named sum found for basket\nerror: could not compile `shop` due to 1 previous error"];
        assert!(mends(&closing, &["a.rs"]).iter().all(Option::is_none));
    }

    #[test]
    fn standing_still_is_said_whatever_the_calls_are() {
        let calls = Calls::default();
        let mut said = Vec::new();
        for i in 0..2 * BARREN + 2 {
            let command = ["ls", "cat a"][i % 2];
            let input = serde_json::json!({"command": command});
            said.extend(calls.note("s", &Call { name: "Bash", input: &input, output: command, picture: None, failed: false, reads: true, took: Duration::ZERO, acts: (0, 0) }).filter(|s| s.contains("brought nothing that was not known")));
        }
        assert_eq!(said.len(), 2, "{said:?}");
        // Asking again is how one waits; a click that shows a new page is none.
        let input = serde_json::json!({"command": "sleep 30; ls"});
        calls.begin_again("s");
        for _ in 0..20 {
            assert_eq!(calls.note("s", &Call { name: "Bash", input: &input, output: "", picture: None, failed: false, reads: false, took: Duration::from_secs(30), acts: (0, 0) }), None);
        }
        let input = serde_json::json!({"action": "click", "at": "Next"});
        for page in 0..20 {
            assert_eq!(calls.note("s", &Call { name: "Computer", input: &input, output: "Clicked.", picture: Some(&page.to_string()), failed: false, reads: false, took: Duration::ZERO, acts: (page, page) }), None);
        }
        assert_eq!(calls.barren("s"), 0);
        let still = |n: u64| calls.note("s", &Call { name: "Computer", input: &input, output: "Clicked.", picture: Some("19"), failed: false, reads: false, took: Duration::ZERO, acts: (20 + n, 20 + n) });
        assert_eq!(still(0), None);
        assert!(still(1).unwrap().contains("it brings about nothing here"));
    }

    #[test]
    fn an_objection_counts_as_long_as_it_brings_something_new() {
        let mut hook = Objections::default();
        assert!(!hook.any());
        assert_eq!(hook.raise("7 tests fail (1.2s)", 0), Weight::New);
        assert_eq!(hook.raise("6 tests fail (1.1s)", 0), Weight::New);
        // Something was done about it.
        assert_eq!(hook.raise("6 tests fail (1.4s)", 1), Weight::New);
        assert_eq!(hook.raise("6 tests fail (1.0s)", 1), Weight::Same);
        assert_eq!(hook.raise("6 tests fail (0.9s)", 1), Weight::Stands);
        assert_eq!(hook.raise("6 tests fail (0.9s)", 2), Weight::New);
    }

    #[test]
    fn an_earlier_run_tells_how_long_the_next_takes() {
        let (dir, runs) = (tempfile::tempdir().unwrap(), Runs::default());
        runs.note(dir.path(), "blender -b f.py -s 1 -e 3", false, Duration::from_secs(60), false, "");
        assert_eq!(runs.expected("blender  -b f.py -s 1 -e 3").unwrap().text(), "the same command took 1m 00s before");
        let grown = runs.expected("blender -b f.py -s 1 -e 480").unwrap();
        assert_eq!(grown.took, Duration::from_secs(9_600));
        assert!(grown.text().contains("with 3, 480 takes about 2h 40m"));
        assert_eq!((runs.expected("blender -b g.py -s 1 -e 480"), runs.expected("blender -b f.py -s 2 -e 480")), (None, None));
    }
}
