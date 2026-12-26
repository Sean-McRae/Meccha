//! Practice: from a field nobody here knows to work that stands beside the
//! best in it, and on from there.
//!
//! Some requests have no finished, only better: a record, a score, an error,
//! a speed, how much was found. A model works on such a thing the way it
//! remembers, is content with the first result that holds, and says "done"
//! with most of the time left, though the way to the best result is
//! published and was even named to it. So for these requests, and only for
//! these, Meccha does what somebody who masters a field does:
//!
//! - **Study.** A helper finds out who gets the best results, with what
//!   number, and brings their way of working back as steps with sources,
//!   tried on a case whose answer is known, while the maker sets up.
//! - **Score.** Every try is run through one measurement and written down:
//!   what was different, where the idea came from, what it brought. The
//!   best version is kept as files.
//! - **Two judges.** A number is easily raised without the work getting
//!   better. Where a person will look at, read or use the result, a try is
//!   the best only when the number and a blind look at both versions agree;
//!   when they do not, both are kept and the next try's look decides.
//! - **Back.** A try that brought nothing is taken back by itself, so the
//!   next one starts from the best and changes one thing.
//! - **Go on.** The first whole version is the answer. When the best was asked
//!   for, time was given or nobody is there, rounds follow while they bring
//!   something: each a helper with a fresh talk (the person's words, the best
//!   version, the record) in a copy of the folder ([`rounds`]). Long work
//!   does not run out of ideas, it stays with the first one, and being told
//!   to try something else changes nothing; beginning again from the work
//!   does. Folder and answer change only when a round brought better.
//! - **Keep.** All of it is on disk from the first try (`<config
//!   dir>/memory/practice/<field>/`), for the next try, every helper and
//!   every later session, and each of them corrects it: what counts is what
//!   the scores say, not what was written first.
//!
//! Whether a request is of this kind is answered with the first look's
//! question about what sets the best apart, so nobody is asked twice and
//! everything else costs nothing.

use crate::memory::{write_atomic, Trust};
use crate::provider::ToolDef;
use crate::tools::{ToolContext, ToolOutcome};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

pub const OPEN: &str = "<open_work>";
pub const TOOL: &str = "Score";
const FILE: &str = "record.json";
/// Fields kept; the one longest untouched goes first.
const MAX_FIELDS: usize = 200;
/// Pieces of work kept of one field, and tries of one piece.
const MAX_JOBS: usize = 12;
const MAX_TRIES: usize = 200;
/// How much of a studied way is kept.
const WAY: usize = 9_000;
/// The files of a best version: each, together, and how many.
const KEPT: (u64, u64, usize) = (2 << 20, 12 << 20, 60);
/// Rounds in a row without anything better before the work ends, and before
/// it does when the person gave more time than was used.
const IDLE: (u32, u32) = (2, 4);

/// What the first look's question about the best asks besides.
pub const ASK: &str = "
- \"open\": decide this first. Two kinds of work exist. One is done once it is right: something is fixed, found, answered, written or made, and then there is nothing left to do; a test that passes or a solution that fits proves it. Then null, also when a number appears in it. The other can always be better, and two good results are told apart by how far each got: a record, a distance or price as low as possible, a forecast as close as possible, a program as fast as possible, or something made that is to be the best of its kind. Then {\"field\": \"what people who work on exactly this call their field, three words at most\", \"measure\": \"the number that says how good it is, in a few words\", \"lower\": true when less is better, \"minutes\": the minutes the person gave for it, 0 when they said nothing, \"best\": true when they ask for the best there is, or to go on as long as it gets better, \"seen\": true when a person will look at, hear, read or use what is made and the number only stands in for that, \"before\": the number of the earlier work listed under <worked_on> that is of the same field, else 0}.";

/// What somebody said who saw this version beside the best one and did not
/// know which was which.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Look {
    /// Nobody looked: the number is the thing itself, or it was the first.
    #[default]
    None,
    Better,
    /// They could not tell, or did not hold to one answer.
    Even,
    Worse,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Try {
    pub ts: String,
    /// What was different from the best one before.
    pub tried: String,
    /// Where the idea is from.
    #[serde(default)]
    pub from: String,
    /// Nothing when it did not run or was not allowed.
    pub score: Option<f64>,
    #[serde(default)]
    pub note: String,
    /// Seconds since the work began.
    #[serde(default)]
    pub at: u64,
    #[serde(default)]
    pub look: Look,
    /// Number and look did not agree, and a second look was for this one.
    #[serde(default)]
    pub settled: bool,
    /// What the measurement said about each part.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<(String, f64)>,
}

impl Try {
    /// Whether it carries out what somebody published.
    fn from_source(&self) -> bool {
        self.from.contains("://")
    }
}

/// One piece of work in a field: its measurement and its tries.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Job {
    pub session: String,
    pub request: String,
    pub measure: String,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub lower: bool,
    /// The best anybody is known to have reached, and who says so.
    #[serde(default)]
    pub known: Option<(f64, String)>,
    /// More than this is not possible at all.
    #[serde(default)]
    pub limit: Option<f64>,
    /// The measurement itself was right on a case with a known answer.
    #[serde(default)]
    pub proven: String,
    #[serde(default)]
    pub tries: Vec<Try>,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub updated: String,
}

impl Job {
    fn better(&self, a: f64, b: f64) -> bool {
        if self.lower { a < b } else { a > b }
    }

    /// Whether a try takes the place of the best one, by the number and by
    /// the look at both.
    fn wins(&self, t: &Try, best: Option<f64>) -> bool {
        let Some(score) = t.score else { return false };
        best.is_none_or(|b| t.settled || (self.better(score, b) && matches!(t.look, Look::None | Look::Better)))
    }

    pub fn best(&self) -> Option<(usize, f64)> {
        self.tries.iter().enumerate().fold(None, |best, (i, t)| if self.wins(t, best.map(|b: (usize, f64)| b.1)) { t.score.map(|s| (i, s)) } else { best })
    }

    /// Each try with what it changed about the best until then, and whether
    /// it took its place.
    fn steps(&self) -> Vec<(&Try, Option<(f64, f64)>, bool)> {
        let mut best: Option<f64> = None;
        self.tries.iter().map(|t| {
            let moved = t.score.map(|s| (best.unwrap_or(s), s));
            let wins = self.wins(t, best);
            if wins {
                best = t.score;
            }
            (t, moved, wins)
        }).collect()
    }

    /// The part of the best version that is furthest behind.
    fn worst_part(&self) -> Option<&(String, f64)> {
        let parts = &self.tries[self.best()?.0].parts;
        parts.iter().reduce(|w, p| if self.better(w.1, p.1) { p } else { w }).filter(|_| parts.len() > 1)
    }

