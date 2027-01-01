//! What the page showed while steps ran: `batch {steps, film}`.
//!
//! One picture after an action says nothing about how a thing moves. With
//! `film` every picture the page draws meanwhile is kept, and the reply has
//! up to twelve of them, timed, with what was done when, and how often the
//! page drew: enough to play a game, watch an animation or feel a drag.

use super::*;
use crate::browser::capture::drive::{self, Own, See};
use crate::browser::input::hands::{list_told, part_of};
use crate::browser::input::secret;
use crate::tools::so_far;
use crate::browser::stream::{screencast::ConsumerGuard, stream_state};
use std::collections::HashSet;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

/// Pictures on the sheet.
const SHOWN: usize = 12;
/// Kept while it runs; when there are more, every other one goes.
const KEPT: usize = 480;
/// How long the page is watched after the last step, and at most when asked.
const AFTER: f64 = 0.6;
const LONGEST: f64 = 120.0;

/// Counts what the page draws until it is asked.
const COUNT_JS: &str = "(() => { const k = Symbol.for('meccha.draws'); if (window[k]) window[k].on = false; const c = window[k] = {n: 0, on: true, t: performance.now()}; \
    const f = () => { if (c.on) { c.n++; requestAnimationFrame(f); } }; requestAnimationFrame(f); return 1; })()";
const COUNTED_JS: &str = "(() => { const c = window[Symbol.for('meccha.draws')]; if (!c) return null; c.on = false; return c.n / Math.max(0.001, (performance.now() - c.t) / 1000); })()";

