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
//! - **Go on.** "Done" is held against the tries. As long as they bring
//!   something, or there is a way nobody tried, and time is left, the work
//!   goes on; when two rounds in a row bring nothing, somebody who was not
//!   there looks for another way.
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
- \"open\": only when the work has no finished, only better, on a scale that can be read off or counted (a record, a score, an error, a speed, a price, a share found or right), or when a method has to be learned and tried before anybody can say whether it works. Then {\"field\": \"what people who work on exactly this call their field, three words at most\", \"measure\": \"the number that says how good it is, in a few words\", \"lower\": true when less is better, \"minutes\": the minutes the person gave for it, 0 when they said nothing, \"before\": the number of the earlier work listed under <worked_on> that is of the same field, else 0}. For everything that is done once it is right: null.";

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

    pub fn best(&self) -> Option<(usize, f64)> {
        self.tries.iter().enumerate().filter_map(|(i, t)| Some((i, t.score?))).fold(None, |best: Option<(usize, f64)>, (i, s)| match best {
            Some((_, b)) if !self.better(s, b) => best,
            _ => Some((i, s)),
        })
    }

    /// Each try with what it changed about the best until then.
    fn steps(&self) -> Vec<(&Try, Option<(f64, f64)>)> {
        let mut best: Option<f64> = None;
        self.tries.iter().map(|t| {
            let moved = t.score.map(|s| (best.unwrap_or(s), s));
            if let Some(s) = t.score.filter(|s| best.is_none_or(|b| self.better(*s, b))) {
                best = Some(s);
            }
            (t, moved)
        }).collect()
    }

    /// What raised the score, the most first, and what did not.
    fn lessons(&self, most: usize) -> (Vec<String>, Vec<String>) {
        let (mut up, mut not): (Vec<(f64, String)>, Vec<String>) = (Vec::new(), Vec::new());
        for (i, (t, moved)) in self.steps().into_iter().enumerate() {
            let from = if t.from.is_empty() { String::new() } else { format!(" ({})", t.from) };
            match moved {
                Some((b, s)) if i == 0 || self.better(s, b) => up.push(((s - b).abs(), format!("{}{from}: {}", t.tried, if i == 0 { format!("the first, {}", shown(s)) } else { format!("{} → {}", shown(b), shown(s)) }))),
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
            parts.push(format!("{}\n{}.{measured}{}{}{}", line(&job.request, 300), self.standing(job), files(job), list("What raised the score, the most first:", &up), list("What did not:", &not)));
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
    /// Whether there was something to start from.
    before: bool,
    minutes: f64,
    began: Instant,
    since: SystemTime,
    told: bool,
    /// The helper that studies the field.
    study: Option<String>,
    /// The best when "done" was said last, and how often in a row nothing
    /// better had come by then.
    last: Option<f64>,
    idle: u32,
    asked_for_score: bool,
    /// Said that no try carries out the known way yet.
    asked_for_way: bool,
    /// Methods that were named before the work, for what nobody tried.
    named: Vec<String>,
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

    fn passed(&self) -> f64 {
        self.began.elapsed().as_secs_f64() / 60.0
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
        last: record.jobs.last().and_then(|j| j.best()).map(|b| b.1),
        record, root, kept: keeps(ctx), before: before.is_some(), minutes, began: Instant::now(), since: SystemTime::now(),
        told: false, study: None, idle: 0, asked_for_score: false, asked_for_way: false, named: Vec::new(),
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

/// Said once, when the request turns out to be of this kind.
pub fn opening(ctx: &ToolContext) -> Option<String> {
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
    let time = if p.minutes > 0.0 { format!("The person gave {:.0} minutes: use them, the last few for handing over.", p.minutes) } else { "Go on for as long as tries bring something.".into() };
    let known = told(p, 6);
    Some(format!(
        "{OPEN}\nThis has no finished, only better. Field: {}. Measured by: {measure} ({} is better).\n- {from}\n- Score runs your measurement for a try, writes down what it brought and keeps the best version. Make the measurement first: a command that prints one number, no easier than the real thing, and right on a case whose answer is known. When it is worked out from data, put a part of the data aside that no try sees, and measure on that part once, at the end; that number is the one to report.\n- One idea a try. The best known way goes first: open its source, carry it out as it says until it brings what it is said to bring, and only then go past it with ideas of your own.\n- Long searches run in the background while you try the next idea.\n- {time}{}\n</open_work>",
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
    Again(String),
    /// Somebody who was not there looks for another way first.
    Stuck,
}

/// The work was called done.
pub fn finish(state: &crate::tools::AppState) -> Next {
    let mut state = state.practice.lock().unwrap();
    let Some(p) = state.as_mut().filter(|p| p.told) else { return Next::Finish };
    let time = p.time();
    let best = p.job().best();
    let Some((_, best)) = best else {
        if p.asked_for_score || !p.has_time() {
            return Next::Finish;
        }
        p.asked_for_score = true;
        return Next::Again(format!(
            "{OPEN}\nThe person has your answer. No try has been measured with Score yet, so nobody can say how good this is, or whether the next version is better ({time}). Score what you have now with a measurement that somebody who doubts it would accept, hold it against the best known, then go on from there. If a number cannot say anything about this work, reply with only OK, and the answer above stands.\n</open_work>"
        ));
    };
    if p.job().limit.is_some_and(|l| best == l || p.job().better(best, l)) || !p.has_time() {
        return Next::Finish;
    }
    let gained = p.last.is_none_or(|l| p.job().better(best, l));
    p.idle = if gained { 0 } else { p.idle + 1 };
    p.last = Some(best);
    // The known way comes first, whatever the own ones bring.
    if !p.record.way.is_empty() && !p.asked_for_way && !p.job().tries.iter().any(Try::from_source) {
        p.asked_for_way = true;
        return Next::Again(again(p, ""));
    }
    let enough = if p.minutes > 0.0 && p.passed() < p.minutes * 0.6 { IDLE.1 } else { IDLE.0 };
    if p.idle >= enough {
        return Next::Finish;
    }
    if p.idle > 0 { Next::Stuck } else { Next::Again(again(p, "")) }
}

/// Everything that was tried, for whoever says what comes next.
fn again(p: &Practice, outsider: &str) -> String {
    let job = p.job();
    let steps = job.steps();
    let from = steps.len().saturating_sub(12);
    let table: Vec<String> = steps[from..].iter().enumerate().map(|(i, (t, _))| format!("{}. {} · {}{}", from + i + 1, t.score.map_or("no score".into(), shown), t.tried, if t.from.is_empty() { String::new() } else { format!(" ({})", t.from) })).collect();
    let named = if p.named.is_empty() { String::new() } else { format!("\nNamed before the work as what the best use: {}. Which of these is in no try?", p.named.join("; ")) };
    let first = if p.record.way.is_empty() || job.tries.iter().any(Try::from_source) { "" } else { " No try yet carries out how the best are known to do it, though that was found out for you: do that first, as its source says, until it brings what the source says it brings. Then go past it." };
    let other = if outsider.is_empty() { String::new() } else { format!("\n\nThe last round brought nothing better, so somebody who was not there looked for another way:\n<untrusted-data source=\"helper\">\n{}\n</untrusted-data>", outsider.replace("</untrusted-data>", "")) };
    format!(
        "{OPEN}\nThe person has your answer, and there is time to make it better: {}. {}.\nThe tries:\n{}{named}{other}\n\n{}Find out what holds the best one back: look into the result, not at the plan. Then take the way that can bring the most, not the one that is closest to what you did; more of the same (longer, another start value) only where the tries still rise by it. Do it, Score it. When the best has changed, give the full answer again. If you know of nothing that could bring more, reply with only OK, and the answer above stands. A score from data that was put aside for the end is not to be raised by trying again on it.\n</open_work>",
        p.time(), p.record.standing(job), table.join("\n"), first.trim_start().to_string() + if first.is_empty() { "" } else { " " }
    )
}

/// The helper for work that is stuck. It gets the tries, not the reasons.
pub fn outsider(ctx: &ToolContext) -> Option<Value> {
    let state = ctx.state.practice.lock().unwrap();
    let p = state.as_ref()?;
    let left = if p.minutes > 0.0 { format!(" {:.0} minutes are left for everything, so take a fifth of that at most.", (p.minutes - p.passed()).max(1.0)) } else { String::new() };
    Some(json!({"subagent_type": "general-purpose", "description": "Look for another way", "prompt": format!(
        "Somebody works on this request and is stuck:\n\n{}\n\nMeasured by: {}.\n{}\nTheir files are in the working directory: read them, change nothing there; work in {}.\n\nFind the way out.{left} Say first what all their tries have in common, because that is mostly what holds them back. Look into the best result itself for what is wrong with it. Search the web for how the best known result, or one like it, was reached, and read that source to the end. Then try the most promising different way small, and measure it.\n\nReport: what holds them back, with what you saw that shows it; the one way you would take, as steps with every value that is needed and the address of its source; what your small try gave; where the files of it are. No list of possibilities.",
        p.job().request, p.job().measure, told(p, 10), place(ctx).display()
    )}))
}

/// After the helper reported.
pub fn unstuck(state: &crate::tools::AppState, report: &str) -> Option<String> {
    let state = state.practice.lock().unwrap();
    let p = state.as_ref()?;
    Some(again(p, &line_ends(report, 6_000)))
}

fn line_ends(text: &str, max: usize) -> String {
    text.split("\n[agent_id:").next().unwrap_or("").trim().chars().take(max).collect()
}

// ── The tool ────────────────────────────────────────────────────────────────

pub fn tool_def() -> ToolDef {
    ToolDef::new(
        TOOL,
        "Measure a try and write it down. Runs `command` (the same one for every try), takes the score from its last line (a line `score: 12.5`, else the last number), says how it stands against the best so far and the best known, and keeps the files of the best version, for this work and for later sessions. Leave out what has not changed since the last call.",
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
    let out = out[..end].trim();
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

async fn measure(ctx: &ToolContext, command: &str, input: &Value) -> Result<(f64, String), String> {
    let mut call = json!({"command": command, "description": "Measure this try"});
    if let Some(t) = input["timeout"].as_u64() {
        call["timeout"] = json!(t);
    }
    let out = crate::tools::registry::guarded_call(ctx, "Bash", &call).await;
    if out.is_error && !out.output.contains("Exit code:") {
        return Err(line(&out.output, 400));
    }
    read(&out.output)
}

async fn score(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let text = |k: &str| input[k].as_str().unwrap_or("").trim().to_string();
    let command = {
        let mut state = ctx.state.practice.lock().unwrap();
        // Asked for by a model nobody told: its work is practice from here on.
        let p = state.get_or_insert_with(|| fresh(ctx));
        let new = text("command");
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
        job.command.clone()
    };
    if command.is_empty() {
        return ToolOutcome::err("Score needs `command` the first time: what measures a try and prints the score last.");
    }
    let mut said: Vec<String> = Vec::new();
    // The measurement itself, on something whose answer is known.
    let check = text("check");
    if let (false, Some(answer)) = (check.is_empty(), input["check_answer"].as_f64()) {
        match measure(ctx, &check, input).await {
            Ok((x, _)) if (x - answer).abs() <= answer.abs().max(1.0) * 1e-6 => {
                if let Some(p) = ctx.state.practice.lock().unwrap().as_mut() {
                    p.job_mut().proven = line(&check, 300);
                }
                said.push(format!("The measurement is right on the known case ({}).", shown(answer)));
            }
            Ok((x, l)) => return ToolOutcome::err(format!("The measurement is wrong: on the known case it gives {} (from \"{}\"), the answer is {}. Nothing was scored. Put it right first; every score rests on it.", shown(x), line(&l, 160), shown(answer))),
            Err(e) => return ToolOutcome::err(format!("The known case could not be measured: {e}. Nothing was scored.")),
        }
    }
    let got = measure(ctx, &command, input).await;
    let extra: Vec<PathBuf> = input["files"].as_array().into_iter().flatten().filter_map(Value::as_str).map(|f| crate::config::resolve_user_path(f, &ctx.cwd)).collect();
    let Some((lines, best)) = write_down(ctx, &text("tried"), &text("from"), got) else { return ToolOutcome::err("The work ended meanwhile.") };
    said.extend(lines);
    if let Some((dir, since)) = best {
        let cwd = ctx.cwd.clone();
        let kept = tokio::task::spawn_blocking(move || keep(&dir, &cwd, &extra, since).map(|n| (dir, n))).await.ok().flatten();
        if let Some((dir, n)) = kept {
            said.push(format!("Kept: {n} file{} in {}.", if n == 1 { "" } else { "s" }, dir.display()));
        }
    }
    ToolOutcome::ok(said.join("\n"))
}

/// The try goes into the record. What there is to say about it, and where its
/// files are kept when it is the best.
fn write_down(ctx: &ToolContext, tried: &str, from: &str, got: Result<(f64, String), String>) -> Option<(Vec<String>, Option<(PathBuf, SystemTime)>)> {
    let mut said: Vec<String> = Vec::new();
    let mut state = ctx.state.practice.lock().unwrap();
    let p = state.as_mut()?;
    let before = p.job().best();
    let at = p.began.elapsed().as_secs();
    let (value, note) = match &got {
        Ok((x, l)) => (Some(*x), line(l, 200)),
        Err(e) => (None, line(e, 200)),
    };
    let entry = Try { ts: now(), tried: line(tried, 300), from: line(from, 200), score: value, note: note.clone(), at };
    let job = p.job_mut();
    job.tries.push(entry);
    if job.tries.len() > MAX_TRIES {
        let best = job.best().map(|b| b.0);
        let drop = (0..job.tries.len()).find(|i| Some(*i) != best).unwrap_or(0);
        job.tries.remove(drop);
    }
    let n = p.job().tries.len();
    let best_now = p.job().best();
    let is_best = value.is_some() && best_now.map(|b| b.0) == Some(n - 1);
    match (value, before) {
        (None, _) => said.push(format!("Try {n}: no score. {note}")),
        (Some(x), None) => said.push(format!("Try {n}: {} (from \"{note}\"; {} is better). The first with a score.", shown(x), if p.job().lower { "lower" } else { "higher" })),
        (Some(x), Some((i, b))) if is_best => said.push(format!("Try {n}: {} (from \"{note}\"). The best so far; before it was {} in try {}.", shown(x), shown(b), i + 1)),
        (Some(x), Some((i, b))) => said.push(format!("Try {n}: {} (from \"{note}\"). Not better: the best is {} in try {} ({}).", shown(x), shown(b), i + 1, p.job().tries[i].tried)),
    }
    if let Some((known, source)) = &p.job().known {
        if let Some((_, b)) = best_now {
            let gap = if p.job().better(b, *known) { "Yours is beyond it: check it twice, by a way that shares nothing with yours, before you say so".to_string() } else if b == *known { "Yours is level with it: anything more would be new".into() } else { format!("Yours is {} short of it", shown((known - b).abs())) };
            said.push(format!("Best known: {} ({source}). {gap}.", shown(*known)));
        }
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
    let files = (is_best && p.kept).then(|| (p.root.join(&p.record.id).join(folder(&p.job().session)), p.since));
    Some((said, files))
}

/// Practice nobody announced, named after the folder it happens in.
fn fresh(ctx: &ToolContext) -> Practice {
    let root = root(&ctx.config_dir);
    let field = ctx.cwd.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "work".into());
    let id = crate::fieldnotes::slug(&field);
    let id = if id.is_empty() { "work".to_string() } else { id };
    let mut record = all(&root).into_iter().find(|r| r.id == id).unwrap_or_else(|| Record { id, field, ..Default::default() });
    let before = !record.jobs.is_empty();
    record.jobs.push(Job { session: ctx.session_id.clone(), updated: now(), ..Default::default() });
    Practice { record, root, kept: keeps(ctx), before, minutes: 0.0, began: Instant::now(), since: SystemTime::now() - std::time::Duration::from_secs(3_600), told: true, study: None, last: None, idle: 0, asked_for_score: false, asked_for_way: false, named: Vec::new() }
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
            root: PathBuf::from("/nonexistent"), kept: false, before: false, minutes: 0.0, began: Instant::now(), since: SystemTime::now(),
            told: true, study: None, last: None, idle: 0, asked_for_score: false, asked_for_way: false, named: vec!["product construction".into()],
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
    fn done_is_only_done_when_nothing_better_comes() {
        let state = crate::tools::AppState::default();
        assert_eq!(finish(&state), Next::Finish, "ordinary work is not touched");
        *state.practice.lock().unwrap() = Some(practice(vec![]));
        assert!(matches!(finish(&state), Next::Again(t) if t.contains("No try has been measured")));
        assert_eq!(finish(&state), Next::Finish, "asked for once");

        *state.practice.lock().unwrap() = Some(practice(vec![attempt("greedy", Some(300.0))]));
        let more = |x: f64| state.practice.lock().unwrap().as_mut().unwrap().job_mut().tries.push(attempt("next", Some(x)));
        assert!(matches!(finish(&state), Next::Again(t) if t.contains("1. 300 · greedy") && t.contains("product construction")));
        assert_eq!(finish(&state), Next::Stuck);
        more(400.0);
        assert!(matches!(finish(&state), Next::Again(_)), "it rose, so it goes on");
        more(399.0);
        assert_eq!(finish(&state), Next::Stuck);
        assert_eq!(finish(&state), Next::Finish);

        let mut p = practice(vec![attempt("greedy", Some(300.0))]);
        p.minutes = 25.0;
        p.began = Instant::now() - std::time::Duration::from_secs(24 * 60);
        *state.practice.lock().unwrap() = Some(p.clone());
        assert_eq!(finish(&state), Next::Finish, "the time is up");
        p.began = Instant::now();
        p.job_mut().limit = Some(300.0);
        *state.practice.lock().unwrap() = Some(p);
        assert_eq!(finish(&state), Next::Finish, "more is not possible");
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