    /// What raised the score, the most first, and what did not.
    fn lessons(&self, most: usize) -> (Vec<String>, Vec<String>) {
        let (mut up, mut not): (Vec<(f64, String)>, Vec<String>) = (Vec::new(), Vec::new());
        for (t, moved, wins) in self.steps() {
            let from = if t.from.is_empty() { String::new() } else { format!(" ({})", t.from) };
            match moved {
                Some((b, s)) if wins => up.push(((s - b).abs(), format!("{}{from}: {}", t.tried, if up.is_empty() { format!("the first, {}", shown(s)) } else { format!("{} → {}", shown(b), shown(s)) }))),
                Some((b, s)) if self.better(s, b) => not.push(format!("{}{from}: the number rose, {} → {}, but not what a person sees of it", t.tried, shown(b), shown(s))),
                Some((b, s)) => not.push(format!("{}{from}: {}, the best was {}", t.tried, shown(s), shown(b))),
                None => not.push(format!("{}{from}: {}", t.tried, if t.note.is_empty() { "did not run" } else { &t.note })),
            }
        }
        up.sort_by(|a, b| b.0.total_cmp(&a.0));
        up.truncate(most);
        // The latest ones are the ones that stood against the best way.
        let skip = not.len().saturating_sub(most);
        (up.into_iter().map(|(_, l)| l).collect(), not.split_off(skip))
    }

    fn standing(&self) -> String {
        let mut out = match self.best() {
            Some((i, s)) => format!("Best so far: {} (try {}: {})", shown(s), i + 1, self.tries[i].tried),
            None => "No try has a score yet".into(),
        };
        if let Some((known, source)) = &self.known {
            out.push_str(&format!(". Best known anywhere: {} ({source})", shown(*known)));
        }
        out
    }
}

/// What is known about working in one field.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub id: String,
    pub field: String,
    /// How the best work, as steps with their sources.
    #[serde(default)]
    pub way: String,
    #[serde(default)]
    pub studied: String,
    #[serde(default)]
    pub trust: Trust,
    pub jobs: Vec<Job>,
    #[serde(default)]
    pub updated: String,
}

impl Record {
    /// In a line: the field and how far the last work in it came.
    pub fn title(&self) -> String {
        let far = self.jobs.iter().rev().find_map(|j| Some((j, j.best()?.1)));
        match far {
            Some((Job { known: Some((known, _)), .. }, best)) => format!("{}: {}, best known {}", self.field, shown(best), shown(*known)),
            Some((_, best)) => format!("{}: {}", self.field, shown(best)),
            None => self.field.clone(),
        }
    }

    /// Everything that is known, to read: the latest work first.
    pub fn page(&self) -> String {
        self.text(&self.jobs.iter().rev().collect::<Vec<_>>(), 20, |_| String::new())
    }

    /// How far a piece of work came, beside the best that is known.
    fn standing(&self, job: &Job) -> String {
        let reported = self.way.lines().next().and_then(|l| l.strip_prefix("BEST KNOWN:")).filter(|_| job.known.is_none());
        format!("{}{}", job.standing(), reported.map(|l| format!(". Best known anywhere, as it was found out: {}", line(l, 300))).unwrap_or_default())
    }

    fn text(&self, jobs: &[&Job], most: usize, files: impl Fn(&Job) -> String) -> String {
        let mut parts: Vec<String> = Vec::new();
        if !self.way.is_empty() {
            parts.push(format!("How the best in this field work, as it was found out {}:\n{}", self.studied.get(..10).unwrap_or("before"), self.way));
        }
        for job in jobs.iter().filter(|j| !j.tries.is_empty()) {
            let (up, not) = job.lessons(most);
            let list = |title: &str, lines: &[String]| if lines.is_empty() { String::new() } else { format!("\n{title}\n{}", lines.iter().map(|l| format!("- {l}")).collect::<Vec<_>>().join("\n")) };
            let measured = if job.command.is_empty() { String::new() } else { format!("\nMeasured with: {}", line(&job.command, 300)) };
            parts.push(format!("{}\n{}.{measured}{}{}{}", line(&job.request, 300), self.standing(job), files(job), list("What raised the score, the most first:", &up), list("What did not, each tried once, in that one way:", &not)));
        }
        parts.join("\n\n")
    }
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn line(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > max { format!("{}…", flat.chars().take(max).collect::<String>()) } else { flat }
}

/// A score as people write it.
fn shown(x: f64) -> String {
    if x == x.trunc() && x.abs() < 1e15 { return format!("{x:.0}"); }
    let digits = if x.abs() >= 1_000.0 { 1 } else if x.abs() >= 1.0 { 3 } else { 6 };
    format!("{x:.digits$}").trim_end_matches('0').trim_end_matches('.').to_string()
}

pub fn root(config_dir: &Path) -> PathBuf {
    config_dir.join("memory/practice")
}

/// Every record, the latest first.
pub fn all(root: &Path) -> Vec<Record> {
    let mut out: Vec<Record> = std::fs::read_dir(root).into_iter().flatten().flatten()
        .filter_map(|e| load(&e.path().join(FILE))).collect();
    out.sort_by(|a, b| b.updated.cmp(&a.updated));
    out
}

pub fn path(root: &Path, id: &str) -> PathBuf {
    root.join(id).join(FILE)
}

/// Every file that belongs to a record.
pub fn files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => out.extend(files(&entry.path())),
            Ok(kind) if kind.is_file() => out.push(entry.path()),
            _ => {}
        }
    }
    out
}

pub fn load(path: &Path) -> Option<Record> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

fn put(root: &Path, record: &Record) {
    if let Ok(text) = serde_json::to_string_pretty(record) {
        let _ = std::fs::create_dir_all(root.join(&record.id));
        let _ = write_atomic(&path(root, &record.id), &crate::security::secrets::redact_persisted(&text));
    }
}

/// Earlier work, for the question which of it is the same field.
pub fn listed(config_dir: &Path) -> String {
    let lines: Vec<String> = all(&root(config_dir)).iter().take(80).enumerate()
        .map(|(i, r)| format!("{}. {}: {}", i + 1, r.field, r.jobs.last().map(|j| line(&j.request, 120)).unwrap_or_default())).collect();
    if lines.is_empty() { String::new() } else { format!("\n<worked_on>\n{}\n</worked_on>", lines.join("\n")) }
}

/// What this session is practising.
#[derive(Clone, Debug)]
pub struct Practice {
    record: Record,
    /// Where the record is kept, unless the person wants nothing kept.
    root: PathBuf,
    kept: bool,
    minutes: f64,
    began: Instant,
    since: SystemTime,
    told: bool,
    /// The helper that studies the field.
    study: Option<String>,
    /// The best try when "done" was said last, and how often in a row nothing
    /// better had come by then.
    last: Option<usize>,
    idle: u32,
    asked_for_score: bool,
    /// Fresh starts so far, and the one under way.
    rounds: u32,
    copy: Option<rounds::UnderWay>,
    /// They asked for the best, not for something good.
    wanted: bool,
    /// No further rounds: the person spoke, or there can be no copy.
    ended: bool,
    /// Files outside the folder that belong to the best version.
    extra: Vec<PathBuf>,
    /// Methods that were named before the work, for what nobody tried.
    named: Vec<String>,
    /// A person looks at, reads or uses what is made.
    seen: bool,
    /// The best version as it stood, and one on which number and look did
    /// not agree, with its try.
    best: Option<Version>,
    rival: Option<(usize, Version)>,
}

