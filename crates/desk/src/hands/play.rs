//! Things that move: an order the model gives its hands about what it has
//! just seen ([`crate::order`]), and a stretch of time looked at as one sheet.
//!
//! The model decides, the hands only follow. An order runs in one window,
//! uses only what it names, and lives only while the model keeps looking. It
//! stops, lets go of everything and hands back as soon as something is there
//! that it did not foresee.

use super::*;
use crate::moves::{self, Moves};
use crate::order::{Came, Do, Order, Sound};
use meccha_watch::moments::{Side, What};
use std::collections::BTreeMap;

/// How long the model may look away: it thinks for half a minute at times.
/// And the longest it may ask for.
const AWAY: f64 = 30.0;
const MOST_AWAY: f64 = 600.0;
/// The answer comes after this long, or as soon as something happens.
const LOOK: f64 = 1.0;
/// Acts without any effect for this long end an order.
const IDLE: Duration = Duration::from_millis(1_500);
/// How often the windows are looked over while an order runs.
const ROUNDS: Duration = Duration::from_millis(100);
/// How old a look at the window's controls may be when a key goes down.
const FENCE: Duration = Duration::from_millis(250);
/// So long after an order began a game with a key or a click its whole picture
/// may change.
const STARTS: Duration = Duration::from_millis(2_000);
/// What moves is told from pictures over this time, some moments apart; from
/// slower ones it takes a little longer.
const SPAN: Duration = Duration::from_millis(160);
const MOST_SPAN: Duration = Duration::from_millis(280);
const APART: f64 = 0.04;
/// What changed once, right after an act of Meccha's own, and then stayed for
/// this long was that act's doing and no motion.
const ONCE: Duration = Duration::from_millis(70);
/// Longer than this from one change to the next, in seconds, is a pause and no
/// slow picture.
const PAUSE: f64 = 0.7;
/// A picture for the sheet every so many seconds, that wide at most.
const FILM: f64 = 0.12;
const THUMB: usize = 420;

/// Told with a session's first order.
const HOW: &str = r##"play gives your hands one short order; they follow it at every new picture while you think. What waits for you needs none: look, judge and act yourself. A game that does not wait goes best in this order:
1. At once, before it starts, from what you know. "start" (a key, or [x,y] in the picture) begins the game, and what is named may still be out of sight; the code waits for it:
{"action":"play","order":"catch the fish, let the stones fall","start":"space","see":{"basket":"teal","fish*":"orange","stone*":"grey"},"keys":"left right","code":"gather(basket, fish, stone, 'left', 'right')"}
2. {"action":"play"} again: how it goes, what came of each thing, and what else moves. Then a better order while this one runs, with the colors it tells: it takes over without a gap and state stays.
3. When all that moved stands still you are told at once: a round is over, perhaps. {"action":"play","start":"space"} begins the next with the same order; "again":true in an order lets it do that by itself each time.
4. {"action":"play","stop":true}, or it ends by itself when a thing you named is gone, another window or screen comes up (sudden:true: the picture may change as a whole), its acts have no effect, or you have not looked for "seconds" (30).
region [x,y,w,h]: where the game is in the picture. Without it the window's frame and its letters count too, and they have colors as well.
see: each thing by a color ("orange", "#ff8c1a") or by its place [x,y,w,h] in the picture you have; "name?" may go out of sight, "name*" is a list of all of that kind; {} if all is told by sound. keys, clicks:true: all the order may use.
code: JavaScript, run for every new picture. Each thing is null or {name, x, y (its middle), left, top, w, h, vx, vy (a second), grow (by which part of its size a second: it comes nearer; missing while it touches another or is partly covered, as nobody knows it then)}, in a list, oldest first, also id, which stays with it; t: seconds so far; state: an object that stays.
Hands: hold(key) release(key) press(key, ms) click(x, y) move(x, y) moveBy(dx, dy).
Words: gather(me, good, bad, less, more) meets the good ones and keeps clear of the bad; follow(me, it, less, more, slack) away(me, it, less, more, reach) within(value, low, high, less, more) ahead(it, seconds). first(list, me): the one that reaches me first, first(list): the one that comes nearest first as it grows, so ask it once about all that comes, good and bad: first([...a, ...b]), and go by its name; its in and out are the seconds until it is there and until it is past, from when a key pressed now takes effect, missing while that is not known. due(it, 0.15): act now to do it 0.15 s before it is there, however few pictures come. less and more are the keys for left and right, or up and down.
Eyes: find(color or place, {in, near, least}) findAll(...) color(x, y) changed(place) moving(place) slid(place). Ears, while listen is on: heard("beep"), heard("left") is null or {what, side, hz, ago}.
For you: log(...), tell(...) calls you at once, done(why), stop(why)."##;

/// Something an order tells while the model is busy elsewhere.
#[derive(Clone, Debug)]
pub struct Event {
    pub session: String,
    /// The program it runs in.
    pub program: String,
    /// What the hands were to do.
    pub order: String,
    pub what: String,
    /// The order is over with this.
    pub over: bool,
}

type Hears = Box<dyn Fn(&Event) + Send + Sync>;

static HEARD: std::sync::Mutex<Vec<Hears>> = std::sync::Mutex::new(Vec::new());

/// Everything orders tell from now on goes to `hears`, before the hands do
/// anything else: it may not take long.
pub fn on_events(hears: impl Fn(&Event) + Send + Sync + 'static) {
    HEARD.lock().unwrap_or_else(|p| p.into_inner()).push(Box::new(hears));
}

fn tell(p: &Playing, what: &str, over: bool) {
    let event = Event { session: p.session.clone(), program: p.window.program.clone(), order: cap(&p.what, 80), what: what.into(), over };
    HEARD.lock().unwrap_or_else(|p| p.into_inner()).iter().for_each(|hears| hears(&event));
}

/// What each session hears while it listens, and on which side the last of it
/// was: none, nobody listens.
static EARS: std::sync::Mutex<BTreeMap<String, (Side, Vec<Sound>)>> = std::sync::Mutex::new(BTreeMap::new());

/// Whether this session listens to something: its orders can hear it then.
pub fn listens(session: &str, on: bool) {
    let mut all = EARS.lock().unwrap_or_else(|p| p.into_inner());
    if on {
        all.entry(session.into()).or_insert((Side::Middle, Vec::new()));
    } else {
        all.remove(session);
    }
}

/// Something this session listens to was heard at this time.
pub fn heard(session: &str, what: &What, at: Instant) {
    if let Some((side, all)) = EARS.lock().unwrap_or_else(|p| p.into_inner()).get_mut(session) {
        // Old ones that no order asked for are of no use to the next.
        all.retain(|s| s.at.elapsed() < Duration::from_secs(1));
        if let What::Starts { side: new, .. } | What::Moves { to: new } = what {
            *side = *new;
        }
        all.push(Sound { what: what.clone(), side: *side, at });
    }
}

/// What was heard since this was last asked; none, nobody listens.
pub fn sounds(session: &str) -> Option<Vec<Sound>> {
    EARS.lock().unwrap_or_else(|p| p.into_inner()).get_mut(session).map(|ears| std::mem::take(&mut ears.1))
}

/// Times in milliseconds.
#[derive(Default)]
struct Laps(Vec<f32>);

impl Laps {
    fn add(&mut self, ms: f64) {
        if self.0.len() < 100_000 {
            self.0.push(ms as f32);
        }
    }

    /// The usual one, and the worst but for one in a hundred.
    fn said(&self) -> String {
        let mut all = self.0.clone();
        all.sort_by(f32::total_cmp);
        match all.len() {
            0 => "-".into(),
            n => format!("{:.1} ms (at worst {:.1})", all[n / 2], all[(n * 99 / 100).min(n - 1)]),
        }
    }
}