/// The keys the page's own code names, on a page of this computer: what a
/// person may press. Libraries name many that lead nowhere.
const KEYS_JS: &str = r#"(async () => { if (!/^(localhost|127\.|0\.0\.0\.0|\[::1\]|$)/.test(location.hostname)) return []; const own = [...document.scripts].filter(s => !s.src).map(s => s.textContent);
    const from = new Set(performance.getEntriesByType('resource').map(e => e.name).concat([...document.scripts].map(s => s.src)).filter(n => n.startsWith(location.origin) && /\.m?[jt]sx?(\?|$)/.test(n) && !/node_modules|vendor|\/lib\/|three|\.min\./.test(n)));
    for (const url of [...from].slice(0, 60)) { try { own.push(await (await fetch(url)).text()); } catch {} }
    const keys = new Set(); for (const text of own) for (const m of text.matchAll(/['"`](Key[A-Z]|Digit\d|Arrow(?:Up|Down|Left|Right)|Space|Enter|Escape|Tab|(?:Shift|Control|Alt)(?:Left|Right))['"`]/g)) keys.add(m[1]);
    return [...keys].sort(); })()"#;

type Kept = Vec<(f64, Arc<String>)>;

/// A key by the name code knows it by: `d` is KeyD, a space is Space.
fn key_name(key: &str) -> String {
    let one = key.chars().next().filter(|_| key.chars().count() == 1);
    match one {
        Some(c) if c.is_ascii_alphabetic() => format!("Key{}", c.to_ascii_uppercase()),
        Some(c) if c.is_ascii_digit() => format!("Digit{c}"),
        Some(' ') => "Space".into(),
        _ => match key.to_ascii_lowercase().as_str() {
            "space" | "spacebar" => "Space".into(),
            "up" | "down" | "left" | "right" => format!("Arrow{}{}", key[..1].to_ascii_uppercase(), key[1..].to_ascii_lowercase()),
            "esc" => "Escape".into(),
            "return" => "Enter".into(),
            _ => key.to_string(),
        },
    }
}

/// What the one step of a batch answered, beyond that it was done.
fn answer_of(o: &Outcome) -> Option<String> {
    let mut said = o.body.get("steps")?.get(0)?.as_object()?.clone();
    said.retain(|k, v| !matches!(k.as_str(), "action" | "ok" | "error") && !v.is_null() && v != "see below");
    (!said.is_empty()).then(|| Value::Object(said).to_string())
}

/// The size pictures are compared at to see which way they went.
const SMALL: (u32, u32) = (160, 90);

/// How far what is shown went from `a` to `b`, right and down, in shares of
/// the picture: the shift that explains the change best, where one does.
fn slide(a: &image::GrayImage, b: &image::GrayImage) -> (f64, f64) {
    let (w, h) = (SMALL.0 as i32, SMALL.1 as i32);
    let off = |dx: i32, dy: i32| {
        let (mut sum, mut n) = (0u64, 0u64);
        for y in (0.max(dy)..h.min(h + dy)).step_by(2) {
            for x in 0.max(dx)..w.min(w + dx) {
                sum += u64::from(b.get_pixel(x as u32, y as u32)[0].abs_diff(a.get_pixel((x - dx) as u32, (y - dy) as u32)[0]));
                n += 1;
            }
        }
        sum as f64 / n.max(1) as f64
    };
    let still = off(0, 0);
    if still < 0.5 {
        return (0.0, 0.0);
    }
    let best = |shifts: Vec<(i32, i32)>| shifts.into_iter().map(|(x, y)| (off(x, y), x, y)).min_by(|a, b| a.0.total_cmp(&b.0)).unwrap_or((still, 0, 0));
    let (across, down) = (best((-w / 2..=w / 2).map(|x| (x, 0)).collect()), best((-h / 2..=h / 2).map(|y| (0, y)).collect()));
    let one = if across.0 <= down.0 { across } else { down };
    if one.0 < still * 0.8 { (one.1 as f64 / w as f64, one.2 as f64 / h as f64) } else { (0.0, 0.0) }
}

/// What the picture did while something was pressed or dragged.
fn went(frames: &[image::GrayImage]) -> String {
    let sum = frames.windows(2).map(|w| slide(&w[0], &w[1])).fold((0.0, 0.0), |s, d| (s.0 + d.0, s.1 + d.1));
    let changed = frames.first().zip(frames.last()).map_or(0.0, |(a, b)| a.pixels().zip(b.pixels()).filter(|(a, b)| a[0].abs_diff(b[0]) > 12).count() as f64 / f64::from(SMALL.0 * SMALL.1));
    let mut said = Vec::new();
    if sum.0.abs() >= 0.04 {
        let (to, view) = if sum.0 < 0.0 { ("left", "right") } else { ("right", "left") };
        said.push(format!("the scene slid to the {to} by {:.0}% of the picture, as when the view goes or turns {view}", sum.0.abs() * 100.0));
    }
    if sum.1.abs() >= 0.06 {
        let (to, view) = if sum.1 < 0.0 { ("up", "down") } else { ("down", "up") };
        said.push(format!("the scene slid {to} by {:.0}% of the picture, as when the view goes or turns {view}", sum.1.abs() * 100.0));
    }
    match (said.is_empty(), changed) {
        (false, _) => said.join(", "),
        (true, c) if c < 0.002 => "nothing changed".into(),
        (true, c) => format!("{:.0}% of the picture changed, with no one direction", (c * 100.0).max(1.0)),
    }
}

/// Where a little changed that the coarse look does not see, a small figure
/// say: in how much of the picture, from the left and from the top.
#[derive(Default)]
struct Spot(Option<[u32; 4]>);

impl Spot {
    fn add(&mut self, a: &image::RgbImage, b: &image::RgbImage) {
        if same(a, b) {
            return;
        }
        for (x, y, p) in a.enumerate_pixels() {
            if (0..3).any(|c| p[c].abs_diff(b[(x, y)][c]) > 40) {
                let s = self.0.get_or_insert([x, x, y, y]);
                *s = [s[0].min(x), s[1].max(x), s[2].min(y), s[3].max(y)];
            }
        }
    }

    fn told(&self, (w, h): (u32, u32)) -> Option<String> {
        let part = |n: u32, of: u32| f64::from(n) * 100.0 / f64::from(of.max(1));
        self.0.map(|[l, r, t, b]| format!("only something small changed, {:.0} to {:.0}% from the left and {:.0} to {:.0}% from the top", part(l, w), part(r + 1, w), part(t, h), part(b + 1, h)))
    }
}

fn clock() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// Keep `new` unless it follows closer than `gap`, and thin evenly when
/// there are too many: from then on they are kept that far apart.
fn keep(kept: &mut Kept, gap: &mut f64, new: (f64, Arc<String>)) {
    if kept.last().is_some_and(|(t, _)| new.0 - t < *gap) {
        return;
    }
    kept.push(new);
    if kept.len() > KEPT {
        *gap = (kept[kept.len() - 1].0 - kept[0].0) / (KEPT / 2) as f64 * 0.99;
        let (mut last, gap) = (f64::MIN, *gap);
        kept.retain(|(t, _)| { let far = t - last >= gap; if far { last = *t; } far });
    }
}

/// The pictures to show, evenly over the time from `from` to `to`: for each
/// moment the one the page showed then.
fn pick(kept: &Kept, from: f64, to: f64) -> Vec<usize> {
    let mut out: Vec<usize> = (0..SHOWN)
        .filter_map(|i| {
            let at = from + (to - from) * i as f64 / (SHOWN - 1) as f64;
            kept.iter().rposition(|(t, _)| *t <= at + 0.001).or(if kept.is_empty() { None } else { Some(0) })
        })
        .collect();
    out.dedup();
    out
}

/// Nothing a person would see is different (the pictures are compressed, so
/// a few values always are).
fn same(a: &image::RgbImage, b: &image::RgbImage) -> bool {
    a.dimensions() == b.dimensions() && a.pixels().zip(b.pixels()).filter(|(a, b)| (0..3).any(|c| a[c].abs_diff(b[c]) > 40)).take(12).count() < 12
}

/// What was being done at `t`.
fn during(done: &[(f64, f64, String)], t: f64) -> String {
    let now: Vec<&str> = done.iter().filter(|(a, b, _)| *a <= t && t < *b).map(|(_, _, s)| s.as_str()).collect();
    match (now.first(), done.iter().rev().find(|(_, b, _)| *b <= t)) {
        (Some(s), _) => s.to_string(),
        (None, Some((_, _, s))) => format!("after {s}"),
        _ => "before".into(),
    }
}

/// Said when what is on screen was made from something that was left out.
fn lacks(p: &drive::Played) -> String {
    p.doubt.map_or_else(String::new, |at| format!(". From {at:.1} s on the pictures may lack something: it was drawn once, from what was left out on the way. play {{clock: \"whole\"}} draws every step"))
}

/// Keys and buttons that are down.
#[derive(Default)]
struct Down(Mutex<HashSet<String>>);

/// A key was let go without the agent having said so.
pub(crate) fn let_go(state: &DaemonState, key: &str) {
    state.ext::<Down>().0.lock().unwrap().retain(|k| !k.eq_ignore_ascii_case(key));
}

/// Whether this one step was ended on its way because the person wrote, or
/// not even begun, and how far it came.
fn ended(o: &Outcome) -> Option<Option<String>> {
    let own = |said: &str| part_of(said.trim()).map(str::to_string);
    if !o.body.contains_key("held") {
        return own(&o.text()).map(Some);
    }
    let step = o.body.get("steps").and_then(|s| s.get(0));
    Some(step.map(|s| s.get("extracted_content").and_then(Value::as_str).and_then(own).unwrap_or_default()))
}

/// The same of all of them: `done` steps, and what the next one said.
fn held_told(call: &Call, done: usize, part: Option<String>, all: usize) -> String {
    match part {
        Some(part) if call.action != "batch" => format!("{HELD} {part}"),
        part => list_told(done, part.as_deref(), all),
    }
}

/// `seconds` were to be played, and only `played` were.
fn played_told(played: f64, seconds: f64) -> Option<Outcome> {
    (played + 1.5 * drive::STEP < seconds).then(|| Outcome::done(format!("{HELD} {played:.1} of {seconds:.1} s were played.")))
}

/// Whether time passes in this call while something is held down, by it or
/// since before: then it is played, whatever it is called.
pub(super) fn plays(state: &DaemonState, call: &Call) -> bool {
    let held = state.ext::<Down>();
    let mut down = held.0.lock().unwrap();
    let mut plays = false;
    for s in steps_of(call) {
        let what = s.params.get("key").and_then(Value::as_str).unwrap_or("mouse").to_string();
        match s.action.as_str() {
            "key_down" | "mouse_down" => drop(down.insert(what)),
            "key_up" | "mouse_up" => drop(down.remove(&what)),
            "navigate" | "reload" | "go_back" | "go_forward" | "stop" => down.clear(),
            "key_hold" | "mouse_hold" => plays = true,
            "wait" => plays |= !down.is_empty() && s.params.keys().all(|k| k == "seconds"),
            _ => {}
        }
    }
    plays
}

fn steps_of(call: &Call) -> Vec<Call> {
    if call.action != "batch" {
        return vec![call.clone()];
    }
    let given = call.params.get("steps").and_then(Value::as_array);
    given.into_iter().flatten().filter_map(|s| crate::tools::browser::parse_call(s).ok()).collect()
}

/// Whether a step runs code of the caller's, which may wait for something.
fn waits(action: &str) -> bool {
    matches!(action, "evaluate" | "js")
}

/// What was played so far.
#[derive(Default)]
struct Story {
    /// Seconds asked for.
    all: f64,
    from: Option<Instant>,
    /// When it began, where it is played in real time.
    real: Mutex<Option<f64>>,
    played: Mutex<drive::Played>,
    kept: Mutex<Kept>,
    /// The steps that are done, and the one that goes on.
    done: Mutex<Vec<(f64, f64, String)>>,
    now: Mutex<String>,
    said: Mutex<Vec<String>>,
}

impl Story {
    fn new(steps: &[Call], after: f64) -> Arc<Story> {
        let all = steps.iter().map(|s| s.params.get("seconds").and_then(Value::as_f64).unwrap_or(0.1)).sum::<f64>() + after;
        Arc::new(Story { all, from: Some(Instant::now()), ..Story::default() })
    }

    /// The person sees how far `own` is, and who stops it gets what there is.
    fn told_by(self: &Arc<Self>, own: &mut Own) {
        let it = self.clone();
        own.tell(move |p| {
            let at = p.at;
            *it.played.lock().unwrap() = p;
            it.says(at);
        });
        let it = self.clone();
        so_far::hands_back(move || it.cut());
    }

    /// The same of one played in real time, from now on.
    fn told_live(self: &Arc<Self>, from: f64) {
        *self.real.lock().unwrap() = Some(from);
        let it = self.clone();
        so_far::hands_back(move || it.cut());
    }

    fn says(&self, at: f64) {
        so_far::says(|| if at < self.all { format!("played {at:.1} s of about {:.0} s", self.all) } else { format!("played {at:.1} s") });
    }

    /// What there is of it when it is stopped on the way.
    fn cut(&self) -> so_far::Cut {
        let real = *self.real.lock().unwrap();
        let mut p = self.played.lock().unwrap().clone();
        if let Some(from) = real {
            p.at = clock() - from;
        }
        let mut done = self.done.lock().unwrap().clone();
        let what = done.iter().map(|(a, _, s)| format!("{a:.1} s {s}")).collect::<Vec<_>>().join(", ");
        let now = self.now.lock().unwrap().clone();
        let way = match real {
            Some(_) => "in real time".to_string(),
            None => format!("on the page's own clock: {} steps of a thirtieth of a second, {} of them drawn whole, in {:.0} s", p.steps, p.drawn, self.from.map_or(0.0, |f| f.elapsed().as_secs_f64())),
        };
        let mut text = format!("{:.1} s of about {:.0} s were played {way}. Done: {}. Stopped in: {}. Keys and buttons these steps held down were let go. shot shows how the page stands now.",
            p.at, self.all.max(p.at), if what.is_empty() { "no step yet" } else { &what }, if now.is_empty() { "the watching at the end" } else { &now });
        for said in self.said.lock().unwrap().iter() {
            text.push_str(&format!("\n{said}"));
        }
        done.push((done.last().map_or(0.0, |d| d.1), f64::MAX, now));
        let mut kept = self.kept.lock().unwrap().clone();
        kept.iter_mut().for_each(|k| k.0 -= real.unwrap_or(0.0));
        let moments: Vec<(f64, Arc<String>)> = pick(&kept, 0.0, p.at).into_iter().map(|i| kept[i].clone()).collect();
        let list = listed(&moments, &done);
        let picture = sheet(moments).and_then(|(_, png)| stored(&png));
        if let Some(path) = &picture {
            text.push_str(&format!("\npictures: {list}\npath: {}", path.display()));
        }
        so_far::Cut { text, picture }
    }
}

/// The moments shown, each with what was going on.
fn listed(moments: &[(f64, Arc<String>)], done: &[(f64, f64, String)]) -> String {
    moments.iter().enumerate().map(|(i, (t, _))| format!("{} at {t:.1} s, {}", i + 1, during(done, *t))).collect::<Vec<_>>().join("; ")
}

/// Their pictures on one sheet, and whether all of them are the same.
fn sheet(moments: Vec<(f64, Arc<String>)>) -> Option<(bool, Vec<u8>)> {
    let frames: Vec<(f64, image::RgbImage)> = moments.iter().filter_map(|(t, data)| Some((*t, crate::browser::stream::frames::decode_frame(data).ok()?))).collect();
    let still = frames.windows(2).all(|w| same(&w[0].1, &w[1].1));
    Some((still, meccha_watch::film(frames).ok()?))
}

pub(super) fn stored(png: &[u8]) -> Option<std::path::PathBuf> {
    let dir = crate::permissions::scratch_dir().map(|d| d.to_path_buf()).unwrap_or_else(std::env::temp_dir).join("films");
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join(format!("film-{}.png", (clock() * 1000.0) as u64));
    std::fs::write(&path, png).ok()?;
    Some(path)
}

const LET_GO: &str = ". What the steps before it held down was let go";

/// What these steps hold down is let go if they are stopped on the way, or
/// one of them fails: the one that lets go may never come.
struct LetGo<'a> {
    daemon: &'a Daemon,
    who: &'a str,
    down: Mutex<Vec<(String, Call)>>,
}