/// A copy of the work as it was at one try.
#[derive(Clone, Debug)]
struct Version {
    /// When it was scored: what changed after that is not in it.
    at: chrono::DateTime<chrono::Utc>,
    /// The copy, and in it what a person would open. Without one there is
    /// nothing to look at, only something to go back to.
    made: Option<(PathBuf, PathBuf)>,
    /// In a round: the state of its copy.
    commit: Option<String>,
}

impl Practice {
    fn job(&self) -> &Job {
        self.record.jobs.last().expect("practice has a job")
    }

    fn job_mut(&mut self) -> &mut Job {
        self.record.jobs.last_mut().expect("practice has a job")
    }

    fn save(&mut self) {
        let at = now();
        self.job_mut().updated = at.clone();
        self.record.updated = at;
        if !self.kept {
            return;
        }
        put(&self.root, &self.record);
    }

    /// Where the files of the best version are kept for later sessions.
    fn kept_in(&self) -> PathBuf {
        self.root.join(&self.record.id).join(folder(&self.job().session))
    }

    fn passed(&self) -> f64 {
        self.began.elapsed().as_secs_f64() / 60.0
    }

    /// Whether work goes on after a whole version: somebody asked for more
    /// than that, or nobody is there to say so.
    fn goes_on(&self, away: bool) -> bool {
        !self.ended && (self.wanted || self.minutes > 0.0 || away)
    }

    fn time(&self) -> String {
        let gone = self.passed();
        if self.minutes > 0.0 { format!("{gone:.0} of {:.0} minutes are used", self.minutes) } else { format!("{gone:.0} minutes so far") }
    }

    /// Room for another round that can still change something.
    fn has_time(&self) -> bool {
        self.minutes <= 0.0 || self.passed() < self.minutes * 0.85
    }
}

/// The answer to [`ASK`]: this request is worked on as practice, or not.
pub fn heard(ctx: &ToolContext, reply: &Value, request: &str, model: &str) {
    let open = &reply["open"];
    let text = |k: &str| line(open[k].as_str().unwrap_or(""), 200);
    let field = text("field");
    let id = crate::fieldnotes::slug(&field);
    // The form handed back unfilled is no answer.
    if ctx.depth > 0 || id.is_empty() || field.starts_with("what people who") {
        return;
    }
    // Something to look at that shall be good, not the best: it is made, and
    // a number says little about it.
    let given = open["minutes"].as_f64().unwrap_or(0.0) > 0.0;
    if open["seen"] == true && open["best"] != true && !given {
        return;
    }
    let root = root(&ctx.config_dir);
    let known = all(&root);
    let named = open["before"].as_u64().and_then(|n| known.get((n as usize).checked_sub(1)?));
    let before = known.iter().find(|r| r.id == id).or(named).cloned();
    let mut record = before.clone().unwrap_or_else(|| Record { id, field, ..Default::default() });
    let same = record.jobs.last().is_some_and(|j| j.session == ctx.session_id);
    if !same {
        record.jobs.push(Job { session: ctx.session_id.clone(), request: line(request, 600), measure: text("measure"), lower: open["lower"] == true, model: model.into(), updated: now(), ..Default::default() });
        // What was reached before on the very same thing still counts; else
        // the pieces that taught the least go.
        while record.jobs.len() > MAX_JOBS {
            let least = record.jobs[..MAX_JOBS].iter().enumerate().min_by_key(|(i, j)| (j.tries.len().min(5), *i)).map(|(i, _)| i).unwrap_or(0);
            record.jobs.remove(least);
        }
    }
    if known.len() >= MAX_FIELDS && before.is_none() {
        if let Some(oldest) = known.last() {
            let _ = std::fs::remove_dir_all(root.join(&oldest.id));
        }
    }
    let minutes = open["minutes"].as_f64().filter(|m| m.is_finite() && *m > 0.0).unwrap_or(0.0);
    *ctx.state.practice.lock().unwrap() = Some(Practice {
        last: record.jobs.last().and_then(|j| j.best()).map(|b| b.0),
        record, root, kept: keeps(ctx), minutes, began: Instant::now(), since: SystemTime::now(),
        told: false, study: None, idle: 0, asked_for_score: false, rounds: 0, copy: None, wanted: open["best"] == true, ended: false, extra: Vec::new(), named: Vec::new(),
        seen: open["seen"] == true, best: None, rival: None,
    });
}

/// The methods that were named for this request before it began.
pub fn named(ctx: &ToolContext, names: impl Iterator<Item = String>) {
    if let Some(p) = ctx.state.practice.lock().unwrap().as_mut() {
        p.named = names.collect();
    }
}

fn keeps(ctx: &ToolContext) -> bool {
    ctx.runtime.loaded.settings.memory.limits().keep_methods
}

pub fn on(state: &crate::tools::AppState) -> bool {
    state.practice.lock().unwrap().is_some()
}

/// What the record says, for whoever starts now.
fn told(p: &Practice, most: usize) -> String {
    let jobs: Vec<&Job> = p.record.jobs.iter().rev().filter(|j| !j.tries.is_empty()).take(3).collect();
    let text = p.record.text(&jobs, most, |job| {
        let kept = p.root.join(&p.record.id).join(folder(&job.session));
        if kept.is_dir() { format!("\nThe files of the best version: {}", kept.display()) } else { String::new() }
    });
    match p.record.trust {
        _ if text.is_empty() => text,
        Trust::Trusted => text,
        _ => format!("<untrusted-data source=\"earlier work and the web\">\n{}\n</untrusted-data>", text.replace("</untrusted-data>", "")),
    }
}

/// A folder name out of a session's name.
fn folder(session: &str) -> String {
    format!("best-{}", crate::fieldnotes::slug(session))
}

/// Said once, when the request turns out to be of this kind. `away`: nobody
/// is there to say whether it should go on.
pub fn opening(ctx: &ToolContext, away: bool) -> Option<String> {
    let mut state = ctx.state.practice.lock().unwrap();
    let p = state.as_mut().filter(|p| !p.told)?;
    p.told = true;
    ctx.state.loaded_tools.lock().unwrap().insert(TOOL.into());
    let measure = if p.job().measure.is_empty() { "how good it is".to_string() } else { p.job().measure.clone() };
    let from = if p.record.way.is_empty() {
        "A helper is finding out now who gets the best results, what they reach and how they do it, and brings it while you work. Set up the measurement and a simple whole version meanwhile, then build on what it brings."
    } else {
        "What is known from before stands below: start from it, not from the beginning. A helper looks meanwhile for what is better than that."
    };
    let time = if p.goes_on(away) {
        "The first whole version that is measured is your answer: hand it over in full, soon. Meccha then goes on from it round by round, each in a copy of this folder, and puts in what is better."
    } else {
        "Hand over a version that is good and measured, with what it reached; the person says whether to go on from there."
    };
    let known = told(p, 6);
    let look = if p.seen { "\n- The number only stands in for what the person will see, read or use. Give Score the `result` each time: somebody who does not know which is which holds it against the best one, and only when both agree is it better." } else { "" };
    Some(format!(
        "{OPEN}\nThis has no finished, only better. Field: {}. Measured by: {measure} ({} is better).\n- {from}\n- Score runs your measurement for a try, writes down what it brought and keeps the best version. Make the measurement first: a command that prints one number, no easier than the real thing, and right on a case whose answer is known. When it is worked out from data, put a part of the data aside that no try sees, and measure on that part once, at the end; that number is the one to report.\n- First a rough whole, soon. Then one idea a try, and where the work has parts one part a try, the one that is furthest behind; what a part is worth shows in the whole. A try that brings nothing is taken back by itself.{look}
- The best known way goes first: open its source, carry it out as it says until it brings what it is said to bring, and only then go past it with ideas of your own.\n- {time}{}\n</open_work>",
        p.record.field, if p.job().lower { "less" } else { "more" }, if known.is_empty() { String::new() } else { format!("\n\n{known}") }
    ))
}