pub(super) struct Playing {
    pub(super) session: String,
    what: String,
    order: Order,
    window: Window,
    area: Rect,
    /// Where the window is in the picture the model has. If that shows more
    /// than the window, the picture, and its place on the desktop.
    inner: Rect,
    around: Option<(Picture, Rect)>,
    /// What begins the game, and when it did.
    start: Option<Do>,
    started: Option<Instant>,
    /// What began it last, and whether it may begin the next round with that
    /// by itself: the model said so in the order.
    begins: Option<Do>,
    again: bool,
    /// How long each round went on, and the last moments of the newest.
    lasted: Vec<f64>,
    fell: Option<Picture>,
    /// The last pictures, for what moves that has no name.
    ring: Vec<(f64, Picture)>,
    /// What came of the order this one took over from, and how long the hands
    /// rested in between.
    before: Option<String>,
    paused: Option<Instant>,
    /// With the person's own mouse and keyboard.
    turn: Option<Turn>,
    shared: bool,
    pointer: bool,
    /// Where the pointer was left.
    at: Option<(i32, i32)>,
    theirs: u64,
    began: Instant,
    looked: Instant,
    away: Duration,
    ran: Option<Instant>,
    last: Option<Picture>,
    /// What is let go of, and when.
    due: Vec<(Instant, Step)>,
    held: Vec<(String, Instant)>,
    rounds: Instant,
    /// When the window's controls were last looked over, how long that took,
    /// and which of them had the keyboard then.
    fenced: Option<(Instant, Duration)>,
    keyed: Option<String>,
    covered: bool,
    known: HashSet<u64>,
    /// Since when acts have shown no effect.
    vain: Option<Instant>,
    /// The usual change from one picture to the next.
    stir: f64,
    sudden: bool,
    tally: BTreeMap<String, (u32, f64)>,
    frames: u32,
    /// When the picture last changed, and how long and how often it took from
    /// one change to the next while something went on.
    changed: Option<Instant>,
    pace: (f64, u32),
    eye: Laps,
    mind: Laps,
    hand: Laps,
    /// From when a picture was drawn until it was read, and from the decision
    /// until its act was sent.
    way: Laps,
    sent: Laps,
    /// Whether it is told when a picture was drawn. Else it counts from when it
    /// was asked for, and what is new may be older by the time since the look
    /// before: when that was, and how long.
    told: bool,
    asked: Option<Instant>,
    older: Laps,
    /// The acts since the last answer: when, and how long after the picture was
    /// drawn it was read, decided on, and the act sent.
    acts: VecDeque<(f64, [f64; 3])>,
    /// Looking once more before a click: at the controls, and at the picture.
    fence: Laps,
    aim: Laps,
    /// Clicks that were not made since the last answer.
    back: u32,
    film: VecDeque<(f64, Picture)>,
    log: Vec<String>,
    over: Option<(bool, String)>,
    ended: Option<Instant>,
    /// The end was told with another answer; what it tells was announced.
    noted: bool,
    rang: bool,
}

impl Playing {
    fn time(&self) -> f64 {
        self.ended.map_or_else(|| self.began.elapsed(), |e| e.duration_since(self.began)).as_secs_f64()
    }

    fn on_desktop(&self, x: f64, y: f64) -> (i32, i32) {
        let k = |v: f64, size: i32, long: i32| (v * long as f64 / size.max(1) as f64).round() as i32;
        (self.area.x + k(x - self.inner.x as f64, self.inner.w, self.area.w).clamp(0, self.area.w - 1), self.area.y + k(y - self.inner.y as f64, self.inner.h, self.area.h).clamp(0, self.area.h - 1))
    }

    /// The window's picture where the model's picture has the window.
    fn placed(&self, shot: &Picture) -> Picture {
        match &self.around {
            None => shot.clone(),
            Some((whole, _)) => {
                let mut whole = whole.clone();
                whole.lay(shot, self.inner.x, self.inner.y);
                whole
            }
        }
    }

    /// The named things in the pixels of the window's own picture.
    fn places(&self) -> Vec<Rect> {
        self.order.places().into_iter().map(|r| Rect::new(r.x - self.inner.x, r.y - self.inner.y, r.w, r.h)).collect()
    }

    /// What was done since the last time it was told.
    fn done(&mut self) -> String {
        let all: Vec<String> = std::mem::take(&mut self.tally).into_iter().map(|(what, (n, held))| if held > 0.05 { format!("{what} {n}x ({held:.1} s)") } else { format!("{what} {n}x") }).collect();
        if all.is_empty() { "nothing".into() } else { all.join(", ") }
    }

    /// The pictures of the last moments until then as one sheet, each with its
    /// time.
    fn sheet(&self, most: usize, until: f64) -> Option<Picture> {
        let n = self.film.iter().filter(|f| f.0 <= until).count();
        // Up to the end, as close together as they are.
        let frames: Vec<(f64, image::RgbImage)> = self.film.iter().take(n).skip(n.saturating_sub(most)).filter_map(|(t, p)| Some((*t, image::RgbImage::from_raw(p.w, p.h, p.rgb.clone())?))).collect();
        Picture::read(&meccha_watch::film(frames).ok()?).ok()
    }
}

/// Every so many pixels of a picture: quick, for the sheet.
fn thumb(p: &Picture, k: usize) -> Picture {
    if k <= 1 {
        return p.clone();
    }
    let (w, h) = (p.w as usize / k, p.h as usize / k);
    let mut rgb = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        for x in 0..w {
            let at = (y * k * p.w as usize + x * k) * 3;
            rgb.extend_from_slice(&p.rgb[at..at + 3]);
        }
    }
    Picture { w: w as u32, h: h as u32, rgb }
}

/// Controls that send, buy, delete, confirm or are written in: each of them is
/// an act of its own, decided on a fresh look.
fn ordinary(n: &Node) -> bool {
    // These are what they are without a name as well; a row or a picture that
    // has none may be anything.
    let sure = ["button", "split button", "toggle button", "checkbox", "switch", "radio button", "combo box", "text box", "password box", "link", "menu item", "menu", "menu bar", "title bar", "slider", "spinner", "tab"];
    let named = !(n.name.trim().is_empty() && n.help.trim().is_empty());
    !n.away && (sure.contains(&n.role.as_str()) || named && ["list item", "tree item", "row", "icon"].contains(&n.role.as_str()))
}

/// In words, a control.
fn called(n: &Node) -> String {
    match squash(if n.name.trim().is_empty() { &n.help } else { &n.name }) {
        name if name.is_empty() => format!("a {} without a name", n.role),
        name => format!("{} \"{}\"", n.role, cap(&name, 40)),
    }
}

/// The part of the window an order may click in, on the desktop.
fn region_of(order: &Order, area: Rect, inner: Rect) -> Rect {
    let k = (area.w as f64 / inner.w.max(1) as f64, area.h as f64 / inner.h.max(1) as f64);
    let r = order.region();
    Rect::new(area.x + ((r.x - inner.x) as f64 * k.0) as i32, area.y + ((r.y - inner.y) as f64 * k.1) as i32, (r.w as f64 * k.0) as i32, (r.h as f64 * k.1) as i32)
}

/// What begins the game: a key, or a place in the picture.
fn start_of(step: &Value) -> Result<Option<Do>> {
    let Some(v) = get(step, &["start"]).filter(|v| !v.is_null()) else { return Ok(None) };
    if let Some(key) = v.as_str().filter(|s| !s.trim_start().starts_with(['[', '{'])) {
        return Ok(Some(Do::Press(keys::key(key)?, 60)));
    }
    let v = v.as_str().and_then(|s| serde_json::from_str(s).ok()).unwrap_or_else(|| v.clone());
    let at = |i: usize, k: &str| v.get(i).or_else(|| v.get(k)).and_then(number);
    match (at(0, "x"), at(1, "y")) {
        (Some(x), Some(y)) => Ok(Some(Do::Click(x, y))),
        _ => Err("start is the key that begins the game, like \"space\", or a place [x,y] in the picture".into()),
    }
}

