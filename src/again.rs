//! What an earlier run of a command says about the next one.
//!
//! How long it took is how long it will take, which is worth knowing before
//! it is waited for. And a check that comes out differently although nothing
//! was changed in between tells about chance or timing, not about the work:
//! without being told, a model mends the work against it for as long as its
//! time lasts.

use crate::last_word::changed;
use std::path::Path;
use std::sync::Mutex;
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
/// speeds and shares.
fn steady(line: &str) -> String {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"\d+[.,:]\d[\d.,:]*|\b\d+\s?(?:ms|us|ns|µs|s|sec|m|h|fps|%|[KMG]i?B)\b|0x[0-9a-f]+").unwrap());
    re.replace_all(line.trim(), "#").split_whitespace().collect::<Vec<_>>().join(" ")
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
            if !named && !crate::evidence::is_test_command(&command) || changed(cwd, b.ended).iter().any(|p| is_program(&p.to_string_lossy())) {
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
