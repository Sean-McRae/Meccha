//! The clock of the work.
//!
//! A model does not feel time pass: without being told it neither knows that
//! a step took four minutes nor that the run it works in is ended from
//! outside after twelve. Meccha measures both and says so where it matters:
//!
//! - what a step cost stands at the end of its result, with the cost of one
//!   piece when it made several of a kind: what the whole number would take
//!   is then known before a way of working is chosen;
//! - where there is a limit (the run is under `timeout` or was given
//!   `--time-limit`, a mission has its minutes, the person said how long),
//!   what is left of it stands there too;
//! - shortly before a run is ended from outside, the work stops and the
//!   model writes its message while somebody can still read it.
//!
//! How long a command is waited for, and how much time the last message
//! needs, follow from how fast this model is on this machine.

use crate::tools::AppState;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

/// Who ends the work when the time is up.
#[derive(Clone, Debug, PartialEq)]
pub enum Ends {
    /// The run is stopped from outside, and nothing reaches the person after.
    Run,
    /// The mission's own minutes.
    Mission,
    /// The person gave this long, in these words.
    Person(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Limit {
    pub until: Instant,
    pub whole: Duration,
    pub ends: Ends,
}

impl Limit {
    pub fn left(&self) -> Duration {
        self.until.saturating_duration_since(Instant::now())
    }
}

/// How long a step of the model takes before one was measured.
const STEP: Duration = Duration::from_secs(10);
/// A result that came quicker than this has nothing to say about time.
const WORTH_SAYING: Duration = Duration::from_secs(5);

#[derive(Default)]
struct Inner {
    began: Option<(Instant, SystemTime)>,
    run: Option<Limit>,
    person: Option<Limit>,
    /// The latest steps of the model.
    steps: VecDeque<Duration>,
    /// What was last said about the limit: how far it was used up, and what.
    said: Option<(u32, String)>,
}

#[derive(Default)]
pub struct Clock(Mutex<Inner>);

impl Clock {
    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// A request of the person's begins.
    pub fn begin(&self) {
        let run = of_this_run();
        let mut inner = self.inner();
        inner.began = Some((Instant::now(), SystemTime::now()));
        inner.person = None;
        inner.said = None;
        inner.run = run.or(inner.run.take());
    }

    /// Minutes the person gave for this request, if they gave a time.
    pub fn person_minutes(&self) -> Option<u64> {
        let inner = self.inner();
        let whole = inner.person.as_ref()?.whole;
        Some(whole.as_secs().div_ceil(60).max(1))
    }

    /// The run ends `whole` after now (for tests).
    #[cfg(test)]
    pub fn ends_in(&self, whole: Duration) {
        self.inner().run = Some(Limit { until: Instant::now() + whole, whole, ends: Ends::Run });
    }

    /// The person said how long it may take. `words` have to stand in what
    /// they wrote: a length made up is worse than none.
    pub fn person_gave(&self, request: &str, words: &str, minutes: f64) {
        let plain = |t: &str| t.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
        let words = words.trim();
        if words.is_empty() || !(minutes > 0.0 && minutes < 100_000.0) || !plain(request).contains(&plain(words)) {
            return;
        }
        let mut inner = self.inner();
        if let Some((began, _)) = inner.began {
            let whole = Duration::from_secs_f64(minutes * 60.0);
            inner.person = Some(Limit { until: began + whole, whole, ends: Ends::Person(words.to_string()) });
        }
    }

    pub fn note_step(&self, took: Duration) {
        let mut inner = self.inner();
        inner.steps.push_back(took);
        if inner.steps.len() > 9 {
            inner.steps.pop_front();
        }
    }

    /// How long a step of this model usually takes.
    fn step(&self) -> Duration {
        let mut steps: Vec<Duration> = self.inner().steps.iter().copied().collect();
        steps.sort();
        steps.get(steps.len() / 2).copied().unwrap_or(STEP)
    }

    /// How long somebody may check what was made in `work`: a small part of
    /// that, and long enough for some steps of this model however slow it is.
    /// What was made in a minute is not checked for longer than it took.
    pub fn for_a_check(&self, work: Duration) -> Duration {
        let step = self.step();
        let usual = Duration::from_secs(150).max(step * 8);
        let little = Duration::from_secs(60).max(step * 4);
        (work / 6).max((work / 3).clamp(little, usual)).min(usual.max(Duration::from_secs(600)))
    }

    /// How long a command has to be silent before what it said is worth a
    /// look: each look costs the model a step, and one that reports as it
    /// goes would cost it a step for every line.
    pub fn lull(&self) -> Duration {
        self.step().clamp(Duration::from_secs(2), Duration::from_secs(5))
    }

    /// How long that may be finished for when the time is over.
    pub fn for_the_last_word(&self) -> Duration {
        Duration::from_secs(60).max(self.step() * 4)
    }

    /// How long a command is waited for before it goes on by itself: going
    /// on costs the model a step or two, so waiting a few steps is cheaper.
    pub fn patience(&self) -> Duration {
        let wait = (self.step() * 4).clamp(Duration::from_secs(20), Duration::from_secs(120));
        // Of little time only a small part goes into waiting.
        self.work_left().map_or(wait, |left| wait.min(left / 8).max(Duration::from_secs(5)).min(left))
    }

    /// What is left of the time before this run is ended from outside.
    pub fn run_left(&self) -> Option<Duration> {
        self.inner().run.as_ref().map(Limit::left)
    }

    /// The part of it that can go into work: the last message needs the
    /// rest, about three steps of the model.
    pub fn work_left(&self) -> Option<Duration> {
        let (left, whole) = { let inner = self.inner(); let run = inner.run.as_ref()?; (run.left(), run.whole) };
        Some(left.saturating_sub((self.step() * 3).clamp(Duration::from_secs(20), Duration::from_secs(180)).min(whole / 4)))
    }

    /// Resolves when the time for work is over; never without a limit.
    pub async fn work_over(&self) {
        while let Some(left) = self.work_left().filter(|l| !l.is_zero()) {
            tokio::time::sleep(left.min(Duration::from_secs(5))).await;
        }
        if self.work_left().is_none() {
            std::future::pending::<()>().await;
        }
    }

    fn since(&self) -> Option<SystemTime> {
        self.inner().began.map(|(_, at)| at)
    }
}

/// The limit that comes first, whoever set it.
pub fn limit(state: &AppState) -> Option<Limit> {
    let mission = state.mission.lock().unwrap_or_else(|p| p.into_inner()).as_ref().filter(|m| m.is_live()).and_then(|m| {
        let whole = Duration::from_secs(m.ext.charter.as_ref()?.person_budget()? * 60);
        let gone = crate::mission::parse_time(&m.created_at).and_then(|t| (chrono::Utc::now() - t).to_std().ok()).unwrap_or_default();
        Some(Limit { until: Instant::now() + whole.saturating_sub(gone), whole, ends: Ends::Mission })
    });
    let inner = state.clock.inner();
    [inner.run.clone(), inner.person.clone(), mission].into_iter().flatten().min_by_key(|l| l.until)
}

/// `42 s`, `5m 10s`, `2h 39m`.
pub fn say(d: Duration) -> String {
    match d.as_secs() {
        s if s < 60 => format!("{s} s"),
        s if s < 3_600 => format!("{}m {:02}s", s / 60, s % 60),
        s => format!("{}h {:02}m", s / 3_600, s % 3_600 / 60),
    }
}

/// Seconds a piece takes, as exactly as it helps.
pub fn each(d: Duration) -> String {
    if d.as_secs() < 10 { format!("{:.1} s", d.as_secs_f64()) } else { say(d) }
}

/// `720`, `90s`, `12m`, `1h30m`, as `timeout` and people write them.
pub fn parse(text: &str) -> Option<Duration> {
    let (mut all, mut number) = (0.0, String::new());
    let text = text.trim().to_lowercase();
    for c in text.chars() {
        let unit = match c {
            '0'..='9' | '.' => {
                number.push(c);
                continue;
            }
            's' => 1.0,
            'm' => 60.0,
            'h' => 3_600.0,
            'd' => 86_400.0,
            _ => return None,
        };
        all += std::mem::take(&mut number).parse::<f64>().ok()? * unit;
    }
    if !number.is_empty() {
        all += number.parse::<f64>().ok()?;
    }
    (all > 0.0 && all < 1e9).then(|| Duration::from_secs_f64(all))
}

static GIVEN: OnceLock<Limit> = OnceLock::new();

/// `--time-limit`: from now on.
pub fn give_run(whole: Duration) {
    let _ = GIVEN.set(Limit { until: Instant::now() + whole, whole, ends: Ends::Run });
}

/// The limit this process runs under, found once: the one it was given, or
/// that of a `timeout` command it was started through.
fn of_this_run() -> Option<Limit> {
    static FOUND: OnceLock<Option<Limit>> = OnceLock::new();
    let found = FOUND.get_or_init(|| if cfg!(test) { None } else { under_timeout() });
    [GIVEN.get().cloned(), found.clone()].into_iter().flatten().min_by_key(|l| l.until)
}

/// The nearest end among the `timeout` commands above this process.
#[cfg(not(unix))]
fn under_timeout() -> Option<Limit> {
    None
}

/// The nearest end among the `timeout` commands above this process.
#[cfg(unix)]
fn under_timeout() -> Option<Limit> {
    let up: f64 = std::fs::read_to_string("/proc/uptime").ok()?.split_whitespace().next()?.parse().ok()?;
    // SAFETY: asks the system for a constant.
    let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as f64;
    let (mut pid, mut first): (i32, Option<Limit>) = (std::process::id() as i32, None);
    for _ in 0..64 {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        pid = stat.rsplit_once(')')?.1.split_whitespace().nth(1)?.parse().ok()?;
        if pid <= 0 {
            break;
        }
        let Ok(line) = std::fs::read(format!("/proc/{pid}/cmdline")) else { break };
        let words: Vec<String> = line.split(|b| *b == 0).map(|w| String::from_utf8_lossy(w).into_owned()).collect();
        let started = crate::daemon::process_start_time(pid).map(|t| t as f64 / ticks);
        if let (Some(whole), Some(started)) = (timeout_of(&words), started) {
            let left = Duration::from_secs_f64((whole.as_secs_f64() - (up - started)).max(0.0));
            let limit = Limit { until: Instant::now() + left, whole, ends: Ends::Run };
            if first.as_ref().is_none_or(|f| limit.until < f.until) {
                first = Some(limit);
            }
        }
    }
    first
}

/// The time in `timeout [options] TIME command…`.
#[cfg_attr(not(unix), allow(dead_code))]
fn timeout_of(words: &[String]) -> Option<Duration> {
    let program = words.first()?.rsplit('/').next()?;
    if !matches!(program, "timeout" | "gtimeout") {
        return None;
    }
    let mut rest = words[1..].iter();
    while let Some(word) = rest.next() {
        match word.as_str() {
            "-k" | "-s" | "--kill-after" | "--signal" => { rest.next(); }
            w if w.starts_with('-') => {}
            w => return parse(w),
        }
    }
    None
}

/// Pieces of one kind that came into being: `frames/f_#.png`, how many.
#[derive(Clone, Debug, PartialEq)]
pub struct Made {
    pub kind: String,
    pub count: usize,
}

/// The files below `dirs` that are newer than `since`.
fn new_files(dirs: &[&Path], since: SystemTime) -> Vec<(PathBuf, u64)> {
    let mut out: Vec<(PathBuf, u64)> = Vec::new();
    for dir in dirs {
        let found = crate::around::look(dir, 4, 5_000).filter(|e| e.file_type().is_some_and(|t| t.is_file()));
        for entry in found {
            let Ok(meta) = entry.metadata() else { continue };
            if meta.modified().is_ok_and(|m| m >= since) && !out.iter().any(|(p, _)| p == entry.path()) {
                out.push((entry.into_path(), meta.len()));
            }
        }
    }
    out.sort();
    out
}

/// The largest set of numbered files among them.
fn series(root: &Path, files: &[(PathBuf, u64)]) -> Option<Made> {
    let mut kinds: std::collections::BTreeMap<String, usize> = Default::default();
    for (path, size) in files {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if *size == 0 || !name.contains(|c: char| c.is_ascii_digit()) {
            continue;
        }
        let mut masked = String::new();
        for c in name.chars() {
            if !c.is_ascii_digit() { masked.push(c) } else if !masked.ends_with('#') { masked.push('#') }
        }
        let kind = path.strip_prefix(root).unwrap_or(path).with_file_name(masked).display().to_string();
        *kinds.entry(kind).or_default() += 1;
    }
    kinds.into_iter().max_by_key(|(_, n)| *n).filter(|(_, n)| *n > 1).map(|(kind, count)| Made { kind, count })
}

/// What a command made since `since`, where it works and in the scratch
/// folder; not the pictures a look-up beside it fetched meanwhile.
pub fn made(cwd: &Path, since: SystemTime) -> Option<Made> {
    let scratch = crate::permissions::scratch_dir();
    let dirs: Vec<&Path> = std::iter::once(cwd).chain(scratch.filter(|s| !s.starts_with(cwd) || crate::config::is_home_or_above(cwd))).collect();
    let mut files = new_files(&dirs, since);
    files.retain(|(path, _)| !scratch.is_some_and(|s| path.starts_with(s.join("pictures"))));
    series(cwd, &files)
}

/// What a step cost, for the end of its result; nothing for a quick one.
pub fn cost(state: &AppState, took: Duration, made: Option<&Made>) -> Option<String> {
    if took < WORTH_SAYING {
        return None;
    }
    let mut out = format!("took {}", say(took));
    let limit = limit(state);
    let one = made.map(|m| took / m.count as u32).filter(|one| one.as_millis() >= 500);
    if let (Some(m), Some(one)) = (made, one) {
        out.push_str(&format!(": {} files {}, {} each", m.count, m.kind, each(one)));
    }
    // What is left is told where something can be reckoned with it. Said after
    // every step it was a countdown, and work was handed in at half time.
    if let (Some(limit), Some(one)) = (&limit, one) {
        let left = state.clock.work_left().map_or(limit.left(), |w| w.min(limit.left()));
        out.push_str(&format!("; {} of {} left, room for about {} more like these", say(limit.left()), say(limit.whole), (left.as_secs_f64() / one.as_secs_f64()) as u64));
    }
    Some(format!("[{out}]"))
}

fn size(bytes: u64) -> String {
    crate::tools::human_bytes(bytes)
}

/// What lies in the person's folder since the request, and what of it does
/// not open.
fn there(cwd: &Path, since: SystemTime) -> String {
    let files = new_files(&[cwd], since);
    if files.is_empty() {
        let home = crate::config::is_home_or_above(cwd);
        return if home { "nothing on its first level (it is the home folder, so what lies deeper was not looked at)" } else { "nothing" }.into();
    }
    let mut named: Vec<String> = files.iter().take(8).map(|(p, bytes)| {
        let broken = broken(p).map(|why| format!(", {why}")).unwrap_or_default();
        format!("{} ({}{broken})", p.strip_prefix(cwd).unwrap_or(p).display(), size(*bytes))
    }).collect();
    if files.len() > named.len() {
        named.push(format!("and {} more", files.len() - 8));
    }
    named.join(", ")
}

/// The lines about time in the live state. They change rarely: with a limit
/// when half, three quarters and seven eighths of it are gone.
pub fn state_lines(state: &AppState, cwd: &Path) -> Option<String> {
    let limit = limit(state).filter(|l| l.ends != Ends::Mission)?;
    let gone = 1.0 - (limit.left().as_secs_f64() / limit.whole.as_secs_f64()).min(1.0);
    let far = match gone {
        g if g >= 0.875 => 3,
        g if g >= 0.75 => 2,
        g if g >= 0.5 => 1,
        _ => 0,
    };
    if let Some((_, text)) = state.clock.inner().said.as_ref().filter(|(at, _)| *at == far) {
        return Some(text.clone());
    }
    let since = state.clock.since()?;
    let whole = say(limit.whole);
    let who = match &limit.ends {
        Ends::Person(words) => format!("the person gave {whole} (\"{words}\")"),
        _ => format!("{whole} in all. Shortly before the end you are asked for your last message to the person, and what is in their folder stays"),
    };
    // Facts only: a clock that pushes makes a model stop early.
    let left = limit.left();
    let mut text = format!("Time limit: {who}. {} gone, {} left.", say(limit.whole.saturating_sub(left)), say(left));
    if far > 0 {
        text.push_str(&format!(" New in the person's folder so far: {}.", there(cwd, since)));
    }
    state.clock.inner().said = Some((far, text.clone()));
    Some(text)
}

/// Said when the time for work is over: only the message is left to write.
pub fn time_is_up(state: &AppState, cwd: &Path, answered: bool) -> String {
    let files = state.clock.since().map(|since| there(cwd, since)).unwrap_or_default();
    let left = state.clock.run_left().unwrap_or_default();
    let alone = if answered { "it comes after the answer you gave, which they get as well" } else { "it is the only thing they get, and nothing you wrote before has reached them" };
    format!("<time_is_up>\nThis run is ended from outside in {}. Nothing can be made or run any more; what was still running has been stopped. Write the message to the person now, without any call: {alone}. New in their folder: {files}. Say what of it is what they asked for and how to open it, and plainly what is missing, unfinished or was never tried.\n</time_is_up>", say(left))
}

/// For a run that is ended before it said anything: what is there.
pub fn cut_short(cwd: &Path, since: SystemTime) -> String {
    format!("This run was ended before it was finished, so there is no closing message. New in the folder: {}. None of it was checked at the end.", there(cwd, since))
}

/// How far something that runs has come, read from what it prints or tells.
#[derive(Default)]
pub struct Progress(Vec<(Instant, f64, f64)>);

/// The last `12/480` or `37 %` in a text: how much is done, and of what.
fn reading(text: &str) -> Option<(f64, f64)> {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"(\d+(?:\.\d+)?)\s*(?:%|/\s*(\d+(?:\.\d+)?))").unwrap());
    text.lines().rev().find_map(|line| {
        re.captures_iter(line).filter_map(|c| {
            let done: f64 = c[1].parse().ok()?;
            let total = c.get(2).map_or(Some(100.0), |t| t.as_str().parse().ok())?;
            (total > 1.0 && done <= total).then_some((done, total))
        }).last()
    })
}