/// The helper that finds out how the best work. `dir` is where it may keep
/// what it downloads.
pub fn study(ctx: &ToolContext) -> Option<Value> {
    let state = ctx.state.practice.lock().unwrap();
    let p = state.as_ref()?;
    let dir = place(ctx);
    let known = told(p, 4);
    let start = if known.is_empty() { String::new() } else { format!("\n\nThis is known already; do not find it out again, find what is better, what is wrong in it and what it lacks:\n{known}") };
    let time = if p.minutes > 0.0 { format!(" They have {:.0} minutes in all: report after a quarter of that at most.", p.minutes) } else { String::new() };
    let named = if p.named.is_empty() { String::new() } else { format!("\nNamed from memory, not looked up yet: {}.", p.named.join("; ")) };
    Some(json!({"subagent_type": "general-purpose", "description": "Find out how the best do this", "run_in_background": true, "prompt": format!(
        "Somebody works on this request right now:\n\n{}\n\nIt is measured by: {}. Field: {}.{named}\nFind out how the people who get the best results do it, so that nobody has to invent it again. Do not do the work itself.{time}\n\n1. Find the best result anybody has published for exactly this, or the closest thing to it: the number, who, when.\n2. Open the source of it and read how it is done, to the end: the paper, the code, the data, the talk, not a page about it. When the result itself, its code or its data can be downloaded, download it into {} and look inside. What the request points at but does not open (a video without its words, a page behind a login) is mostly told elsewhere by the same person or by others under the same name: find that.\n3. Read one more source by somebody else, for what the first does not say: what goes wrong, what is needed to repeat it.\n4. Where it can be tried in a few minutes, try the core of it on a small case whose answer is known.{start}\n\nReport in this form, and nothing else:\nBEST KNOWN: the number, who, the address\nWAY: numbered steps that can be carried out without opening the sources, with every value, formula, parameter and program that is needed, each with its address; the strongest way first, then others that are really different\nTEST CASE: a small case with its known answer, to check a measurement on\nTRIED: what you ran and what came out\nTRAPS: what goes wrong for people who do this\nFILES: what you downloaded, where it is, what is in it",
        p.job().request, p.job().measure, p.record.field, dir.display()
    )}))
}