/// The control the keys of an order would press or write in, if there is one:
/// that is a decision, and never the hands'.
fn in_the_way(order: &Order, nodes: &[Node], start: Option<&Do>) -> Option<String> {
    let keys = !order.keys().is_empty() || matches!(start, Some(Do::Press(..)));
    // A button minds only what presses it; an arrow key goes past it.
    let presses = order.keys().iter().any(|k| matches!(k.as_str(), "enter" | "space")) || matches!(start, Some(Do::Press(k, _)) if matches!(k.as_str(), "enter" | "space"));
    let past = |n: &Node| !presses && ["button", "split button", "toggle button", "checkbox", "switch", "link"].contains(&n.role.as_str());
    let n = nodes.iter().find(|n| n.focused && keys && !past(n) && (ordinary(n) || n.role == "document" && !n.fixed && n.can(Can::Set)))?;
    Some(format!("the keys would go to {}: click into the game first. An order is only for what moves, not for writing or pressing controls", called(n)))
}

/// The control that has the keyboard, the innermost of them.
fn holder(nodes: &[Node]) -> Option<String> {
    nodes.iter().rev().find(|n| n.focused && n.role != "window").map(|n| n.id.clone())
}

impl Hands {
    /// `play`: give an order, look at the one that runs, change or end it.
    pub(super) fn play(&mut self, run: &mut Run, step: &Value) -> Reply {
        let what = said(step);
        let session = run.ask.session.clone();
        let own = self.playing.as_ref().is_some_and(|p| p.session == session);
        let how = if std::mem::replace(&mut self.session(&session).taught, true) { String::new() } else { format!("{HOW}\n") };
        let mut failed = None;
        if get(step, &["code"]).is_some() {
            // The person may be about to leave this window.
            failed = (0..4).find_map(|_| Some(self.begin(run, step)).filter(|r| r.as_ref().err().is_none_or(|e| e != AGAIN))).unwrap_or_else(|| Err("the person keeps going back to that window: try again later".into())).err();
        } else if !own {
            failed = Some(if how.is_empty() { "no order runs. One needs: order (in words), see, keys or clicks, and code".into() } else { "no order runs".into() });
        } else if yes(step, "stop") {
            self.over(false, "you ended it");
        } else if let Some(p) = self.playing.as_mut() {
            p.looked = Instant::now();
            failed = get(step, &["state"]).and_then(|s| p.order.set(s).err());
            if failed.is_none() && get(step, &["start"]).is_some() {
                failed = self.next_round(run, step).err();
            }
        }
        if let Some(e) = failed {
            // One that ran before goes on or has ended: that is told too.
            let rest = if own { self.report(run, false).0 } else { String::new() };
            return Reply { text: format!("{}\n{rest}{how}", sentence(&e)), error: true, quotes: true, shown: Shown { what, ..Shown::default() }, ..Reply::default() };
        }
        // The hands go on while the model waits for the answer, and after it.
        let away = self.playing.as_ref().map_or(0.0, |p| p.away.as_secs_f64());
        let look = num(step, "look").unwrap_or(LOOK).clamp(0.0, away);
        let end = Instant::now() + Duration::from_secs_f64(look);
        while self.playing.as_ref().is_some_and(|p| p.over.is_none() && !p.order.has_news()) && Instant::now() < end {
            if run.ask.stop.load(Ordering::Relaxed) {
                self.over(false, STOPPED);
                break;
            }
            let nap = self.beat();
            std::thread::sleep(nap.min(end.saturating_duration_since(Instant::now())));
        }
        let more = self.unnamed();
        let (mut text, picture) = self.report(run, true);
        text.push_str(&more);
        let text = text + &how;
        if let Some(p) = &mut self.playing {
            p.looked = Instant::now();
        }
        // What happened elsewhere; the order itself tells of its window.
        let within = self.playing.as_ref().map(|p| (p.window.id, p.began));
        let (before, now) = self.heard(run, within);
        let text = and(text, &format!("{before}{now}"));
        let shown = Shown { what, picture, app: run.program.clone(), window: run.window, ..Shown::default() };
        run.watch.shown(&shown);
        Reply { text, error: false, shown, quotes: true, ..Reply::default() }
    }

    /// Begin the next round with the order that runs.
    fn next_round(&mut self, run: &mut Run, step: &Value) -> Result<()> {
        let start = start_of(step)?;
        let Some(window) = self.playing.as_ref().filter(|p| p.over.is_none()).map(|p| p.window.clone()) else { return Err("the order has ended: give it again as a whole, with start".into()) };
        if let Some(why) = guard::persons(&window) {
            return Err(why);
        }
        self.foreseen(run, &window, step)?;
        may(run, if window.shell { DESKTOP } else { &window.program }, step, false)?;
        if let Some(p) = self.playing.as_mut() {
            (p.start, p.begins) = (start.clone(), start);
        }
        Ok(())
    }