impl Progress {
    /// Look at what it printed last.
    pub fn look(&mut self, tail: &str) {
        self.add(Instant::now(), reading(tail));
    }

    /// How much is done, from who knows.
    pub fn count(&mut self, done: f64, total: f64) {
        self.add(Instant::now(), Some((done, total)));
    }

    fn add(&mut self, at: Instant, seen: Option<(f64, f64)>) {
        let Some((done, total)) = seen else { return };
        // Something else is counted now, or it began again.
        if self.0.last().is_some_and(|(_, d, t)| *t != total || done < *d) {
            self.0.clear();
        }
        if self.0.last().is_none_or(|(_, d, _)| done > *d) {
            self.0.push((at, done, total));
        }
    }

    /// How long until it is done, once it was seen to move and to say of how
    /// much.
    pub fn left(&self) -> Option<Duration> {
        let ((t0, d0, _), (t1, d1, total)) = (self.0.first()?, self.0.last()?);
        let seen = t1.duration_since(*t0);
        let pace = (d1 - d0) / seen.as_secs_f64();
        // One unit is enough when it took long enough to be measured.
        if (self.0.len() < 3 && seen < Duration::from_secs(5)) || !pace.is_finite() || pace <= 0.0 {
            return None;
        }
        Some(Duration::from_secs_f64(((total - d1) / pace).min(1e8)).saturating_sub(t1.elapsed()))
    }