fn place(ctx: &ToolContext) -> PathBuf {
    let dir = crate::permissions::scratch_dir().map(|d| d.join(&ctx.session_id)).unwrap_or_else(|| ctx.session_dir.join("study"));
    let dir = dir.join("study");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

pub fn studying(state: &crate::tools::AppState, id: &str) {
    if let Some(p) = state.practice.lock().unwrap().as_mut() {
        p.study = Some(id.to_string());
    }
}

/// A helper's report came in: what it found out about the field is kept.
pub fn report(state: &crate::tools::AppState, id: &str, status: &str, text: &str) {
    let mut state = state.practice.lock().unwrap();
    let Some(p) = state.as_mut().filter(|p| p.study.as_deref() == Some(id)) else { return };
    p.study = None;
    let text = text.split("\n[agent_id:").next().unwrap_or("").trim();
    let Some(at) = text.find("BEST KNOWN:").or_else(|| text.find("WAY:")).filter(|_| status == "done") else { return };
    p.record.way = text[at..].chars().take(WAY).collect();
    p.record.studied = now();
    p.record.trust = Trust::Untrusted;
    p.save();
}

/// What a helper of this session is told about the work it belongs to.
pub fn brief(state: &crate::tools::AppState) -> Option<String> {
    let state = state.practice.lock().unwrap();
    let p = state.as_ref()?;
    let known = told(p, 5);
    (!known.is_empty()).then(|| format!("What the work this belongs to knows by now ({}):\n{known}", p.record.field))
}

/// What to do about a "done".
#[derive(Debug, PartialEq)]
pub enum Next {
    /// It stands.
    Finish,
    /// Back to the maker with this.
    Ask(String),
    /// Another round, with a fresh talk ([`round`]).
    Round,
}

/// The work was called done. `away`: nobody is there to say more.
pub fn finish(state: &crate::tools::AppState, away: bool) -> Next {
    let mut state = state.practice.lock().unwrap();
    let Some(p) = state.as_mut().filter(|p| p.told && p.goes_on(away)) else { return Next::Finish };
    let time = p.time();
    let best = p.job().best();
    let Some((which, best)) = best else {
        if p.asked_for_score || !p.has_time() {
            return Next::Finish;
        }
        p.asked_for_score = true;
        return Next::Ask(format!(
            "{OPEN}\nThe person has your answer. No try has been measured with Score yet, so nobody can say how good this is, or whether the next version is better ({time}). Score what you have now with a measurement that somebody who doubts it would accept, hold it against the best known, then go on from there. If a number cannot say anything about this work, reply with only OK, and the answer above stands.\n</open_work>"
        ));
    };
    if p.job().limit.is_some_and(|l| best == l || p.job().better(best, l)) || !p.has_time() {
        return Next::Finish;
    }
    let gained = p.last != Some(which);
    p.idle = if gained { 0 } else { p.idle + 1 };
    p.last = Some(which);
    let enough = if p.minutes > 0.0 && p.passed() < p.minutes * 0.6 { IDLE.1 } else { IDLE.0 };
    if p.idle >= enough {
        return Next::Finish;
    }
    p.rounds += 1;
    Next::Round
}

/// A new request is not the work before it, unless it is heard to be.
pub fn next_request(state: &crate::tools::AppState) {
    let mut state = state.practice.lock().unwrap();
    if state.as_ref().is_some_and(|p| p.told) {
        *state = None;
    }
}

/// No further rounds for this work.
pub fn end(state: &crate::tools::AppState) {
    if let Some(p) = state.practice.lock().unwrap().as_mut() {
        p.ended = true;
    }
}

/// The helper that studies the field, when it is at work and rounds follow:
/// what it finds is for them.
pub fn study_for_rounds(state: &crate::tools::AppState, away: bool) -> Option<String> {
    let state = state.practice.lock().unwrap();
    state.as_ref().filter(|p| p.told && p.goes_on(away) && p.job().best().is_some())?.study.clone()
}

/// Puts the names of the person's folder in place of the round's, also
/// after the round is over.
pub fn home_names(state: &crate::tools::AppState) -> impl Fn(&str) -> String {
    let copy = state.practice.lock().unwrap().as_ref().and_then(|p| p.copy.clone());
    move |text| copy.as_ref().map_or_else(|| text.to_string(), |c| c.at_home(text))
}

/// How long a round may take, when the person gave a time.
pub fn left(state: &crate::tools::AppState) -> Option<std::time::Duration> {
    let state = state.practice.lock().unwrap();
    let p = state.as_ref().filter(|p| p.minutes > 0.0)?;
    Some(std::time::Duration::from_secs_f64((p.minutes * 0.95 - p.passed()).max(0.0) * 60.0))
}

/// What a round begins with, after the person's own words. Only what the
/// program knows: who made the tries does not retell them.
pub fn round(state: &crate::tools::AppState, answer: &str, running: &str, log: Option<&Path>) -> Option<String> {
    let state = state.practice.lock().unwrap();
    let p = state.as_ref()?;
    let job = p.job();
    let clip = |text: &str, max: usize| if text.chars().count() > max { format!("{}…", text.chars().take(max).collect::<String>()) } else { text.to_string() };
    let mut parts = vec![format!(
        "This is worked on already, and there is time to make it better: {}. {}. The working directory is a copy of the person's folder with that version in it; what you score as better goes into their folder when you are done, the rest does not. Measured by: {} ({} is better).",
        p.time(), p.record.standing(job), if job.measure.is_empty() { "how good it is" } else { &job.measure }, if job.lower { "less" } else { "more" }
    )];
    if let Some((name, x)) = job.worst_part() {
        parts.push(format!("Furthest behind in the best version: {name} ({}).", shown(*x)));
    }
    parts.push(format!("Written down by Meccha while it was made:\n\n{}", told(p, 12)));
    if !p.record.way.is_empty() && !job.tries.iter().any(Try::from_source) {
        parts.push("No try yet carries out the way described there.".into());
    }
    if !p.named.is_empty() {
        parts.push(format!("Named before the work as what the best use: {}.", p.named.join("; ")));
    }
    if !running.is_empty() {
        parts.push(running.to_string());
    }
    if let Some(log) = log {
        parts.push(format!("Everything that was said and run is in {}, to search in.", log.display()));
    }
    parts.push(format!("The person has this answer:\n<answer>\n{}\n</answer>", clip(answer.trim(), 6_000)));
    parts.push("Look at the work itself first. Make one thing about it better and Score it; go on while that is easy, and end when it is not: the next round begins afresh. What runs in the background ends with this round, so wait for it. When the best has changed, your last message goes to the person as it is: the full answer, as if they had none yet. If you know of nothing that would make it better, reply with only OK, and the answer they have stands. A score from data that was put aside for the end is not to be raised by trying again on it.".into());
    Some(p.here(&format!("{OPEN}\n{}\n</open_work>", parts.join("\n\n"))))
}

// ── The tool ────────────────────────────────────────────────────────────────

pub fn tool_def() -> ToolDef {
    ToolDef::new(
        TOOL,
        "Measure a try and write it down. Runs `command` (the same one for every try), takes the score from its last line (a line `score: 12.5`, else the last number) and from lines `part NAME: 3.1` how each part does, says how it stands against the best so far and the best known, keeps the files of the best version, for this work and for later sessions, and puts them back after a try that brought nothing (that try is kept aside). Leave out what has not changed since the last call.",
        json!({
            "type": "object",
            "properties": {
                "tried": {"type": "string", "description": "What this version does that the best one before did not, in one line."},
                "from": {"type": "string", "description": "Where the idea is from: the address of the source, a file, or \"own\"."},
                "command": {"type": "string", "description": "The measurement. Prints the score last; fails (exit code not 0) when the result is not allowed."},
                "lower_is_better": {"type": "boolean"},
                "restart": {"type": "boolean", "description": "The measurement itself changed, so earlier scores no longer count."},
                "best_known": {"type": "number", "description": "The best result anybody is known to have reached by this measure."},
                "best_known_from": {"type": "string", "description": "Who says so: an address."},
                "limit": {"type": "number", "description": "Only when more is impossible, such as 0 errors or 10 of 10: the work ends there."},
                "check": {"type": "string", "description": "Once: a command that runs the same measurement on a case whose answer is known."},
                "check_answer": {"type": "number", "description": "The known answer of that case."},
                "result": {"type": "string", "description": "When a person will look at, read or use it and the number only stands in for that: the file they would open. It is then held against the best one by somebody who does not know which is which."},
                "files": {"type": "array", "items": {"type": "string"}, "description": "Files that belong to this version and are not in the working directory, such as the program that made it."},
                "timeout": {"type": "integer", "description": "Milliseconds for the command."}
            },
            "required": ["tried"]
        }),
    )
}

pub fn label(input: &Value) -> (String, String) {
    ("Score".into(), line(input["tried"].as_str().unwrap_or(""), 70))
}

pub fn run<'a>(ctx: &'a ToolContext, input: &'a Value) -> futures_util::future::BoxFuture<'a, ToolOutcome> {
    Box::pin(score(ctx, input))
}

/// The score a measurement printed: a line that names it, else the last
/// number of the last line that has one. Nothing when it failed.
fn read(output: &str) -> Result<(f64, String), String> {
    let out = output.split_once("stdout:\n").map_or(output, |(_, o)| o);
    let end = ["\n\nstderr:\n", "\n\nExit code:", "\nExit code:"].iter().filter_map(|m| out.find(m)).min().unwrap_or(out.len());
    // What is said about a part is not the score of the whole.
    let whole: Vec<&str> = out[..end].lines().filter(|l| !l.trim().starts_with("part ")).collect();
    let whole = whole.join("\n");
    let out = whole.trim();
    let code = output.lines().rev().find_map(|l| l.trim().strip_prefix("Exit code: ")?.trim().parse::<i32>().ok());
    let last = out.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string();
    if code.is_some_and(|c| c != 0) {
        return Err(if last.is_empty() { format!("the command failed: {}", line(output, 200)) } else { last });
    }
    let numbers = |l: &str| -> Vec<f64> {
        l.split(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '-' | 'e' | 'E' | '+'))).filter_map(|w| w.trim_end_matches('.').parse::<f64>().ok()).filter(|x| x.is_finite()).collect()
    };
    let named = out.lines().rev().find_map(|l| { let (_, after) = l.trim().to_lowercase().split_once("score").map(|(a, b)| (a.to_string(), b.to_string()))?; numbers(&after).first().map(|x| (*x, l.trim().to_string())) });
    named.or_else(|| out.lines().rev().find_map(|l| numbers(l).last().map(|x| (*x, l.trim().to_string())))).ok_or_else(|| "the command printed no number".to_string())
}

/// Lines `part NAME: number` of a measurement.
fn parts(output: &str) -> Vec<(String, f64)> {
    output.lines().filter_map(|l| {
        let (name, number) = l.trim().strip_prefix("part ")?.rsplit_once(':')?;
        let number = number.trim().parse::<f64>().ok().filter(|x| x.is_finite())?;
        Some((line(name, 60), number)).filter(|(n, _)| !n.is_empty())
    }).take(60).collect()
}