impl LetGo<'_> {
    fn before(&self, s: &Call) {
        let (up, what) = match s.action.as_str() {
            "key_down" | "key_hold" | "key_press" => ("key_up", s.params.get("key").and_then(Value::as_str).unwrap_or("").to_string()),
            "mouse_down" | "mouse_hold" => ("mouse_up", "mouse".to_string()),
            _ => return,
        };
        let mut call = s.clone();
        call.action = up.into();
        ["seconds", "hold_ms", "text"].iter().for_each(|k| drop(call.params.shift_remove(*k)));
        self.down.lock().unwrap().push((what, call));
    }

    fn after(&self, s: &Call) {
        let what = match s.action.as_str() {
            "key_up" | "key_hold" | "key_press" => s.params.get("key").and_then(Value::as_str).unwrap_or(""),
            "mouse_up" | "mouse_hold" => "mouse",
            _ => return,
        };
        self.down.lock().unwrap().retain(|(w, _)| w != what);
    }

    /// One of them failed: what is still down goes up. Whether there was any.
    async fn up(self) -> bool {
        let down = std::mem::take(&mut *self.down.lock().unwrap());
        for (what, up) in &down {
            self.daemon.state.ext::<Down>().0.lock().unwrap().remove(what);
            self.daemon.call(up.request(self.who)).await;
        }
        !down.is_empty()
    }

    /// They ran to their end: what is down stays down.
    fn done(self) {
        self.down.lock().unwrap().clear();
    }
}