    /// `12 of 480 done, at this pace about 2h 39m more`.
    pub fn text(&self) -> Option<String> {
        let (_, done, total) = self.0.last()?;
        let so_far = match *total {
            100.0 => format!("{done:.0} % done"),
            total => format!("{done:.0} of {total:.0} done"),
        };
        Some(match self.left() {
            Some(left) => format!("{so_far}, at this pace about {} more", say(left)),
            None => so_far,
        })
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    const S: fn(u64) -> Duration = Duration::from_secs;

    #[test]
    fn times_are_read_and_said() {
        assert_eq!(["720", "90s", "12m", "1h30m", "0.5h", " 2 d"].map(parse), [Some(S(720)), Some(S(90)), Some(S(720)), Some(S(5_400)), Some(S(1_800)), None]);
        assert_eq!([parse(""), parse("soon"), parse("0")], [None, None, None]);
        assert_eq!([42, 310, 9_540].map(|s| say(S(s))), ["42 s", "5m 10s", "2h 39m"]);
    }

    #[test]
    fn a_timeout_above_the_run_is_its_limit() {
        let of = |line: &str| timeout_of(&line.split(' ').map(str::to_string).collect::<Vec<_>>());
        assert_eq!(of("timeout -s INT -k 20 720 meccha -p x"), Some(S(720)));
        assert_eq!(of("/usr/bin/timeout --kill-after=5 --foreground 12m bash run.sh"), Some(S(720)));
        assert_eq!((of("bash timeout 5"), of("timeout")), (None, None));
    }

    #[test]
    fn a_step_says_what_one_piece_costs_and_how_many_fit() {
        let state = AppState::default();
        assert_eq!(cost(&state, S(2), None), None);
        assert_eq!(cost(&state, S(61), None).as_deref(), Some("[took 1m 01s]"));
        let three = Made { kind: "frames/f_#.png".into(), count: 3 };
        assert_eq!(cost(&state, S(60), Some(&three)).as_deref(), Some("[took 1m 00s: 3 files frames/f_#.png, 20 s each]"));
        state.clock.ends_in(S(400));
        let said = cost(&state, S(60), Some(&three)).unwrap();
        assert!(said.contains("of 6m 40s left, room for about 18 more"), "{said}");
        // No countdown behind every step.
        assert_eq!(cost(&state, S(61), None).as_deref(), Some("[took 1m 01s]"));
    }

    #[test]
    fn numbered_files_are_one_kind() {
        let dir = tempfile::tempdir().unwrap();
        let start = SystemTime::now() - S(5);
        std::fs::create_dir(dir.path().join("frames")).unwrap();
        for i in 0..3 {
            std::fs::write(dir.path().join(format!("frames/f_{i:04}.png")), "x").unwrap();
        }
        std::fs::write(dir.path().join("film.py"), "x").unwrap();
        assert_eq!(made(dir.path(), start), Some(Made { kind: "frames/f_#.png".into(), count: 3 }));
        assert_eq!(made(dir.path(), SystemTime::now() + S(60)), None);
        // What was looked up meanwhile is no work of the command.
        let own: &'static Path = Box::leak(tempfile::tempdir().unwrap().into_path().into_boxed_path());
        crate::permissions::TEST_SCRATCH.set(Some(own));
        std::fs::create_dir_all(own.join("pictures/boats")).unwrap();
        for i in 0..9 {
            std::fs::write(own.join(format!("pictures/boats/{i}-boat.jpg")), "x").unwrap();
        }
        assert_eq!(made(dir.path(), start).map(|m| m.count), Some(3));
        std::fs::remove_dir_all(own).unwrap();
    }

    #[test]
    fn a_count_that_moves_tells_when_it_is_done() {
        let start = Instant::now().checked_sub(S(60)).unwrap();
        let mut p = Progress::default();
        for (at, line) in [(0, "Fra: 3/480"), (20, "Fra: 4/480"), (40, "Fra: 5/480"), (60, "Fra: 6/480 saved 12/25/2026 x")] {
            p.add(start + S(at), reading(line.split(" saved").next().unwrap()));
        }
        let left = p.left().unwrap().as_secs();
        assert!((9_400..=9_480).contains(&left), "{left}");
        assert!(p.text().unwrap().starts_with("6 of 480 done, at this pace about 2h 3"));
        // The first unit that was long enough to be measured says it already.
        let mut p = Progress::default();
        p.add(start, reading("Fra: 1/480"));
        assert_eq!(p.left(), None);
        p.add(start + S(60), reading("Fra: 2/480"));
        assert!((28_600..=28_680).contains(&p.left().unwrap().as_secs()));
        // Another count, or one that never moved, promises nothing.
        p.add(start + S(60), reading("1/3 tests"));
        assert_eq!((p.left(), p.text().as_deref()), (None, Some("1 of 3 done")));
        assert_eq!(reading("12 passed"), None);
        assert_eq!(reading("a\r 37.5% 1.2MB/s\nnote"), Some((37.5, 100.0)));
    }

    #[test]
    fn the_persons_words_set_a_limit_only_when_they_wrote_them() {
        let state = AppState::default();
        state.clock.begin();
        state.clock.person_gave("Make a poster, I leave in 10 minutes", "one hour", 60.0);
        assert_eq!(limit(&state), None);
        state.clock.person_gave("Make a poster, I leave in 10  Minutes", "in 10 minutes", 10.0);
        let limit = limit(&state).unwrap();
        assert_eq!((limit.whole, limit.ends), (S(600), Ends::Person("in 10 minutes".into())));
        // They wait, but nothing ends the run.
        assert_eq!((state.clock.run_left(), state.clock.work_left()), (None, None));
    }

    #[test]
    fn what_is_said_about_the_limit_changes_rarely_and_tells_what_is_there() {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::default();
        state.clock.begin();
        assert_eq!(state_lines(&state, dir.path()), None);
        state.clock.ends_in(S(720));
        let first = state_lines(&state, dir.path()).unwrap();
        assert!(first.starts_with("Time limit: 12m 00s in all") && first.contains(" gone, "), "{first}");
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(state_lines(&state, dir.path()).unwrap(), first);
        std::fs::write(dir.path().join("film.py"), "print()").unwrap();
        state.clock.inner().run.as_mut().unwrap().until = Instant::now() + S(300);
        let half = state_lines(&state, dir.path()).unwrap();
        assert!(half.contains("so far: film.py (7 B)"), "{half}");
        assert!(time_is_up(&state, dir.path(), false).contains("film.py (7 B)"));
    }

    #[test]
    fn a_check_takes_a_small_part_of_the_work_and_some_steps_of_a_slow_model() {
        let (clock, secs) = (Clock::default(), Duration::from_secs);
        assert_eq!([30, 60, 300, 600, 1_320, 36_000].map(|work| clock.for_a_check(secs(work)).as_secs()), [60, 60, 100, 150, 220, 600]);
        assert_eq!(clock.for_the_last_word(), secs(60));
        (0..5).for_each(|_| clock.note_step(secs(90)));
        assert_eq!((clock.for_a_check(secs(60)), clock.for_the_last_word()), (secs(360), secs(360)));
        assert_eq!((clock.for_a_check(secs(3_600)), clock.lull()), (secs(720), secs(5)));
    }

    #[test]
    fn waiting_follows_the_pace_of_the_model() {
        let clock = Clock::default();
        assert_eq!(clock.patience(), S(40));
        for s in [30, 25, 200] {
            clock.note_step(S(s));
        }
        assert_eq!(clock.patience(), S(120));
        for _ in 0..9 {
            clock.note_step(S(3));
        }
        assert_eq!(clock.patience(), S(20));
        clock.ends_in(S(30));
        assert!(clock.patience() == S(5) && clock.work_left().unwrap() > S(20));
        clock.ends_in(S(720));
        assert_eq!(clock.patience(), S(20));
    }
}