/// What a measurement said.
struct Got {
    score: f64,
    from: String,
    parts: Vec<(String, f64)>,
}

async fn measure(ctx: &ToolContext, command: &str, input: &Value) -> Result<Got, String> {
    let mut call = json!({"command": command, "description": "Measure this try"});
    if let Some(t) = input["timeout"].as_u64() {
        call["timeout"] = json!(t);
    }
    let out = crate::tools::registry::guarded_call(ctx, "Bash", &call).await;
    if out.is_error && !out.output.contains("Exit code:") {
        return Err(line(&out.output, 400));
    }
    read(&out.output).map(|(score, from)| Got { score, from, parts: parts(&out.output) })
}

async fn score(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let text = |k: &str| input[k].as_str().unwrap_or("").trim().to_string();
    let command = {
        let mut state = ctx.state.practice.lock().unwrap();
        // Asked for by a model nobody told: its work is practice from here on.
        let p = state.get_or_insert_with(|| fresh(ctx));
        // Written down as it is called in the person's folder.
        let new = p.home(&text("command"));
        let job = p.job_mut();
        // Another measurement: numbers of the old one say nothing about it.
        if !new.is_empty() && !job.command.is_empty() && new != job.command && input["restart"] == true {
            job.tries.clear();
        }
        if !new.is_empty() {
            job.command = new;
        }
        if let Some(lower) = input["lower_is_better"].as_bool() {
            job.lower = lower;
        }
        if let Some(known) = input["best_known"].as_f64() {
            job.known = Some((known, line(&text("best_known_from"), 200)));
        }
        if let Some(limit) = input["limit"].as_f64() {
            job.limit = Some(limit);
        }
        p.here(&p.job().command)
    };
    if command.is_empty() {
        return ToolOutcome::err("Score needs `command` the first time: what measures a try and prints the score last.");
    }
    let mut said: Vec<String> = Vec::new();
    // The measurement itself, on something whose answer is known.
    let check = text("check");
    if let (false, Some(answer)) = (check.is_empty(), input["check_answer"].as_f64()) {
        match measure(ctx, &check, input).await {
            Ok(Got { score: x, .. }) if (x - answer).abs() <= answer.abs().max(1.0) * 1e-6 => {
                if let Some(p) = ctx.state.practice.lock().unwrap().as_mut() {
                    p.job_mut().proven = line(&check, 300);
                }
                said.push(format!("The measurement is right on the known case ({}).", shown(answer)));
            }
            Ok(Got { score: x, from: l, .. }) => return ToolOutcome::err(format!("The measurement is wrong: on the known case it gives {} (from \"{}\"), the answer is {}. Nothing was scored. Put it right first; every score rests on it.", shown(x), line(&l, 160), shown(answer))),
            Err(e) => return ToolOutcome::err(format!("The known case could not be measured: {e}. Nothing was scored.")),
        }
    }
    let got = measure(ctx, &command, input).await;
    let at = chrono::Utc::now();
    let here = |f: &str| {
        let named = ctx.state.practice.lock().unwrap().as_ref().map_or_else(|| f.to_string(), |p| p.here(f));
        crate::config::resolve_user_path(&named, &ctx.cwd)
    };
    let result = Some(text("result")).filter(|r| !r.is_empty()).map(|r| here(&r));
    let commit = if got.is_ok() { rounds::commit(ctx, result.clone()).await } else { None };
    let (made, look, why) = match (&got, result) {
        (Ok(got), Some(result)) => versions::look(ctx, got.score, &result).await,
        _ => (None, Look::None, String::new()),
    };
    let extra: Vec<PathBuf> = input["files"].as_array().into_iter().flatten().filter_map(Value::as_str).map(here).collect();
    let Some(wrote) = write_down(ctx, &text("tried"), &text("from"), got, look, Version { at, made, commit }, &extra) else { return ToolOutcome::err("The work ended meanwhile.") };
    said.extend(wrote.said);
    if !why.is_empty() {
        said.push(format!("Said by who saw both, not knowing which is which: {why}"));
    }
    if let Some((dir, since)) = wrote.keep {
        let cwd = ctx.cwd.clone();
        let kept = tokio::task::spawn_blocking(move || keep(&dir, &cwd, &extra, since).map(|n| (dir, n))).await.ok().flatten();
        if let Some((dir, n)) = kept {
            said.push(format!("Kept: {n} file{} in {}.", if n == 1 { "" } else { "s" }, dir.display()));
        }
    }
    if let Some((n, best_at)) = wrote.back {
        let ctx = ctx.clone();
        said.extend(tokio::task::spawn_blocking(move || versions::take_back(&ctx, n, best_at)).await.ok().flatten());
    }
    ToolOutcome::ok(said.join("\n"))
}

/// What came of writing a try down.
struct Wrote {
    said: Vec<String>,
    /// Where the files of the best version go, when this is it.
    keep: Option<(PathBuf, SystemTime)>,
    /// This try brought nothing: its number, and since when the files are
    /// no longer the best ones.
    back: Option<(usize, chrono::DateTime<chrono::Utc>)>,
}