impl Drop for LetGo<'_> {
    fn drop(&mut self) {
        let down = std::mem::take(&mut *self.down.lock().unwrap());
        let (Ok(rt), false) = (tokio::runtime::Handle::try_current(), down.is_empty()) else { return };
        let (daemon, who) = (self.daemon.clone(), self.who.to_string());
        rt.spawn(async move {
            for (what, up) in down {
                daemon.state.ext::<Down>().0.lock().unwrap().remove(&what);
                daemon.call(up.request(&who)).await;
            }
        });
    }
}

/// The pictures of a page on its own clock.
struct Reel<'a> {
    state: &'a DaemonState,
    own: &'a Own,
    story: Arc<Story>,
    /// Nobody asked for any.
    blind: bool,
    /// How far apart, in seconds.
    gap: f64,
    /// When a key last went down.
    pressed: Mutex<f64>,
}

impl Reel<'_> {
    fn new<'a>(state: &'a DaemonState, own: &'a Own, story: Arc<Story>) -> Reel<'a> {
        let gap = (story.all / (SHOWN - 1) as f64).max(0.2);
        Reel { state, own, story, blind: false, gap, pressed: Mutex::new(-1.0) }
    }

    /// One of now, unless the last is less than `apart` seconds old.
    async fn picture(&self, apart: f64) {
        let at = self.own.played().at;
        if self.story.kept.lock().unwrap().last().is_some_and(|(t, _)| at - t <= apart) {
            return;
        }
        if let Some(data) = self.own.picture().await {
            self.story.kept.lock().unwrap().push((self.own.played().at, Arc::new(data)));
        }
    }

    /// On by `seconds`, with the pictures that are due on the way.
    async fn go(&self, seconds: f64) {
        let until = self.own.played().at + seconds;
        if self.blind {
            return self.own.go(seconds, See::Nothing).await;
        }
        let hands = self.state.ext::<Hands>();
        loop {
            let at = self.own.played().at;
            let next = self.story.kept.lock().unwrap().last().map_or(at, |(t, _)| t + self.gap);
            if next > until - drive::STEP {
                // What comes after is looked at, or pressed: seen from here.
                return self.own.go(until - at, See::Last).await;
            }
            self.own.go((next - at).max(drive::STEP), See::Last).await;
            self.picture(0.0).await;
            if hands.held() {
                return;
            }
        }
    }
}