    /// All that moved stands still: a round is over, perhaps. The model hears
    /// of it at once, or has said beforehand that the next may begin.
    fn stands_still(&self, p: &mut Playing, from: f64, since: f64) {
        let went = since - from;
        p.lasted.push(went);
        p.fell = p.sheet(9, since + FILM);
        p.order.anew();
        match &p.begins {
            Some(start) if p.again => {
                p.start = Some(start.clone());
                p.log.push(format!("{since:.2} s  all stood still after {went:.1} s, and it began again"));
            }
            begins => {
                let how = match begins {
                    Some(Do::Press(key, _)) => format!(r#" {{"action":"play","start":"{key}"}} begins the next with the same order"#),
                    Some(Do::Click(x, y)) => format!(r#" {{"action":"play","start":[{x:.0},{y:.0}]}} begins the next with the same order"#),
                    _ => " If something begins the next, give it as start".into(),
                };
                p.order.says(format!("all that moved stands still since {since:.1} s, after it went on for {went:.1} s: a round is over, perhaps.{how}"));
            }
        }
    }

    /// Take an order: everything it may do is settled before it begins.
    fn begin(&mut self, run: &mut Run, step: &Value) -> Result<()> {
        let session = run.ask.session.clone();
        if let Some(why) = self.desk.closed() {
            return Err(format!("{why}. Only the person can go on from there: tell them"));
        }
        let window = match get(step, &["window"]) {
            Some(w) => self.named(&session, w)?,
            None => self.current(&session)?,
        };
        if guard::runs_commands(&window) {
            return Err(format!("{} runs what is typed as commands: use key or type there, one act at a time", window.program));
        }
        // The hands go on with the order before while this one is read.
        let running = self.playing.as_ref().is_some_and(|p| p.over.is_none() && p.session == session && p.window.id == window.id);
        if running {
            // This window was allowed, and the order watches for the person.
            if let Some(why) = guard::persons(&window) {
                return Err(why);
            }
            self.foreseen(run, &window, step)?;
            may(run, if window.shell { DESKTOP } else { &window.program }, step, false)?;
            self.beat();
        } else {
            self.allowed(run, &window, step)?;
        }
        let all = self.desk.windows()?;
        let area = self.window_area(&window)?;
        let start = start_of(step)?;
        // What the model means is in the pixels of the picture it has.
        let meant = self.base(&session, step)?.map(|b| b.0);
        // Of the window, or of more than that, such as the whole desktop.
        let shows = |f: &Frame| match f.window {
            Some(w) => w.0 == window.id && (f.area.w, f.area.h) == (area.w, area.h),
            None => f.area.meet(&area) == area,
        };
        // Colors are the same in any picture. Only places are not, and then it
        // must be the one that was meant.
        let places = get(step, &["region"]).is_some() || get(step, &["picture"]).is_some() || get(step, &["see"]).and_then(Value::as_object).is_some_and(|o| o.values().any(|v| !v.is_string())) || matches!(start, Some(Do::Click(..)));
        let shots = &self.session(&session).shots;
        let had = shots.iter().rev().find(|s| if places { Some(s.number) == meant } else { Some(s.number) <= meant } && shows(&s.frame)).map(|s| (s.number, s.picture.clone(), s.frame.clone()));
        let (number, base, frame) = had.ok_or_else(|| format!("look first: an order is about what you see, in the pixels of the last picture you had seen when you wrote it, and that must show the whole window. screenshot {} and then give the order", window.program))?;
        if Some(number) != meant {
            run.notes.push(format!("Its places are pixels of picture {number}, the last that shows the whole window."));
        }
        let (inner, around) = match frame.window {
            Some(_) => (Rect::new(0, 0, base.w as i32, base.h as i32), None),
            None => {
                let (a, b) = (frame.back(area.x, area.y), frame.back(area.x + area.w, area.y + area.h));
                (Rect::new(a.0, a.1, (b.0 - a.0).max(1), (b.1 - a.1).max(1)), Some((base.clone(), frame.area)))
            }
        };
        let order = Order::new(step, &base, inner)?;
        if let Some(Do::Click(x, y)) = start.as_ref().filter(|s| matches!(s, Do::Click(x, y) if !inner.holds(*x as i32, *y as i32))) {
            return Err(format!("start: {x}, {y} is not in {}", window.program));
        }
        // Never in ordinary programs: what a control does is a decision.
        let there = region_of(&order, area, inner);
        // An order that may do no more than the one before has been looked at.
        let known = self.playing.as_ref().filter(|_| running).is_some_and(|p| start.is_none() && !order.clicks() && order.keys().iter().all(|k| p.order.keys().contains(k)));
        let (mut fenced, mut keyed) = (None, None);
        if !known {
            let looks = Instant::now();
            let nodes = self.desk.tree(window.id, MOST).map(|t| t.nodes).unwrap_or_default();
            (fenced, keyed) = (Some((Instant::now(), looks.elapsed())), holder(&nodes));
            if let Some(why) = in_the_way(&order, &nodes, start.as_ref()) {
                return Err(why);
            }
            if let Some(Do::Click(x, y)) = start {
                let k = (area.w as f64 / inner.w as f64, area.h as f64 / inner.h as f64);
                let (x, y) = (area.x + ((x - inner.x as f64) * k.0) as i32, area.y + ((y - inner.y as f64) * k.1) as i32);
                if let Some(n) = nodes.iter().find(|n| ordinary(n) && n.rect.holds(x, y)) {
                    return Err(format!("{} begins it, and pressing a control is an act of its own. In one reply: first click it with \"wait\":false, then play without start", called(n)));
                }
            }
        }
        if running {
            self.beat();
        }
        run.window = window.id;
        run.program = window.program.clone();
        // Beside the person where the window takes that, else with their yes.
        let first = order.keys().first().cloned().or_else(|| if let Some(Do::Press(k, _)) = &start { Some(k.clone()) } else { None }).map(|key| Step::Press { key });
        // Asked of the middle of where it plays: it has clicked nowhere yet.
        let mouse = (order.clicks() || matches!(start, Some(Do::Click(..)))).then(|| there.center()).map(|(x, y)| Step::Move { x, y });
        let mut shared = word(step, "by").as_deref() == Some("shared") || get(step, &["code"]).is_some_and(|c| text_of(c).contains("moveBy")) || known && self.playing.as_ref().is_some_and(|p| p.shared);
        for (kind, s) in [("keys", first), ("mouse", mouse)] {
            if let Some(s) = s.filter(|_| !shared && !known) {
                shared = self.heeds.get(&(run.program.clone(), kind)) == Some(&false) || self.desk.takes(window.id, None, &s)? == Sent::No;
            }
        }
        if shared {
            // What was the person's before the order that this one replaces.
            let old = self.playing.as_mut().and_then(|p| p.turn.take());
            let kept = old.is_some();
            run.turn = old;
            let up = self.by_turns(run, step).and_then(|()| {
                run.shared = true;
                let up = self.front(run, &window);
                run.shared = false;
                if up? { Ok(()) } else { Err(format!("{} could not be brought to the front: nothing was done", window.program)) }
            });
            if let Err(e) = up {
                match self.playing.as_mut().filter(|_| kept) {
                    Some(p) => p.turn = run.turn.take(),
                    None => self.back(run, true),
                }
                return Err(e);
            }
        }
        let away = num(step, "seconds").unwrap_or(AWAY).clamp(0.5, MOST_AWAY);
        let now = Instant::now();
        let mut new = Playing {
            session,
            what: word(step, "order").unwrap_or_else(|| "play".into()),
            order,
            covered: !shared && Self::covered(&window, &all),
            area,
            inner,
            around,
            begins: start.clone(),
            again: yes(step, "again"),
            lasted: Vec::new(),
            fell: None,
            start,
            started: None,
            ring: Vec::new(),
            before: None,
            paused: None,
            turn: run.turn.take(),
            shared,
            pointer: run.ask.pointer,
            at: self.desk.pointer().ok().map(|p| (p.x, p.y)),
            theirs: run.theirs,
            began: now,
            looked: now,
            away: Duration::from_secs_f64(away),
            ran: None,
            last: None,
            due: Vec::new(),
            held: Vec::new(),
            rounds: now,
            fenced,
            keyed,
            known: all.iter().filter(|w| w.pid == window.pid).map(|w| w.id).collect(),
            vain: None,
            stir: 0.05,
            sudden: yes(step, "sudden"),
            tally: BTreeMap::new(),
            frames: 0,
            changed: None,
            pace: (0.0, 0),
            eye: Laps::default(),
            mind: Laps::default(),
            hand: Laps::default(),
            way: Laps::default(),
            sent: Laps::default(),
            told: false,
            asked: None,
            older: Laps::default(),
            acts: VecDeque::new(),
            fence: Laps::default(),
            aim: Laps::default(),
            back: 0,
            film: VecDeque::new(),
            log: Vec::new(),
            over: None,
            ended: None,
            noted: false,
            rang: false,
            window,
        };
        // The one before goes on until now: nothing is lost in between.
        match self.playing.take() {
            Some(old) if old.over.is_none() && old.session == new.session && old.window.id == new.window.id && old.shared == new.shared => {
                if let Err(e) = self.hand_over(old, &mut new, get(step, &["state"])) {
                    self.desk.release();
                    return Err(e);
                }
            }
            old => {
                self.playing = old;
                self.gives_way(&new.session);
                self.over(false, "another order was given");
            }
        }
        self.playing = Some(new);
        Ok(())
    }

    /// From one order to the next while the game goes on: what both may hold
    /// stays held, and time, counts and `state` go on.
    fn hand_over(&mut self, mut old: Playing, new: &mut Playing, state: Option<&Value>) -> Result<()> {
        let keys = new.order.keys();
        let same = old.inner == new.inner;
        new.before = Some(format!("It took over from \"{}\", which did until then: {}. It saw: {}.\n", cap(&old.what, 60), old.done(), old.order.seen()));
        new.log.append(&mut old.log);
        new.log.extend(old.order.log());
        new.log.extend(old.order.news().into_iter().map(|(t, line)| format!("{t:.2} s  {line}")));
        new.paused = old.ran.or(Some(old.began));
        for (key, since) in std::mem::take(&mut old.held) {
            if keys.contains(&key) {
                new.held.push((key, since));
            } else {
                self.hand_out(&mut old, &[Step::Let { key }])?;
            }
        }
        new.due.append(&mut old.due);
        let held: Vec<String> = new.held.iter().map(|h| h.0.clone()).collect();
        new.order.takes_over(&old.order, &held, same)?;
        if let Some(state) = state {
            new.order.set(state)?;
        }
        (new.began, new.frames, new.stir, new.started) = (old.began, old.frames, old.stir, old.started);
        (new.eye, new.mind, new.hand, new.fence, new.aim) = (old.eye, old.mind, old.hand, old.fence, old.aim);
        (new.way, new.sent, new.told, new.asked, new.older, new.acts) = (old.way, old.sent, old.told, old.asked, old.older, old.acts);
        new.back = old.back;
        (new.lasted, new.fell) = (old.lasted, old.fell);
        (new.changed, new.pace) = (old.changed, old.pace);
        new.begins = new.begins.take().or(old.begins);
        if same {
            (new.film, new.last, new.ring) = (old.film, old.last, old.ring);
        }
        new.known.extend(old.known);
        // With the person's mouse: what was theirs before both.
        new.turn = new.turn.take().or(old.turn);
        Ok(())
    }

    /// End an order: let go of everything and give back what was the person's.
    pub(super) fn over(&mut self, meant: bool, why: &str) {
        let Some(mut p) = self.playing.take() else { return };
        if p.over.is_none() {
            self.desk.release();
            for (key, since) in p.held.drain(..) {
                p.tally.entry(keys::said(&[key])).or_default().1 += since.elapsed().as_secs_f64();
            }
            p.due.clear();
            if let Some(turn) = p.turn.take() {
                // Put back by `tick`, at once.
                self.owed = Some(Turn { since: Instant::now().checked_sub(Duration::from_secs(60)).unwrap_or(turn.since), ..turn });
            }
            p.over = Some((meant, why.to_string()));
            p.ended = Some(Instant::now());
        }
        self.playing = Some(p);
    }

    /// Why the hands must stop now, whatever the order says.
    fn halt(&mut self, p: &mut Playing) -> Result<Option<String>> {
        let (person, idle) = self.person()?;
        if person.stop {
            self.halted = true;
            return Ok(Some(taken(&format!("pressed {STOP}"))));
        }
        if p.looked.elapsed() > p.away {
            return Ok(Some(format!("you had not looked for {} s", p.away.as_secs_f64())));
        }
        if p.shared && self.desk.sole().is_none() {
            let now = self.desk.pointer()?;
            if now.esc {
                return Ok(Some(taken("pressed Esc")));
            }
            if let Some((x, y)) = p.at.filter(|_| !now.hidden) {
                if (now.x - x).abs().max((now.y - y).abs()) > NUDGE {
                    return Ok(Some(taken("moved the mouse")));
                }
            }
        }
        if p.rounds.elapsed() < ROUNDS {
            return Ok(None);
        }
        p.rounds = Instant::now();
        if let Some(why) = self.desk.closed() {
            return Ok(Some(why));
        }
        let all = self.desk.windows()?;
        let Some(w) = all.iter().find(|w| w.id == p.window.id && !w.minimised) else { return Ok(Some("the window is gone".into())) };
        if (w.rect.w, w.rect.h) != (p.window.rect.w, p.window.rect.h) {
            return Ok(Some("the window has another size now".into()));
        }
        if let Some(new) = all.iter().find(|o| o.pid == w.pid && !p.known.contains(&o.id)) {
            return Ok(Some(format!("a new window came up: \"{}\"", cap(&new.title, 60))));
        }
        if w.blocked {
            return Ok(Some("a dialog holds the window".into()));
        }
        // Moved with everything in it.
        p.area = Rect::new(p.area.x + w.rect.x - p.window.rect.x, p.area.y + w.rect.y - p.window.rect.y, p.area.w, p.area.h);
        p.window.rect = w.rect;
        if p.shared {
            if !all.iter().any(|o| o.front && o.pid == w.pid) {
                return Ok(Some("another window came to the front".into()));
            }
        } else {
            p.covered = Self::covered(w, &all);
            if person.window == w.id && p.theirs != w.id && p.theirs != 0 {
                if idle.is_some_and(|i| i < 500) {
                    return Ok(Some("the person went into this window".into()));
                }
                // It came to the front by itself because of an act.
                self.desk.window(p.theirs, WindowDo::Focus)?;
            }
        }
        Ok(None)
    }

    fn hand_out(&mut self, p: &mut Playing, steps: &[Step]) -> Result<()> {
        if p.shared {
            self.unmixed(steps)?;
            self.ours = Some(Instant::now());
            let done = self.desk.input(steps);
            self.ours = Some(Instant::now());
            // The mouse is where it was put, or where the program holds it.
            if steps.iter().any(|s| matches!(s, Step::Move { .. } | Step::MoveBy { .. })) {
                p.at = self.desk.pointer().ok().map(|p| (p.x, p.y));
            }
            return done;
        }
        self.desk.deliver(p.window.id, None, steps)
    }

    fn does(&mut self, p: &mut Playing, mut what: Do) -> Result<()> {
        // Each click is looked at where it goes, as it is now: a dialog may
        // have come up there since the picture. A control is never pressed.
        if let Do::Click(x, y) = what {
            let (dx, dy) = p.on_desktop(x, y);
            let began = Instant::now();
            let nodes = self.desk.tree(p.window.id, MOST)?.nodes;
            p.fence.add(began.elapsed().as_secs_f64() * 1_000.0);
            if let Some(n) = nodes.iter().find(|n| ordinary(n) && n.rect.holds(dx, dy)) {
                // It aimed at something else, and that is not there: then the
                // order is right and goes on.
                if !self.still_aims(p, &mut what)? {
                    return Ok(());
                }
                return Err(format!("its click at {x:.0}, {y:.0} would have pressed {}. An order is only for what moves in a picture: give it the region of the game, and press such a control yourself with click", called(n)));
            }
            // The person's own mouse reaches whatever lies on top.
            if p.shared && self.desk.at(dx, dy)?.is_some_and(|id| id != p.window.id) {
                return Err(format!("another window lies where it would have clicked, at {x:.0}, {y:.0}"));
            }
            // Last of all, for it shows first: is what it aims at still there?
            if !self.still_aims(p, &mut what)? {
                return Ok(());
            }
        }
        if let Do::Hold(key) | Do::Press(key, _) = &what {
            let presses = matches!(key.as_str(), "enter" | "space" | "delete");
            self.still_free(p, &what, presses)?;
        }
        let now = Instant::now();
        // A press that is still down ends before the next of the same.
        let same = |s: &Step, key: &str| matches!(s, Step::Let { key: k } if k == key);
        match what {
            Do::Hold(key) => {
                self.hand_out(p, &[Step::Press { key: key.clone() }])?;
                p.tally.entry(keys::said(&[key.clone()])).or_default().0 += 1;
                p.held.push((key, now));
            }
            Do::Let(key) => {
                self.hand_out(p, &[Step::Let { key: key.clone() }])?;
                if let Some(i) = p.held.iter().position(|h| h.0 == key) {
                    let since = p.held.remove(i).1;
                    p.tally.entry(keys::said(&[key])).or_default().1 += since.elapsed().as_secs_f64();
                }
            }
            Do::Press(key, ms) => {
                if let Some(i) = p.due.iter().position(|d| same(&d.1, &key)) {
                    let s = p.due.remove(i).1;
                    self.hand_out(p, &[s])?;
                }
                self.hand_out(p, &[Step::Press { key: key.clone() }])?;
                p.tally.entry(keys::said(&[key.clone()])).or_default().0 += 1;
                p.due.push((now + Duration::from_millis(ms), Step::Let { key }));
            }
            Do::Click(x, y) => {
                if let Some(i) = p.due.iter().position(|d| matches!(d.1, Step::Up { .. })) {
                    let s = p.due.remove(i).1;
                    self.hand_out(p, &[s])?;
                }
                let (x, y) = p.on_desktop(x, y);
                self.hand_out(p, &[Step::Move { x, y }, Step::Down { button: Button::Left, count: 1 }])?;
                p.due.push((now + Duration::from_millis(18), Step::Up { button: Button::Left, count: 1 }));
                p.tally.entry("click".into()).or_default().0 += 1;
                self.pointed(p, x, y);
            }
            Do::Move(x, y) => {
                let (x, y) = p.on_desktop(x, y);
                self.hand_out(p, &[Step::Move { x, y }])?;
                self.pointed(p, x, y);
            }
            Do::MoveBy(x, y) => {
                self.hand_out(p, &[Step::MoveBy { x: x.round() as i32, y: y.round() as i32 }])?;
                p.tally.entry("turn".into()).or_default().0 += 1;
            }
        }
        p.vain.get_or_insert(now);
        Ok(())
    }

    /// Before a key goes down: a control may have the keyboard now, and would
    /// be pressed or written in. While the one that had it has it still,
    /// asking that one will do; where none is known to have it, all are
    /// looked at.
    fn still_free(&mut self, p: &mut Playing, what: &Do, presses: bool) -> Result<()> {
        let began = Instant::now();
        let still = match &p.keyed {
            Some(id) => self.desk.node(id).ok().flatten().is_some_and(|n| n.focused),
            None => false,
        };
        let known = match (presses, p.fenced) {
            (_, None) => false,
            // What presses may not be taken back.
            (true, Some((at, _))) => still && at.elapsed() <= FENCE,
            // Where a look takes long, the game would stand still for it.
            (false, Some((at, took))) => still || p.keyed.is_none() && at.elapsed() <= FENCE.max(took * 10),
        };
        if !known {
            let nodes = match self.desk.tree(p.window.id, MOST) {
                Ok(t) => t.nodes,
                Err(e) if presses => return Err(e),
                Err(_) => Vec::new(),
            };
            if let Some(why) = in_the_way(&p.order, &nodes, Some(what)) {
                return Err(why);
            }
            p.keyed = holder(&nodes);
            p.fenced = Some((Instant::now(), began.elapsed()));
        }
        p.fence.add(began.elapsed().as_secs_f64() * 1_000.0);
        Ok(())
    }

    /// Whether what a click goes to is there still; it goes along with that.
    fn still_aims(&mut self, p: &mut Playing, what: &mut Do) -> Result<bool> {
        let Do::Click(x, y) = *what else { return Ok(true) };
        let began = Instant::now();
        let place = p.order.around(x, y).meet(&p.inner);
        let fresh = self.again(p, place)?;
        let aimed = p.order.aims(x, y, place, &fresh);
        p.aim.add(began.elapsed().as_secs_f64() * 1_000.0);
        match aimed {
            Ok((x, y)) => *what = Do::Click(x, y),
            Err(why) => {
                p.back += 1;
                if p.back == 1 {
                    p.order.says(format!("its click at {x:.0}, {y:.0} was not made: {why}. It may be a control: look at it and decide"));
                }
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// A place of the order's picture as it is at this moment.
    fn again(&mut self, p: &Playing, place: Rect) -> Result<Picture> {
        let (w, h) = (p.inner.w.max(1), p.inner.h.max(1));
        let (x, y) = (place.x - p.inner.x, place.y - p.inner.y);
        if p.covered {
            if let Some(all) = self.desk.portrait(p.window.id)?.filter(|s| !s.plain()) {
                return Ok(all.sized(w as u32, h as u32).cut(Rect::new(x, y, place.w, place.h)));
            }
        }
        let on = |v: i32, long: i32, size: i32| (v as f64 * long as f64 / size as f64).round() as i32;
        let (l, t) = (on(x, p.area.w, w), on(y, p.area.h, h));
        let area = Rect::new(p.area.x + l, p.area.y + t, on(x + place.w, p.area.w, w) - l, on(y + place.h, p.area.h, h) - t);
        Ok(self.desk.capture(area)?.sized(place.w as u32, place.h as u32))
    }

    fn pointed(&mut self, p: &Playing, x: i32, y: i32) {
        self.own = (x, y);
        if !p.shared && p.pointer {
            self.drawn = Some(Instant::now());
            self.desk.cursor(Some((x, y)), p.window.id);
        }
    }

    /// One look of a running order and what follows from it. How long there is
    /// nothing to do.
    pub(super) fn beat(&mut self) -> Duration {
        let Some(mut p) = self.playing.take() else { return ROUNDS };
        if p.over.is_some() {
            self.playing = Some(p);
            return ROUNDS;
        }
        let came = self.beat_of(&mut p);
        self.playing = Some(p);
        let (meant, why) = match came {
            Ok(Ok(nap)) => return nap,
            Ok(Err(over)) => over,
            Err(e) => (false, e),
        };
        self.ends(meant, &why);
        ROUNDS
    }

    /// [`Hands::over`] by no word of the model's: it does not know yet.
    pub(super) fn ends(&mut self, meant: bool, why: &str) {
        self.over(meant, why);
        if let Some(p) = &self.playing {
            tell(p, why, true);
        }
    }

    #[allow(clippy::type_complexity)]
    fn beat_of(&mut self, p: &mut Playing) -> Result<std::result::Result<Duration, (bool, String)>> {
        if let Some(why) = self.halt(p)? {
            return Ok(Err((false, why)));
        }
        while let Some(i) = p.due.iter().position(|d| d.0 <= Instant::now()) {
            let s = p.due.remove(i).1;
            self.hand_out(p, &[s])?;
        }
        let began = Instant::now();
        let shot = if p.covered { self.desk.portrait(p.window.id)?.filter(|s| !s.plain()) } else { None };
        let shot = match shot {
            Some(s) => s,
            None => self.desk.capture(p.area)?,
        };
        let drawn = self.desk.taken().filter(|_| !p.covered);
        p.told = drawn.is_some();
        let drawn = drawn.unwrap_or(began).min(Instant::now());
        let before = p.asked.replace(began);
        let shot = shot.sized(p.inner.w as u32, p.inner.h as u32);
        let heard = sounds(&p.session);
        let rings = heard.as_ref().is_some_and(|h| !h.is_empty());
        let eye = began.elapsed().as_secs_f64() * 1_000.0;
        let same = p.last.as_ref() == Some(&shot);
        if same {
            if !p.order.by_ear() && p.vain.is_some_and(|v| v.elapsed() > IDLE) {
                return Ok(Err((false, format!("its acts had no effect: nothing in the picture changed for {:.1} s", IDLE.as_secs_f64()))));
            }
            // The lines may count on time as well, and a sound is for them at
            // once.
            if !rings && p.start.is_none() && p.ran.is_some_and(|r| r.elapsed() < Duration::from_millis(50)) {
                let due = p.due.iter().map(|d| d.0.saturating_duration_since(Instant::now())).min().unwrap_or(ROUNDS);
                self.desk.next(due.min(Duration::from_millis(if eye > 4.0 { 1 } else { 4 })).max(Duration::from_millis(1)));
                return Ok(Ok(Duration::ZERO));
            }
        } else {
            p.vain = None;
            p.frames += 1;
            if let Some(took) = p.changed.replace(Instant::now()).map(|c| c.elapsed().as_secs_f64()).filter(|s| *s < PAUSE) {
                p.pace = (p.pace.0 + took, p.pace.1 + 1);
            }
            // All at once another picture: a dialog, a menu, the next level.
            if let Some(was) = &p.last {
                let (a, b) = (was.coarse(), shot.coarse());
                let part = a.iter().zip(&b).filter(|(a, b)| a.abs_diff(**b) > 20).count() as f64 / a.len().max(1) as f64;
                // Foreseen: it has just begun the game, or waits for something
                // to come up.
                let foreseen = p.sudden || p.started.is_some_and(|s| s.elapsed() < STARTS) || p.order.awaits();
                if !foreseen && p.frames > 3 && part > 0.45 && part > p.stir * 4.0 + 0.15 {
                    p.last = Some(shot.clone());
                    self.keep(p, &shot, true);
                    return Ok(Err((false, "the whole picture changed at once: another screen, perhaps".into())));
                }
                p.stir = p.stir * 0.9 + part * 0.1;
            }
        }
        p.last = Some(shot.clone());
        p.ran = Some(Instant::now());
        let (t, read) = (p.time(), Instant::now());
        p.order.hears(heard);
        let seen = p.placed(&shot);
        if p.ring.last().is_none_or(|r| t - r.0 >= APART) {
            if p.ring.len() > 3 {
                p.ring.remove(0);
            }
            p.ring.push((t, shot));
        }
        let Came { wants, end, saw, thought } = p.order.look(seen, drawn.saturating_duration_since(p.began).as_secs_f64().min(t), t);
        let decided = Instant::now();
        // It has seen how things stand: now the game may begin.
        if let Some(start) = p.start.take().filter(|_| end.is_none()) {
            self.does(p, start)?;
            p.started = Some(Instant::now());
        }
        if let Some(rested) = p.paused.take() {
            let line = format!("The hands rested {} ms in between.\n", rested.elapsed().as_millis());
            p.before.get_or_insert_default().push_str(&line);
        }
        let acts = !wants.is_empty();
        for w in wants {
            self.does(p, w)?;
        }
        let after = |at: Instant| at.saturating_duration_since(drawn).as_secs_f64() * 1_000.0;
        if acts {
            let all = [after(read), after(decided), after(Instant::now())];
            p.sent.add(all[2] - all[1]);
            if p.acts.len() >= 8 {
                p.acts.pop_front();
            }
            p.acts.push_back((t, all));
        }
        if !same {
            p.way.add(after(read));
            if let Some(before) = before.filter(|_| !p.told) {
                p.older.add(began.saturating_duration_since(before).as_secs_f64() * 1_000.0);
            }
            p.eye.add(eye);
            p.mind.add(saw + thought);
            if acts {
                p.hand.add(drawn.elapsed().as_secs_f64() * 1_000.0);
            }
        }
        for line in p.order.log() {
            p.log.push(line);
        }
        if let Some(now) = p.last.clone().filter(|_| end.is_some() || p.film.back().is_none_or(|f| t - f.0 >= FILM)) {
            self.keep(p, &now, end.is_some());
        }
        if let Some((meant, why)) = end {
            return Ok(Err((meant, if why.is_empty() { if meant { "it is done".into() } else { "it stopped itself".into() } } else { why })));
        }
        if let Some((from, since)) = p.order.rests() {
            self.stands_still(p, from, since);
        }
        if let Some(line) = p.order.newest().filter(|_| !p.rang) {
            p.rang = true;
            tell(p, &line, false);
        }
        Ok(Ok(Duration::from_millis(1)))
    }

    /// Keep a picture for the sheet, with what the order takes for its things.
    fn keep(&mut self, p: &mut Playing, now: &Picture, last: bool) {
        let k = (now.w as usize).div_ceil(THUMB);
        let mut small = thumb(now, k);
        for r in p.places() {
            let k = k as i32;
            small.outline(Rect::new(r.x / k - 2, r.y / k - 2, r.w / k + 4, r.h / k + 4));
        }
        let t = p.time();
        if last && p.film.back().is_some_and(|f| t - f.0 < 0.02) {
            p.film.pop_back();
        }
        p.film.push_back((t, small));
        while p.film.len() > 40 {
            p.film.pop_front();
        }
    }

    /// What the order saw and did since the last time, for the model to judge.
    pub(super) fn report(&mut self, run: &mut Run, look: bool) -> (String, Option<Picture>) {
        let Some(mut p) = self.playing.take() else { return (String::new(), None) };
        let session = run.ask.session.clone();
        if p.session != session {
            let who = p.window.program.clone();
            self.playing = Some(p);
            return (format!("Another session's order runs in {who}.\n"), None);
        }
        (run.window, run.program) = (p.window.id, p.window.program.clone());
        let mut out: String = run.notes.drain(..).map(|n| n + "\n").collect();
        let time = p.time();
        let ago = p.ended.map(|e| e.elapsed().as_secs_f64()).filter(|s| *s > 1.0).map_or(String::new(), |s| format!(", {s:.0} s ago"));
        match &p.over {
            Some((true, why)) => out.push_str(&format!("The order \"{}\" is done after {time:.1} s{ago}: {why}. Every key is let go.\n", cap(&p.what, 80))),
            Some((false, why)) => out.push_str(&format!("The order \"{}\" ended after {time:.1} s{ago}: {why}. Every key is let go; what to do now is yours to judge.\n", cap(&p.what, 80))),
            None => out.push_str(&format!("The order \"{}\" runs, {time:.1} s so far. Look again with {{\"action\":\"play\"}} within {} s, or it lets go. New code changes it, stop:true ends it.\n", cap(&p.what, 80), p.away.as_secs_f64())),
        }
        p.rang = false;
        out.push_str(&p.before.take().unwrap_or_default());
        for (t, line) in p.order.news() {
            out.push_str(&format!("At {t:.2} s it tells: {line}\n"));
        }
        out.push_str(&format!("Seen: {}.\nDone: {}{}.\n", p.order.seen(), p.done(), if p.shared { ", with the person's mouse and keyboard" } else { "" }));
        if !p.lasted.is_empty() {
            let last: Vec<String> = p.lasted.iter().rev().take(8).rev().map(|s| format!("{s:.1}")).collect();
            out.push_str(&format!("Rounds that are over: {}; the last went on for {} s.\n", p.lasted.len(), last.join(", ")));
        }
        if p.pace.1 > 0 {
            out.push_str(&format!("Speed: while something went on the picture changed {:.0} times a second; from a change to the act {}, of it taking the picture {}, looking and deciding {}, sending {}.\n", p.pace.1 as f64 / p.pace.0.max(0.001), p.hand.said(), p.eye.said(), p.mind.said(), p.sent.said()));
            let way = p.way.said();
            out.push_str(&if p.told {
                format!("A picture was read {way} after it was drawn, as the browser tells.\n")
            } else {
                format!("A picture was read {way} after it was asked for: when it was drawn is not told here. What was new in it may have been there {} longer.\n", p.older.said())
            });
        }
        if !p.acts.is_empty() {
            let all: Vec<String> = p.acts.drain(..).map(|(t, [read, decided, sent])| format!("at {t:.2} s read {read:.0}, decided {decided:.0}, sent {sent:.0}")).collect();
            out.push_str(&format!("The last acts, in ms after their picture was {}: {}.\n", if p.told { "drawn" } else { "asked for" }, all.join("; ")));
        }
        if p.aim.0.len() + p.fence.0.len() > 0 {
            let back = std::mem::take(&mut p.back);
            let back = if back > 0 { format!(" {back} clicks were not made, as something else lay there.") } else { String::new() };
            out.push_str(&format!("Before each click or key it looks once more: at the controls {}, at the picture {}.{back}\n", p.fence.said(), p.aim.said()));
        }
        let log = std::mem::take(&mut p.log);
        if !log.is_empty() {
            let skip = log.len().saturating_sub(12);
            if skip > 0 {
                out.push_str(&format!("Log ({skip} lines before these):\n"));
            } else {
                out.push_str("Log:\n");
            }
            log.iter().skip(skip).for_each(|l| out.push_str(&format!("  {l}\n")));
        }
        let mut picture = None;
        if look && run.ask.sees {
            if p.over.is_some() {
                picture = p.sheet(9, f64::MAX);
                if picture.is_some() {
                    out.push_str("The sheet shows its last moments with the times below; what it took for its things is framed. screenshot shows how it is now.\n");
                }
            } else if let Some(fell) = p.fell.take() {
                out.push_str("The sheet shows the last moments of the round that is over, with the times below; what it took for its things is framed. screenshot shows how it is now.\n");
                picture = Some(fell);
            } else if let Some(now) = p.last.clone() {
                let seen = p.placed(&now);
                let now = match &p.around {
                    None => self.give(&session, seen, p.area, Some(&p.window.clone())),
                    // The same pixels as the order's: only the window is new.
                    Some((_, area)) => self.give(&session, seen, *area, None),
                };
                out.push_str(&format!("Picture {} is how it was at the end of this answer ({}x{}): x and y are its pixels.\n", self.session(&session).count, now.w, now.h));
                picture = Some(now);
            }
        }
        if p.over.is_none() {
            self.playing = Some(p);
        }
        (out, picture)
    }

    /// What moves that the running order has no name for. The hands go on
    /// while it is looked for.
    fn unnamed(&mut self) -> String {
        let Some(p) = self.playing.as_mut().filter(|p| p.over.is_none() && p.ring.len() > 1) else { return String::new() };
        let (frames, named, by) = (std::mem::take(&mut p.ring), p.places(), (p.inner.x, p.inner.y));
        let work = std::thread::spawn(move || {
            let all: Vec<(f64, &Picture)> = frames.iter().map(|(t, p)| (*t, p)).collect();
            let area = all.last().map_or(Rect::default(), |f| Rect::new(0, 0, f.1.w as i32, f.1.h as i32));
            moves::seen(&all, area).others(&named, by)
        });
        while !work.is_finished() {
            let nap = self.beat();
            std::thread::sleep(nap.min(Duration::from_millis(2)));
        }
        work.join().unwrap_or_default()
    }

    /// What moves, out of a few pictures taken within some moments, the first
    /// of them already. Gives the newest with it; `fit` makes them as the model
    /// sees them. `then`: the second one, where it was taken already. `once`:
    /// what was seen to change may be over with that.
    pub(super) fn motion(&mut self, run: &Run, (began, first): (Instant, Picture), then: Option<(Instant, Picture)>, once: bool, fit: impl Fn(Picture) -> Picture, next: &mut dyn FnMut(&mut Self) -> Result<Picture>) -> Result<(Picture, Moves)> {
        let mut last = first.clone();
        let mut all = vec![(0.0, fit(first))];
        let (mut fresh, mut changed) = (1, began);
        if let Some((at, p)) = then {
            all.push(((at - began).as_secs_f64(), fit(p.clone())));
            (last, fresh, changed) = (p, 2, at);
        }
        while began.elapsed() < SPAN || fresh < 3 && began.elapsed() < MOST_SPAN {
            if run.ask.stop.load(Ordering::Relaxed) {
                return Err(STOPPED.into());
            }
            std::thread::sleep(Duration::from_millis(30));
            self.desk.next(Duration::from_millis(8));
            let at = Instant::now();
            let t = (at - began).as_secs_f64();
            let now = next(self)?;
            if now != last {
                (fresh, changed) = (fresh + 1, at);
            } else if once && fresh == 2 && at - changed >= ONCE {
                return Ok((last, Moves::default()));
            }
            last = now;
            all.push((t, fit(last.clone())));
        }
        let of: Vec<(f64, &Picture)> = all.iter().map(|(t, p)| (*t, p)).collect();
        let area = all.last().map_or(Rect::default(), |f| Rect::new(0, 0, f.1.w as i32, f.1.h as i32));
        Ok((last, moves::seen(&of, area)))
    }

    /// `watch`: what happens in a window for some seconds, as one sheet of
    /// pictures and in words.
    pub(super) fn film(&mut self, run: &mut Run, step: &Value) -> Result<(String, Option<Picture>)> {
        let session = run.ask.session.clone();
        if let Some(back) = num(step, "since") {
            let window = get(step, &["window"]).map(|w| self.named(&session, w)).transpose()?;
            return self.past(run, back, window, num(step, "from").unwrap_or(0.0).max(0.0) as usize);
        }
        let window = match get(step, &["window"]) {
            Some(w) => self.named(&session, w)?,
            None => self.current(&session)?,
        };
        if let Some(why) = guard::persons(&window) {
            return Err(why);
        }
        let seconds = num(step, "seconds").unwrap_or(3.0).clamp(0.2, 60.0);
        let all = self.desk.windows()?;
        let (first, area) = self.window_picture(&window, &all)?;
        let part = self.part(&session, step, Some(&window))?;
        let first = self.give(&session, first, area, Some(&window));
        let size = (first.w, first.h);
        let part = part.map(|r| {
            let f = Frame { area, w: size.0, h: size.1, window: None };
            let (a, b) = (f.back(r.x, r.y), f.back(r.x + r.w, r.y + r.h));
            Rect::new(a.0, a.1, b.0 - a.0, b.1 - a.1)
        });
        let region = part.map(|r| r.meet(&Rect::new(0, 0, size.0 as i32, size.1 as i32))).filter(|r| !r.empty()).unwrap_or(Rect::new(0, 0, size.0 as i32, size.1 as i32));
        let k = (region.w as usize).div_ceil(THUMB);
        let began = Instant::now();
        let mut last = first.cut(region);
        let mut film = vec![(0.0, thumb(&last, k))];
        // When something changed, and all the places where it did.
        let mut spans: Vec<(f64, f64, Rect)> = Vec::new();
        let (mut looks, mut fresh) = (0u32, 0u32);
        let every = (seconds / 60.0).max(1.0 / 30.0);
        while began.elapsed().as_secs_f64() < seconds {
            if run.ask.stop.load(Ordering::Relaxed) {
                return Err(STOPPED.into());
            }
            let all = self.desk.windows()?;
            let Some(w) = all.iter().find(|w| w.id == window.id) else { break };
            let (now, _) = self.window_picture(w, &all)?;
            let now = now.sized(size.0, size.1).cut(region);
            let t = began.elapsed().as_secs_f64();
            looks += 1;
            let parts = now.changes(&last);
            if !parts.is_empty() {
                fresh += 1;
                let place = parts.iter().fold(Rect::default(), |a, r| a.join(r));
                match spans.last_mut() {
                    Some(s) if t - s.1 < 0.25 => (s.1, s.2) = (t, s.2.join(&place)),
                    _ => spans.push((t, t, place)),
                }
                if film.last().is_none_or(|f| t - f.0 >= every) {
                    film.push((t, thumb(&now, k)));
                }
                last = now;
            }
            std::thread::sleep(Duration::from_millis(8));
        }
        let time = began.elapsed().as_secs_f64();
        let mut out = format!("Watched {} for {time:.1} s, {:.0} looks a second, {fresh} of them with something new.\n", self.label(&session, &window), looks as f64 / time);
        if spans.is_empty() {
            out.push_str("Nothing moved.\n");
        }
        let from = num(step, "from").unwrap_or(0.0).max(0.0) as usize;
        for (a, b, r) in spans.iter().skip(from).take(40) {
            out.push_str(&format!("{a:.2} to {b:.2} s: changes in [{},{},{},{}]\n", r.x + region.x, r.y + region.y, r.w, r.h));
        }
        if spans.len() > from + 40 {
            out.push_str(&format!("… {} more: watch fewer seconds, or a part of the window (region)\n", spans.len() - from - 40));
        }
        // As many as can be read, spread over all that moved.
        let most = 16.min(film.len());
        let picked: Vec<(f64, image::RgbImage)> = (0..most).map(|i| &film[i * (film.len() - 1) / (most - 1).max(1)]).filter_map(|(t, p)| Some((*t, image::RgbImage::from_raw(p.w, p.h, p.rgb.clone())?))).collect();
        let sheet = if run.ask.sees { Some(Picture::read(&meccha_watch::film(picked)?)?) } else { None };
        if sheet.is_some() {
            out.push_str(&format!("The sheet shows it with the time of each picture. Places are pixels of the window's picture ({}x{}).\n", size.0, size.1));
        }
        Ok((out, sheet))
    }

    /// Whether an order runs.
    pub fn playing_on(&self) -> bool {
        self.playing.as_ref().is_some_and(|p| p.over.is_none())
    }

    /// That an order ended and why, once, for whatever is asked next.
    pub fn ended(&mut self, session: &str) -> Option<String> {
        let p = self.playing.as_mut().filter(|p| p.session == session)?;
        let (_, why) = p.over.as_ref()?;
        if std::mem::replace(&mut p.noted, true) {
            return None;
        }
        Some(format!("Your order \"{}\" has ended: {why}. {{\"action\":\"play\"}} tells what it did.\n", cap(&p.what, 80)))
    }

    /// How many pictures this session was given: the number of the last.
    pub fn pictures(&mut self, session: &str) -> u32 {
        self.session(session).count
    }

    /// Let go of everything, whatever was going on.
    pub fn drop_all(&mut self) {
        self.over(false, "Meccha ended or something went wrong inside");
        self.desk.release();
    }

    /// The hands go to the agent of this session. Whoever had them hears of
    /// it now: it did not end its order, and would think that it runs.
    pub fn gives_way(&mut self, to: &str) {
        if self.playing_on() && self.playing.as_ref().is_some_and(|p| p.session != to) {
            self.ends(false, "another agent gave an order of its own, and only one runs at a time");
        }
    }

    /// The agent of this session no longer follows its order.
    pub fn let_go(&mut self, session: &str, why: &str) {
        if self.playing_on() && self.playing.as_ref().is_some_and(|p| p.session == session) {
            self.over(false, why);
        }
    }
}