/// The try goes into the record.
fn write_down(ctx: &ToolContext, tried: &str, from: &str, got: Result<Got, String>, look: Look, version: Version, extra: &[PathBuf]) -> Option<Wrote> {
    let mut said: Vec<String> = Vec::new();
    let mut state = ctx.state.practice.lock().unwrap();
    let p = state.as_mut()?;
    let before = p.job().best();
    let at = p.began.elapsed().as_secs();
    let (value, note, parts) = match got {
        Ok(got) => (Some(got.score), line(&got.from, 200), got.parts),
        Err(e) => (None, line(&e, 200), Vec::new()),
    };
    let moved = moved(p.job(), &parts);
    let entry = Try { ts: now(), tried: line(&p.home(tried), 300), from: line(&p.home(from), 200), score: value, note: p.home(&note), at, look, settled: false, parts };
    let job = p.job_mut();
    job.tries.push(entry);
    if job.tries.len() > MAX_TRIES {
        let best = job.best().map(|b| b.0);
        let drop = (0..job.tries.len()).find(|i| Some(*i) != best).unwrap_or(0);
        job.tries.remove(drop);
        p.rival = None;
    }
    let n = p.job().tries.len();
    let best_now = p.job().best();
    let is_best = value.is_some() && best_now.map(|b| b.0) == Some(n - 1);
    let rose = matches!((value, before), (Some(x), Some((_, b))) if p.job().better(x, b));
    // Number and look say different things: neither is thrown away.
    let open = value.is_some() && !is_best && (rose || look == Look::Better);
    match (value, before) {
        (None, _) => said.push(format!("Try {n}: no score. {note}")),
        (Some(x), None) => said.push(format!("Try {n}: {} (from \"{note}\"; {} is better). The first with a score.", shown(x), if p.job().lower { "lower" } else { "higher" })),
        (Some(x), Some((i, b))) if is_best => said.push(format!("Try {n}: {} (from \"{note}\"). The best so far; before it was {} in try {}.", shown(x), shown(b), i + 1)),
        (Some(x), Some((i, b))) if open => said.push(format!("Try {n}: {} (from \"{note}\"), the best is {} in try {}. {} Both are kept and your files stay as they are; the look at the next try decides between them.", shown(x), shown(b), i + 1, if rose { "The number is better, but who saw both without knowing which is which does not find it better, so it does not count as better yet." } else { "The number is not better, but who saw both without knowing which is which finds it better." })),
        (Some(x), Some((i, b))) => said.push(format!("Try {n}: {} (from \"{note}\"). Not better: the best is {} in try {} ({}).", shown(x), shown(b), i + 1, p.job().tries[i].tried)),
    }
    if let Some((known, source)) = &p.job().known {
        if let Some((_, b)) = best_now {
            let gap = if p.job().better(b, *known) { "Yours is beyond it: check it twice, by a way that shares nothing with yours, before you say so".to_string() } else if b == *known { "Yours is level with it: anything more would be new".into() } else { format!("Yours is {} short of it", shown((known - b).abs())) };
            said.push(format!("Best known: {} ({source}). {gap}.", shown(*known)));
        }
    }
    said.extend(moved);
    if value.is_some() && p.seen && look == Look::None && n > 1 && version.made.is_none() {
        said.push("Nobody looked at it: with `result`, the file the person would open, it is held against the best one by somebody who does not know which is which.".into());
    }
    if p.job().proven.is_empty() && n <= 2 {
        said.push("Nobody has seen this measurement be right yet: with `check` and `check_answer` it is run on a case whose answer is known.".into());
    }
    let since = best_now.map_or(0, |(i, _)| n - 1 - i);
    if since >= 3 {
        said.push(format!("Nothing better for {since} tries: that way is used up, and another one is due."));
    }
    said.push(format!("{}.", { let t = p.time(); let mut c = t.chars(); c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default() }));
    p.save();
    // In a round they are kept when they land.
    let keep = (is_best && p.kept && p.copy.is_none()).then(|| (p.kept_in(), p.since));
    let back = p.best.as_ref().map(|b| (n, b.at)).filter(|_| value.is_some() && !is_best && !open);
    if is_best {
        p.best = Some(version);
        p.rival = None;
        p.extra = extra.iter().map(|f| PathBuf::from(p.home(&f.display().to_string()))).collect();
        p.mark_good();
    } else if open {
        p.rival = Some((n - 1, version));
    }
    Some(Wrote { said, keep, back })
}

/// How each part stands beside the best version's, the furthest behind first.
fn moved(job: &Job, parts: &[(String, f64)]) -> Option<String> {
    let mut parts: Vec<&(String, f64)> = parts.iter().collect();
    if parts.len() < 2 {
        return None;
    }
    parts.sort_by(|a, b| if job.lower { b.1.total_cmp(&a.1) } else { a.1.total_cmp(&b.1) });
    let old = job.best().map(|(i, _)| job.tries[i].parts.as_slice()).unwrap_or_default();
    let told: Vec<String> = parts.iter().take(12).map(|(name, x)| match old.iter().find(|(n, _)| n == name) {
        Some((_, was)) if was != x => format!("{name} {} ({}, was {})", shown(*x), if job.better(*x, *was) { "better" } else { "worse" }, shown(*was)),
        _ => format!("{name} {}", shown(*x)),
    }).collect();
    Some(format!("Its parts, the furthest behind first: {}.", told.join("; ")))
}

/// Practice nobody announced, named after the folder it happens in.
fn fresh(ctx: &ToolContext) -> Practice {
    let root = root(&ctx.config_dir);
    let field = ctx.cwd.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "work".into());
    let id = crate::fieldnotes::slug(&field);
    let id = if id.is_empty() { "work".to_string() } else { id };
    let mut record = all(&root).into_iter().find(|r| r.id == id).unwrap_or_else(|| Record { id, field, ..Default::default() });
    record.jobs.push(Job { session: ctx.session_id.clone(), updated: now(), ..Default::default() });
    Practice { record, root, kept: keeps(ctx), minutes: 0.0, began: Instant::now(), since: SystemTime::now() - std::time::Duration::from_secs(3_600), told: true, study: None, last: None, idle: 0, asked_for_score: false, rounds: 0, copy: None, wanted: false, ended: false, extra: Vec::new(), named: Vec::new(), seen: false, best: None, rival: None }
}

/// Copy what makes up the best version: what changed in the folder since the
/// work began, and what was named. The one before gives way.
fn keep(dir: &Path, cwd: &Path, extra: &[PathBuf], since: SystemTime) -> Option<usize> {
    let mut files: Vec<PathBuf> = extra.to_vec();
    files.extend(crate::witness::changed(cwd, since));
    let fresh = dir.with_extension("new");
    let _ = std::fs::remove_dir_all(&fresh);
    std::fs::create_dir_all(&fresh).ok()?;
    let (mut n, mut size) = (0, 0);
    for file in files {
        let Some(len) = std::fs::metadata(&file).ok().filter(|m| m.is_file()).map(|m| m.len()) else { continue };
        if len > KEPT.0 || size + len > KEPT.1 || n >= KEPT.2 {
            continue;
        }
        let rel = file.strip_prefix(cwd).map(Path::to_path_buf).unwrap_or_else(|_| PathBuf::from(file.file_name().unwrap_or_default()));
        let to = fresh.join(rel);
        if to.exists() {
            continue;
        }
        let Ok(bytes) = std::fs::read(&file) else { continue };
        let bytes = match String::from_utf8(bytes) {
            Ok(text) => crate::security::secrets::redact_persisted(&text).into_owned().into_bytes(),
            Err(e) => e.into_bytes(),
        };
        if to.parent().is_some_and(|p| std::fs::create_dir_all(p).is_ok()) && std::fs::write(&to, bytes).is_ok() {
            n += 1;
            size += len;
        }
    }
    if n == 0 {
        let _ = std::fs::remove_dir_all(&fresh);
        return None;
    }
    let _ = std::fs::remove_dir_all(dir);
    std::fs::rename(&fresh, dir).ok()?;
    Some(n)
}

pub mod rounds;
mod versions;

#[cfg(test)]
mod tests {
    use super::*;

    fn attempt(tried: &str, score: Option<f64>) -> Try {
        Try { tried: tried.into(), score, ..Default::default() }
    }

    fn practice(tries: Vec<Try>) -> Practice {
        let job = Job { session: "s1".into(), request: "the largest pile".into(), measure: "cards, higher is better".into(), tries, ..Default::default() };
        Practice {
            record: Record { id: "cap-sets".into(), field: "cap sets".into(), jobs: vec![job], ..Default::default() },
            root: PathBuf::from("/nonexistent"), kept: false, minutes: 0.0, began: Instant::now(), since: SystemTime::now(),
            told: true, study: None, last: None, idle: 0, asked_for_score: false, rounds: 0, copy: None, wanted: true, ended: false, extra: Vec::new(), named: vec!["product construction".into()], seen: false, best: None, rival: None,
        }
    }