impl Drive<'_> {
    /// The page's clock in our hands, where it draws too slowly to be played
    /// in real time (`clock`: "own", "whole" and "real" ask for one way). That
    /// it cannot be had is said.
    async fn own_clock(&self, page: &Page, call: &Call, notes: &mut Vec<String>) -> Option<Own> {
        let asked = call.params.get("clock").and_then(Value::as_str).unwrap_or("");
        let pace = if asked == "real" { return None } else { drive::pace(page).await? };
        if pace >= drive::SLOW && asked.is_empty() {
            return None;
        }
        // Nobody asked for pictures: what is held down matters to a page that
        // goes on by itself; for any other, time is what the person has.
        let loops = !call.params.contains_key("film");
        match Own::begin(self.state, page, asked == "whole", loops).await {
            Ok(own) => Some(own),
            Err(why) if why == drive::STILL => None,
            Err(why) => {
                notes.push(format!("(it draws {pace:.1} times a second here and could not be played on its own clock, because {why}: this is real time, on this machine)"));
                None
            }
        }
    }

    /// Steps in which something is held down, on a page that draws too slowly
    /// for real time: they go by its own clock too.
    pub(super) async fn held(&self, call: &Call, watch: &mut Watch, notes: &mut Vec<String>) -> Outcome {
        let steps = steps_of(call);
        let whole = call.action != "batch" || call.params.get("steps").and_then(Value::as_array).is_some_and(|given| given.len() == steps.len());
        let own = match self.focused().await {
            Ok(page) if whole => self.own_clock(&page, call, notes).await,
            _ => None,
        };
        let Some(mut own) = own else {
            return if call.action == "batch" { self.batch(call, watch, notes).await } else { self.step(call.clone(), notes).await };
        };
        let from = Instant::now();
        let mut done: Vec<Value> = Vec::new();
        let (mut error, mut held) = (None, None);
        let story = Story::new(&steps, 0.0);
        story.told_by(&mut own);
        let hands = LetGo { daemon: self.daemon, who: self.who, down: Mutex::default() };
        {
            let reel = Reel { blind: true, ..Reel::new(self.state, &own, story.clone()) };
            for (i, step) in steps.iter().enumerate() {
                let started = own.played().at;
                *story.now.lock().unwrap() = step.action.clone();
                hands.before(step);
                let mut one = call.clone();
                one.action = "batch".into();
                one.params = [("steps".to_string(), json!([{"action": step.action, "params": step.params}]))].into_iter().collect();
                let o = self.on_own_clock(&reel, step, &one, watch, notes).await;
                if let Some(part) = ended(&o) {
                    let begun = part.is_some();
                    held = Some(held_told(call, i, part, steps.len()));
                    if begun {
                        story.done.lock().unwrap().push((started, own.played().at, step.action.clone()));
                    }
                    break;
                }
                let entry = o.body.get("steps").and_then(|s| s.get(0)).cloned().unwrap_or_else(|| json!({"action": step.action, "ok": o.ok}));
                if !o.ok {
                    let why = o.text();
                    let why = why.strip_prefix("step 1: ").unwrap_or(&why);
                    error = Some(format!("step {}: {why}", i + 1));
                }
                hands.after(step);
                story.done.lock().unwrap().push((started, own.played().at, step.action.clone()));
                if let Some(said) = answer_of(&o).filter(|_| !ACTS.contains(&step.action.as_str()) && !steps::RAW_STEPS.contains(&step.action.as_str())) {
                    story.said.lock().unwrap().push(format!("{started:.1} s {}: {said}", step.action));
                }
                done.push(entry);
                if error.is_some() {
                    break;
                }
            }
        }
        let p = own.end().await;
        // Held, what is down is seen to for every kind of call alike.
        let let_go = if error.is_some() { hands.up().await } else { hands.done(); false };
        let mut body = Map::new();
        body.insert("ok".into(), json!(error.is_none()));
        if let Some(held) = &held {
            body.insert("held".into(), json!(held));
        }
        if held.is_none() && done.len() < steps.len() {
            body.insert("not_run".into(), json!(steps.len() - done.len()));
        }
        let ok = error.is_none();
        if let Some(error) = error {
            body.insert("error".into(), json!(format!("{error}{}", if let_go { LET_GO } else { "" })));
        }
        let said = format!("this page draws too slowly here for real time, so these steps went by its own clock: {:.1} s of it, which took {:.0} s{}", p.at, from.elapsed().as_secs_f64(), lacks(&p));
        body.insert("clock".into(), json!(said));
        body.insert("steps".into(), json!(done));
        Outcome { ok, status: 200, body }
    }

    /// One step while the page's clock is ours: what lasts goes by it.
    async fn on_own_clock(&self, reel: &Reel<'_>, step: &Call, one: &Call, watch: &mut Watch, notes: &mut Vec<String>) -> Outcome {
        let only = |names: &[&str]| step.params.keys().all(|k| names.contains(&k.as_str()));
        let seconds = step.params.get("seconds").and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()));
        let key = |action: &str| {
            let mut one = one.clone();
            let mut params = step.params.clone();
            params.shift_remove("seconds");
            params.shift_remove("hold_ms");
            one.params.insert("steps".into(), json!([{"action": action, "params": params}]));
            one
        };
        match (step.action.as_str(), seconds) {
            ("wait", Some(s)) if only(&["seconds"]) => {
                let (from, s) = (reel.own.played().at, s.clamp(0.0, LONGEST));
                reel.go(s).await;
                played_told(reel.own.played().at - from, s).unwrap_or_else(|| Outcome::done(""))
            }
            ("key_hold", Some(_)) | ("key_press", _) if only(&["key", "seconds", "hold_ms"]) => {
                let held = step.params.get("hold_ms").and_then(Value::as_f64).map(|ms| ms / 1000.0);
                let o = Box::pin(self.batch(&key("key_down"), watch, notes)).await;
                if !o.ok {
                    return o;
                }
                let (from, long) = (reel.own.played().at, seconds.or(held).unwrap_or(2.0 * drive::STEP).clamp(drive::STEP, 30.0));
                reel.go(long).await;
                let early = played_told(reel.own.played().at - from, long);
                let o = Box::pin(self.batch(&key("key_up"), watch, notes)).await;
                reel.own.go(drive::STEP, See::Last).await;
                early.filter(|_| o.ok).unwrap_or(o)
            }
            // A key goes down and up between two steps, however long that
            // takes here; no game sees one that does both in the same.
            ("key_down" | "key_up", _) => {
                let at = reel.own.played().at;
                if step.action == "key_down" {
                    *reel.pressed.lock().unwrap() = at;
                } else if *reel.pressed.lock().unwrap() >= at {
                    reel.own.go(drive::STEP, See::Last).await;
                }
                Box::pin(self.batch(one, watch, notes)).await
            }
            // Asked of the page as it stands, with what is on screen drawn.
            (action, _) if !ACTS.contains(&action) && !steps::RAW_STEPS.contains(&action) && !waits(action) => {
                if !reel.own.fresh() {
                    reel.own.go(drive::STEP, See::Last).await;
                }
                Box::pin(self.batch(one, watch, notes)).await
            }
            // Anything else has its own course: the clock runs along. Code
            // says what it finds at once; what it waits for needs the clock.
            (action, _) => {
                if waits(action) && !reel.own.fresh() {
                    reel.own.go(drive::STEP, See::Last).await;
                }
                let over = AtomicBool::new(false);
                let work = async {
                    let o = Box::pin(self.batch(one, watch, notes)).await;
                    over.store(true, Ordering::Relaxed);
                    o
                };
                let run = async {
                    let from = Instant::now();
                    while waits(action) && !over.load(Ordering::Relaxed) && from.elapsed() < Duration::from_secs(1) {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                    while !over.load(Ordering::Relaxed) {
                        reel.own.go(drive::STEP, See::Nothing).await;
                    }
                };
                tokio::join!(work, run).0
            }
        }
    }

    /// Run `work` while the page is filmed; `after`: seconds to go on
    /// watching. What the film shows goes to `body` and `notes`.
    pub(super) async fn filmed(&self, call: &Call, watch: &mut Watch, notes: &mut Vec<String>) -> Outcome {
        let after = call.params.get("seconds").and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok())).unwrap_or(AFTER).clamp(0.0, LONGEST);
        let mut plain = call.clone();
        plain.params.shift_remove("film");
        plain.params.shift_remove("seconds");
        let given = call.params.get("steps").and_then(Value::as_array).cloned().unwrap_or_default();
        let steps: Vec<Call> = given.iter().filter_map(|s| crate::tools::browser::parse_call(s).ok()).collect();
        if steps.len() != given.len() || (steps.is_empty() && !call.params.contains_key("seconds")) {
            // The ordinary report of what is wrong with them.
            return self.batch(&plain, watch, notes).await;
        }
        let page = match self.focused().await {
            Ok(p) => p,
            Err(e) => return Outcome::failed(e),
        };
        plain.params.shift_remove("clock");
        let mut own = self.own_clock(&page, call, notes).await;
        let story = Story::new(&steps, after);
        if let Some(own) = &mut own {
            story.told_by(own);
        }
        let hands = LetGo { daemon: self.daemon, who: self.who, down: Mutex::default() };
        let before = stream_state(self.state).frames.frame().map_or(0, |f| f.id);
        let guard = ConsumerGuard::new(self.state).await;
        if own.is_none() && guard.acquire().await.is_err() {
            guard.release().await;
            notes.push("(it could not be filmed: the browser gives no live pictures)".into());
            return self.batch(&plain, watch, notes).await;
        }
        if own.is_none() {
            let _ = page.evaluate(COUNT_JS).await;
        }
        let stream = stream_state(self.state);
        let store = &stream.frames;
        // The cursor leaves the picture first, which is no movement.
        if own.is_none() {
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        // And nothing starts before the camera runs: a busy machine takes most
        // of a second for its first picture, and half the movement was over.
        if own.is_none() {
            store.wait_frame_after(before, Duration::from_secs(1)).await;
        }
        let over = AtomicBool::new(false);
        let from = clock();
        let now = || own.as_ref().map_or_else(|| clock() - from, |o| o.played().at);
        let reel = own.as_ref().map(|own| Reel::new(self.state, own, story.clone()));
        if own.is_none() {
            story.told_live(from);
        }
        let film = async {
            let (mut seen, mut gap) = (0, 0.0);
            if own.is_some() {
                return;
            }
            while !over.load(Ordering::Relaxed) {
                if let Some(f) = store.frame().filter(|f| f.id > seen) {
                    seen = f.id;
                    keep(&mut story.kept.lock().unwrap(), &mut gap, (f.ts, f.data));
                }
                story.says(clock() - from);
                store.wait_frame_after(seen, Duration::from_millis(60)).await;
            }
        };
        let work = async {
            let mut done: Vec<(f64, f64, String)> = Vec::new();
            // Which of them press or drag something.
            let mut acts: Vec<(f64, f64, String)> = Vec::new();
            let mut outcome = Outcome::done("");
            let common = self.state.ext::<Hands>();
            for (i, step) in steps.iter().enumerate() {
                // One step at a time, so that each has its time.
                let mut one = plain.clone();
                one.params.insert("steps".into(), json!([{"action": step.action, "params": step.params}]));
                // What is typed is not repeated: it may be a password.
                let mut shown = step.params.clone();
                shown.shift_remove("text");
                shown.shift_remove("fields");
                if secret::keyed_text(&step.action, &step.params).is_some() && secret::focused(self.state, &self.inst).await {
                    shown.clear();
                }
                let name = crate::tools::browser::call_label(&json!({"action": step.action, "params": shown}));
                let presses = ["key", "drag", "mouse", "scroll", "touch", "swipe"].iter().any(|w| step.action.contains(w));
                if let Some(reel) = reel.as_ref().filter(|_| presses) {
                    reel.picture(0.3).await;
                }
                let started = now();
                *story.now.lock().unwrap() = name.clone();
                hands.before(step);
                let o = match &reel {
                    Some(reel) => self.on_own_clock(reel, step, &one, watch, notes).await,
                    None => Box::pin(self.batch(&one, watch, notes)).await,
                };
                if let Some(reel) = reel.as_ref().filter(|_| presses) {
                    reel.picture(0.0).await;
                }
                let part = ended(&o);
                if let Some(part) = &part {
                    outcome.body.insert("held".into(), json!(held_told(&plain, i, part.clone(), steps.len())));
                }
                if part == Some(None) {
                    break;
                }
                let ended = now();
                hands.after(step);
                // One that failed did nothing that could be measured.
                let name = if o.ok { name } else { format!("{name} (failed)") };
                story.done.lock().unwrap().push((started, ended, name.clone()));
                if presses && o.ok {
                    acts.push((started, ended, name.clone()));
                }
                // What it asked of the page, by its time.
                if !ACTS.contains(&step.action.as_str()) && !steps::RAW_STEPS.contains(&step.action.as_str()) {
                    if let Some(said) = answer_of(&o) {
                        notes.push(format!("{started:.1} s {name}: {said}"));
                        story.said.lock().unwrap().extend(notes.last().cloned());
                    }
                }
                done.push((started, ended, name));
                if !o.ok {
                    let why = o.text();
                    let why = why.strip_prefix("step 1: ").unwrap_or(&why);
                    // A single action is no step of anything.
                    outcome = Outcome::failed(if call.params.contains_key("film") { format!("step {}: {why}", i + 1) } else { why.to_string() });
                    if i + 1 < steps.len() {
                        outcome.body.insert("not_run".into(), json!(steps.len() - i - 1));
                    }
                    break;
                }
                if part.is_some() {
                    break;
                }
            }
            story.now.lock().unwrap().clear();
            match &reel {
                Some(reel) => {
                    reel.go(after).await;
                    reel.picture(0.0).await;
                }
                None => drop(common.nap(Duration::from_secs_f64(after)).await),
            }
            over.store(true, Ordering::Relaxed);
            (outcome, done, acts)
        };
        let ((), (mut outcome, done, acts)) = tokio::join!(film, work);
        let to = now();
        let mut rate = None;
        let mut kept = std::mem::take(&mut *story.kept.lock().unwrap());
        if own.is_none() {
            guard.release().await;
            rate = page.evaluate(COUNTED_JS).await.ok().and_then(|v| v.as_f64());
            kept.iter_mut().for_each(|k| k.0 -= from);
        }
        let played = match own {
            Some(own) => Some(own.end().await),
            None => None,
        };
        if outcome.ok {
            hands.done();
        } else if hands.up().await {
            if let Some(Value::String(why)) = outcome.body.get_mut("error") {
                why.push_str(LET_GO);
            }
        }
        // Nothing was done, so there is nothing to see; but what the page did
        // while something was waited for in vain is.
        if !outcome.ok && done.len() == 1 && steps[0].action != "wait" {
            return outcome;
        }
        let shown = pick(&kept, 0.0, to);
        let what = done.iter().map(|(a, _, s)| format!("{a:.1} s {s}")).collect::<Vec<_>>().join(", ");
        let mut said = format!("Filmed {to:.1} s: {}", if what.is_empty() { "watched only" } else { &what });
        if let Some(p) = &played {
            said.push_str(&format!(". This was played on the page's own clock, as fast as it would go where drawing is quick: {} steps of a thirtieth of a second, {} of them drawn whole", p.steps, p.drawn));
            said.push_str(&match (p.carries.as_str(), p.all) {
                _ if p.whole => ", as asked".to_string(),
                ("", _) => ", the ones shown here".to_string(),
                (why, false) => format!(", the ones shown here; {why}, so what it builds on was drawn in every step"),
                (why, true) => format!(", all that were needed, because {why}"),
            });
            said.push_str(&lacks(p));
            if let Some((at, why)) = &p.lost {
                said.push_str(&format!(". From {at:.1} s on it is real time, because {why}"));
            }
            said.push_str(&format!(". It took {:.0} s", clock() - from));
        }
        if let Some(rate) = rate {
            said.push_str(&format!(". The page drew {rate:.0} times a second"));
        }
        if let Some(words) = crate::browser::capture::shot::blurred(&page).await {
            said.push_str(&format!(". In these pictures {words}"));
        }
        // What each control did, for a program that is steered.
        let spans: Vec<(String, Vec<Arc<String>>)> = acts.iter().take(12).map(|(a, b, name)| {
            let first = kept.iter().rposition(|(t, _)| *t <= *a).unwrap_or(0);
            let last = kept.iter().rposition(|(t, _)| *t <= b + 0.25).unwrap_or(first).max(first);
            let every = ((last - first) / 16).max(1);
            (name.clone(), (first..=last).filter(|i| (i - first) % every == 0 || *i == last).filter_map(|i| kept.get(i).map(|k| k.1.clone())).collect())
        }).collect();
        let effects = tokio::task::spawn_blocking(move || spans.into_iter().filter_map(|(name, frames)| {
            let (mut first, mut spot) = (None, Spot::default());
            let small: Vec<image::GrayImage> = frames.iter().filter_map(|d| crate::browser::stream::frames::decode_frame(d).ok()).map(|f| {
                let small = image::imageops::grayscale(&image::imageops::thumbnail(&f, SMALL.0, SMALL.1));
                let first = first.get_or_insert_with(|| f.clone());
                if first.dimensions() == f.dimensions() {
                    spot.add(first, &f);
                }
                small
            }).collect();
            let mut said = went(&small);
            if let ("nothing changed", Some(little)) = (said.as_str(), first.and_then(|f| spot.told(f.dimensions()))) {
                said = little;
            }
            (small.len() > 1).then(|| format!("- {name}: {said}"))
        }).collect::<Vec<_>>()).await.unwrap_or_default();
        if !effects.is_empty() {
            said.push_str(&format!(".\nWhat each did, measured in the picture:\n{}\nHold each against what somebody pressing it expects: the right way round, enough, soon", effects.join("\n")));
        }
        if !acts.is_empty() {
            let pressed: std::collections::BTreeSet<String> = steps.iter().take(if outcome.ok { done.len() } else { done.len() - 1 }).flat_map(|s| ["key", "keys"].into_iter().filter_map(|k| s.params.get(k))).flat_map(|v| match v {
                Value::String(s) => vec![s.clone()],
                Value::Array(a) => a.iter().filter_map(|k| k.as_str().map(str::to_string)).collect(),
                _ => Vec::new(),
            }).map(|k| key_name(&k)).collect();
            let named: Vec<String> = page.evaluate(KEYS_JS).await.ok().and_then(|v| Some(v.as_array()?.iter().filter_map(|k| k.as_str().map(str::to_string)).collect())).unwrap_or_default();
            let left: Vec<String> = named.into_iter().filter(|k| !pressed.contains(k)).collect();
            if !left.is_empty() {
                said.push_str(&format!(". The page's code also names these keys, not pressed in this run: {}", left.join(", ")));
            }
        }
        // What it is that moves, and an order for it. What a held key moved
        // does not go on by itself.
        let held = steps.iter().any(|s| matches!(s.action.as_str(), "key_hold" | "key_down"));
        let begun = steps.iter().find(|s| matches!(s.action.as_str(), "key_press" | "send_keys")).and_then(|s| s.params.get("key").or(s.params.get("keys"))).and_then(Value::as_str).and_then(|k| meccha_desk::keys::key(k).ok());
        let text = self.tab(page.target_id()).latest.map(|v| (v.pictures && v.takes_keys && !held, v.lines.iter().map(|l| l.show() + "\n").collect::<String>()));
        let pictures = kept.clone();
        let goes = tokio::task::spawn_blocking(move || {
            let keys = text.filter(|t| t.0).map(|t| super::goes::keys_named(&t.1));
            super::goes::told(&pictures, "What moved:", keys.as_deref(), begun.as_deref(), "")
        }).await.ok().flatten();
        let moments: Vec<(f64, Arc<String>)> = shown.iter().map(|i| (kept[*i].0.max(0.0), kept[*i].1.clone())).collect();
        let list = listed(&moments, &done);
        let sheet = tokio::task::spawn_blocking(move || sheet(moments)).await.ok().flatten();
        if kept.is_empty() || sheet.as_ref().is_some_and(|(still, _)| *still) {
            said.push_str(". Nothing on the page moved in this time");
        }
        let path = sheet.and_then(|(_, png)| stored(&png));
        if outcome.ok {
            let early = outcome.body.shift_remove("held");
            outcome = Outcome::done(said);
            outcome.body.extend(early.map(|e| ("held".to_string(), e)));
        } else {
            outcome.body.insert("film".into(), json!(said));
        }
        if let Some(path) = path {
            outcome.body.insert("path".into(), json!(path.display().to_string()));
            notes.insert(0, format!("pictures: {list}"));
        }
        notes.extend(goes);
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_way_the_scene_went_is_measured() {
        // Uneven stripes and blocks, seen through a window that moves.
        let world = |x: i32, y: i32| (((x / 7) * 53 + (y / 9) * 31).rem_euclid(200) + 20) as u8;
        let view = |dx: i32, dy: i32| image::GrayImage::from_fn(SMALL.0, SMALL.1, |x, y| image::Luma([world(x as i32 + dx + 400, y as i32 + dy + 400)]));
        let right: Vec<_> = (0..6).map(|i| view(i * 5, 0)).collect();
        assert!(went(&right).contains("slid to the left by 16% of the picture, as when the view goes or turns right"), "{}", went(&right));
        assert!(went(&[view(10, 0), view(0, 0)]).contains("turns left"));
        assert!(went(&[view(0, 0), view(0, 12)]).contains("slid up by 13%"), "{}", went(&[view(0, 0), view(0, 12)]));
        assert_eq!(went(&[view(0, 0), view(0, 0)]), "nothing changed");
        assert_eq!(["d", "ArrowUp", " ", "left", "5", "Escape"].map(key_name), ["KeyD", "ArrowUp", "Space", "ArrowLeft", "Digit5", "Escape"]);
    }

    #[test]
    fn the_film_is_thinned_evenly_and_shown_evenly() {
        let (mut kept, mut gap) = (Kept::new(), 0.0);
        for i in 0..2_000 {
            keep(&mut kept, &mut gap, (i as f64 / 100.0, Arc::new(String::new())));
        }
        assert!(kept.len() <= KEPT && kept[0].0 == 0.0);
        let shown: Vec<f64> = pick(&kept, 0.0, 20.0).into_iter().map(|i| kept[i].0).collect();
        assert_eq!(shown.len(), SHOWN);
        assert!(shown.windows(2).all(|w| (w[1] - w[0] - 20.0 / 11.0).abs() < 0.3), "{shown:?}");
        // A page at rest: the one picture there is, once.
        assert_eq!(pick(&vec![(0.0, Arc::new(String::new()))], 0.0, 5.0), [0]);
        assert!(pick(&Kept::new(), 0.0, 5.0).is_empty());
        let done = [(0.5, 1.0, "hold A".to_string()), (1.0, 1.1, "tap B".to_string())];
        assert_eq!([0.1, 0.7, 1.05, 3.0].map(|t| during(&done, t)), ["before", "hold A", "tap B", "after tap B"]);
    }
}