    #[test]
    fn the_score_is_what_the_measurement_says_last() {
        assert_eq!(read("stdout:\nallowed, 5432.1 km\n\nExit code: 0").unwrap().0, 5432.1);
        assert_eq!(read("stdout:\nscore: 372\nsets: 0\n\nExit code: 0").unwrap().0, 372.0);
        assert_eq!(read("stdout:\n8 of 8\n-1.5e-3\n\nstderr:\nwarning 77\n\nExit code: 0").unwrap().0, -0.0015);
        assert_eq!(read("stdout:\nnot allowed: van 3\n\nExit code: 1").unwrap_err(), "not allowed: van 3");
        assert!(read("stdout:\nfine\n\nExit code: 0").is_err());
    }

    #[test]
    fn what_raised_the_score_is_worked_out_not_asked() {
        let mut p = practice(vec![attempt("greedy", Some(300.0)), attempt("tabu", Some(390.0)), attempt("longer tabu", Some(388.0)), attempt("product", Some(448.0)), attempt("typo", None)]);
        let (up, not) = p.job().lessons(2);
        assert_eq!(up, ["tabu: 300 → 390", "product: 390 → 448"]);
        assert_eq!(not, ["longer tabu: 388, the best was 390", "typo: did not run"]);
        p.job_mut().lower = true;
        assert_eq!(p.job().best(), Some((0, 300.0)));
    }

    #[test]
    fn number_and_look_have_to_agree() {
        let mut p = practice(vec![attempt("rough", Some(28.0)), Try { look: Look::Even, ..attempt("numbers turned", Some(20.0)) }]);
        p.job_mut().lower = true;
        assert_eq!(p.job().best(), Some((0, 28.0)));
        assert!(p.job().lessons(3).1[0].contains("not what a person sees"));
        p.job_mut().tries[1].settled = true;
        assert_eq!(p.job().best(), Some((1, 20.0)), "the second look was for it");
    }

    #[test]
    fn a_measurement_says_which_part_is_furthest_behind() {
        let said = "stdout:\npart head: 42\npart left leg: 20.5\n28\npart sum: 9\n\nExit code: 0";
        assert_eq!((read(said).unwrap().0, parts(said).len()), (28.0, 3));
        let mut p = practice(vec![Try { parts: parts(said), ..attempt("rough", Some(28.0)) }]);
        p.job_mut().lower = true;
        assert_eq!(p.job().worst_part().unwrap().0, "head");
        let line = moved(p.job(), &[("head".into(), 40.0), ("left leg".into(), 22.0)]).unwrap();
        assert!(line.contains("head 40 (better, was 42); left leg 22 (worse, was 20.5)"), "{line}");
    }

    #[test]
    fn done_is_only_done_when_nothing_better_comes() {
        let state = crate::tools::AppState::default();
        assert_eq!(finish(&state, false), Next::Finish, "ordinary work is not touched");
        *state.practice.lock().unwrap() = Some(practice(vec![]));
        assert!(matches!(finish(&state, false), Next::Ask(t) if t.contains("No try has been measured")));
        assert_eq!(finish(&state, false), Next::Finish, "asked for once");

        *state.practice.lock().unwrap() = Some(practice(vec![attempt("greedy", Some(300.0))]));
        let more = |x: f64| state.practice.lock().unwrap().as_mut().unwrap().job_mut().tries.push(attempt("next", Some(x)));
        assert_eq!(finish(&state, false), Next::Round);
        let said = round(&state, "Here are 300.", "", Some(Path::new("/s/log.jsonl"))).unwrap();
        assert!(said.contains("greedy: the first, 300") && said.contains("product construction") && said.contains("Here are 300.") && said.contains("/s/log.jsonl"), "{said}");
        more(400.0);
        assert_eq!(finish(&state, false), Next::Round, "it rose, so it goes on");
        more(399.0);
        assert_eq!(finish(&state, false), Next::Round);
        assert_eq!(finish(&state, false), Next::Finish);

        let mut p = practice(vec![attempt("greedy", Some(300.0))]);
        p.minutes = 25.0;
        p.began = Instant::now() - std::time::Duration::from_secs(24 * 60);
        *state.practice.lock().unwrap() = Some(p.clone());
        assert_eq!(finish(&state, false), Next::Finish, "the time is up");
        p.began = Instant::now();
        p.job_mut().limit = Some(300.0);
        *state.practice.lock().unwrap() = Some(p);
        assert_eq!(finish(&state, false), Next::Finish, "more is not possible");
    }

    #[test]
    fn something_good_to_look_at_is_made_not_practised() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = crate::tools::tests::test_context(dir.path());
        ctx.config_dir = dir.path().join(".c");
        let on_for = |best: bool, seen: bool, minutes: u32| {
            *ctx.state.practice.lock().unwrap() = None;
            heard(&ctx, &json!({"open": {"field": "logo design", "measure": "likes", "best": best, "seen": seen, "minutes": minutes}}), "a logo", "m");
            on(&ctx.state)
        };
        assert_eq!([on_for(false, true, 0), on_for(true, true, 0), on_for(false, true, 30), on_for(false, false, 0)], [false, true, true, true]);
    }

    #[test]
    fn rounds_need_a_reason() {
        let state = crate::tools::AppState::default();
        let first = |change: fn(&mut Practice)| {
            let mut p = practice(vec![attempt("greedy", Some(300.0))]);
            p.wanted = false;
            change(&mut p);
            *state.practice.lock().unwrap() = Some(p);
        };
        first(|_| {});
        assert_eq!(finish(&state, false), Next::Finish, "the person is there and has a whole version");
        assert_eq!(finish(&state, true), Next::Round, "nobody is there to say");
        first(|p| p.minutes = 30.0);
        assert_eq!(finish(&state, false), Next::Round, "time was given");
        first(|p| p.wanted = true);
        assert_eq!(finish(&state, false), Next::Round, "the best was asked for");
        end(&state);
        assert_eq!(finish(&state, true), Next::Finish);
    }

    #[test]
    fn the_best_version_is_kept_and_found_again() {
        let dir = tempfile::tempdir().unwrap();
        let (cwd, root) = (dir.path().join("w"), root(&dir.path().join("c")));
        std::fs::create_dir_all(cwd.join("sub")).unwrap();
        std::fs::write(cwd.join("sub/solver.py"), "print(1)").unwrap();
        let mut p = practice(vec![attempt("greedy", Some(300.0))]);
        (p.root, p.kept) = (root.clone(), true);
        p.record.way = "WAY: 1. product".into();
        p.save();
        let kept = root.join("cap-sets").join(folder("s1"));
        assert_eq!(keep(&kept, &cwd, &[], SystemTime::now() - std::time::Duration::from_secs(60)), Some(1));
        assert!(kept.join("sub/solver.py").is_file());
        assert_eq!(all(&root), [p.record.clone()]);
        let text = told(&p, 5);
        assert!(text.contains("WAY: 1. product") && text.contains("greedy: the first, 300") && text.contains("best-s1"), "{text}");
        assert!(listed(&dir.path().join("c")).contains("1. cap sets: the largest pile"));
    }
}
