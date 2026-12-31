//! Things that move: an order the model gives its hands about what it has
//! just seen ([`crate::order`]), and a stretch of time looked at as one sheet.
//!
//! The model decides, the hands only follow. An order runs in one window,
//! uses only what it names, and lives only while the model keeps looking. It
//! stops, lets go of everything and hands back as soon as something is there
//! that it did not foresee.

use super::*;
use crate::order::{Came, Do, Order};
use std::collections::BTreeMap;

/// How long the model may look away, and the longest it may ask for.
const AWAY: f64 = 5.0;
const MOST_AWAY: f64 = 30.0;
/// The answer comes after this long, or as soon as something happens.
const LOOK: f64 = 1.0;
/// Acts without any effect for this long end an order.
const IDLE: Duration = Duration::from_millis(1_500);
/// How often the windows are looked over while an order runs.
const ROUNDS: Duration = Duration::from_millis(100);
/// How old a look at the window's controls may be when something is pressed.
const FENCE: Duration = Duration::from_millis(250);
/// A picture for the sheet every so many seconds, that wide at most.
const FILM: f64 = 0.12;
const THUMB: usize = 420;

/// Told with a session's first order.
const HOW: &str = r##"play gives your hands one short order about what moves in the picture you have just seen, in its pixels. For example:
{"action":"play","order":"keep the paddle under the ball","see":{"ball":"#ff0000","paddle":[300,380,80,12]},"keys":"left right","code":"follow(paddle, ball, 'left', 'right')"}
see: what it acts on, each by its color or by its place in the picture ("name?" may be out of sight). keys, clicks:true: all it may use. region [x,y,w,h]: where.
code: JavaScript, run for every new picture. Each name is null or {x, y (its middle), left, top, w, h, vx, vy (a second)}; t: seconds so far; state: an object that stays.
Hands: hold(key) release(key) press(key, ms) click(x, y) move(x, y) moveBy(dx, dy).
Words: follow(me, it, less, more, slack) away(me, it, less, more, reach) within(value, low, high, less, more) ahead(it, seconds).
Eyes: find(color or place, {in, near, least}) findAll(...) color(x, y) changed(place) moving(place) slid(place).
For you: log(...), tell(...) calls you at once, done(why), stop(why).
It ends when a thing is gone, another screen or window comes up (sudden:true: the whole picture may change), its acts have no effect, or you have not looked for "seconds" (default 5). {"action":"play"} looks again, with "look" seconds until the answer; new code or state changes it, stop:true ends it."##;

/// Something an order tells while the model is busy elsewhere.
#[derive(Clone, Debug)]
pub struct Event {
    pub session: String,
    pub at: Instant,
    pub what: String,
    /// The order is over with this.
    pub over: bool,
}

static HEARD: std::sync::Mutex<Vec<std::sync::mpsc::Sender<Event>>> = std::sync::Mutex::new(Vec::new());

/// Everything orders tell from now on.
pub fn events() -> std::sync::mpsc::Receiver<Event> {
    let (tx, rx) = std::sync::mpsc::channel();
    HEARD.lock().unwrap_or_else(|p| p.into_inner()).push(tx);
    rx
}

fn tell(session: &str, what: &str, over: bool) {
    HEARD.lock().unwrap_or_else(|p| p.into_inner()).retain(|tx| tx.send(Event { session: session.into(), at: Instant::now(), what: what.into(), over }).is_ok());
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
    /// The size of the pictures the model has, and what one of their pixels is
    /// on the desktop.
    size: (u32, u32),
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
    /// When the window's controls were last looked over.
    fenced: Instant,
    covered: bool,
    known: HashSet<u64>,
    /// Since when acts have shown no effect.
    vain: Option<Instant>,
    /// The usual change from one picture to the next.
    stir: f64,
    sudden: bool,
    tally: BTreeMap<String, (u32, f64)>,
    frames: u32,
    eye: Laps,
    mind: Laps,
    hand: Laps,
    film: VecDeque<(f64, Picture)>,
    log: Vec<String>,
    over: Option<(bool, String)>,
    /// The end was told with another answer; what it tells was announced.
    noted: bool,
    rang: bool,
}

impl Playing {
    fn time(&self) -> f64 {
        self.began.elapsed().as_secs_f64()
    }

    fn on_desktop(&self, x: f64, y: f64) -> (i32, i32) {
        let k = |v: f64, size: u32, long: i32| (v * long as f64 / size.max(1) as f64).round() as i32;
        (self.area.x + k(x, self.size.0, self.area.w).clamp(0, self.area.w - 1), self.area.y + k(y, self.size.1, self.area.h).clamp(0, self.area.h - 1))
    }

    /// What was done since the last time it was told.
    fn done(&mut self) -> String {
        let all: Vec<String> = std::mem::take(&mut self.tally).into_iter().map(|(what, (n, held))| if held > 0.05 { format!("{what} {n}x ({held:.1} s)") } else { format!("{what} {n}x") }).collect();
        if all.is_empty() { "nothing".into() } else { all.join(", ") }
    }

    /// The pictures of the last moments as one sheet, each with its time.
    fn sheet(&self, most: usize) -> Option<Picture> {
        let n = self.film.len();
        // Up to the end, as close together as they are.
        let frames: Vec<(f64, image::RgbImage)> = self.film.iter().skip(n.saturating_sub(most)).filter_map(|(t, p)| Some((*t, image::RgbImage::from_raw(p.w, p.h, p.rgb.clone())?))).collect();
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
    !(n.name.trim().is_empty() && n.help.trim().is_empty()) && !n.away && ["button", "split button", "toggle button", "checkbox", "switch", "radio button", "combo box", "text box", "password box", "link", "menu item", "tab", "list item", "tree item", "row", "icon"].contains(&n.role.as_str())
}

/// The part of the window an order may click in, on the desktop.
fn region_of(order: &Order, area: Rect, size: (u32, u32)) -> Rect {
    let k = (area.w as f64 / size.0.max(1) as f64, area.h as f64 / size.1.max(1) as f64);
    let r = order.region();
    Rect::new(area.x + (r.x as f64 * k.0) as i32, area.y + (r.y as f64 * k.1) as i32, (r.w as f64 * k.0) as i32, (r.h as f64 * k.1) as i32)
}

/// The control an order would press or write in, if there is one: that is a
/// decision, and never the hands'.
fn in_the_way(order: &Order, there: Rect, nodes: &[Node]) -> Option<String> {
    let called = |n: &Node| format!("{} \"{}\"", n.role, cap(&squash(if n.name.trim().is_empty() { &n.help } else { &n.name }), 40));
    if let Some(n) = nodes.iter().find(|n| order.clicks() && ordinary(n) && !n.rect.meet(&there).empty()) {
        return Some(format!("{} lies in the place this order may click in. An order is only for what moves in a picture: give it a region without controls, and press such a control yourself with click", called(n)));
    }
    let n = nodes.iter().find(|n| n.focused && !order.keys().is_empty() && (ordinary(n) || n.role == "document" && !n.fixed && n.can(Can::Set)))?;
    Some(format!("the keys would go to {}: click into the game first. An order is only for what moves, not for writing or pressing controls", called(n)))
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
        let (text, picture) = self.report(run, true);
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
        self.allowed(run, &window, step)?;
        let all = self.desk.windows()?;
        let area = self.window_area(&window)?;
        // What the model means is in the pixels of the picture it has.
        let meant = self.base(&session, step)?.map(|b| b.0);
        let had = self.session(&session).shots.iter().find(|s| Some(s.number) == meant && s.frame.window.map(|w| w.0) == Some(window.id) && (s.frame.area.w, s.frame.area.h) == (area.w, area.h)).map(|s| s.picture.clone());
        let base = had.ok_or_else(|| format!("look first: an order is about what you see, in the pixels of the last picture you had seen when you wrote it, and that must be one of the whole window. screenshot {} and then give the order", window.program))?;
        let size = (base.w, base.h);
        let order = Order::new(step, &base)?;
        // Never in ordinary programs: what a control does is a decision.
        let there = region_of(&order, area, size);
        let nodes = self.desk.tree(window.id, MOST).map(|t| t.nodes).unwrap_or_default();
        if let Some(why) = in_the_way(&order, there, &nodes) {
            return Err(why);
        }
        run.window = window.id;
        run.program = window.program.clone();
        // Beside the person where the window takes that, else with their yes.
        let first = order.keys().first().map(|k| Step::Press { key: k.clone() });
        // Asked of the middle of where it plays: it has clicked nowhere yet.
        let mouse = order.clicks().then(|| there.center()).map(|(x, y)| Step::Move { x, y });
        let mut shared = word(step, "by").as_deref() == Some("shared") || get(step, &["code"]).is_some_and(|c| text_of(c).contains("moveBy"));
        for (kind, s) in [("keys", first), ("mouse", mouse)] {
            if let Some(s) = s.filter(|_| !shared) {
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
        let new = Playing {
            session,
            what: word(step, "order").unwrap_or_else(|| "play".into()),
            order,
            covered: !shared && Self::covered(&window, &all),
            area,
            size,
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
            fenced: now,
            known: all.iter().filter(|w| w.pid == window.pid).map(|w| w.id).collect(),
            vain: None,
            stir: 0.05,
            sudden: yes(step, "sudden"),
            tally: BTreeMap::new(),
            frames: 0,
            eye: Laps::default(),
            mind: Laps::default(),
            hand: Laps::default(),
            film: VecDeque::new(),
            log: Vec::new(),
            over: None,
            noted: false,
            rang: false,
            window,
        };
        // The one before ends only now: nothing is lost in between.
        self.over(false, "another order was given");
        self.playing = Some(new);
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
            tell(&p.session, why, true);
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
        if p.shared {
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

    fn does(&mut self, p: &mut Playing, what: Do) -> Result<()> {
        // A control may have come up where it clicks, or have the keyboard.
        let presses = match &what {
            Do::Click(..) => true,
            Do::Hold(key) | Do::Press(key, _) => matches!(key.as_str(), "enter" | "space" | "delete"),
            _ => false,
        };
        if presses && p.fenced.elapsed() > FENCE {
            let nodes = self.desk.tree(p.window.id, MOST)?.nodes;
            if let Some(why) = in_the_way(&p.order, region_of(&p.order, p.area, p.size), &nodes) {
                return Err(why);
            }
            p.fenced = Instant::now();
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
        match came {
            Ok(Ok(nap)) => nap,
            Ok(Err((meant, why))) => {
                self.over(meant, &why);
                ROUNDS
            }
            Err(e) => {
                self.over(false, &e);
                ROUNDS
            }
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
        let shot = shot.sized(p.size.0, p.size.1);
        let eye = began.elapsed().as_secs_f64() * 1_000.0;
        let same = p.last.as_ref() == Some(&shot);
        if same {
            if p.vain.is_some_and(|v| v.elapsed() > IDLE) {
                return Ok(Err((false, format!("its acts had no effect: nothing in the picture changed for {:.1} s", IDLE.as_secs_f64()))));
            }
            // The lines may count on time as well.
            if p.ran.is_some_and(|r| r.elapsed() < Duration::from_millis(50)) {
                let due = p.due.iter().map(|d| d.0.saturating_duration_since(Instant::now())).min().unwrap_or(ROUNDS);
                self.desk.next(due.min(Duration::from_millis(if eye > 4.0 { 1 } else { 4 })).max(Duration::from_millis(1)));
                return Ok(Ok(Duration::ZERO));
            }
        } else {
            p.vain = None;
            p.frames += 1;
            // All at once another picture: a dialog, a menu, the next level.
            if let Some(was) = &p.last {
                let (a, b) = (was.coarse(), shot.coarse());
                let part = a.iter().zip(&b).filter(|(a, b)| a.abs_diff(**b) > 20).count() as f64 / a.len().max(1) as f64;
                if !p.sudden && p.frames > 3 && part > 0.45 && part > p.stir * 4.0 + 0.15 {
                    p.last = Some(shot.clone());
                    self.keep(p, &shot, true);
                    return Ok(Err((false, "the whole picture changed at once: another screen, perhaps".into())));
                }
                p.stir = p.stir * 0.9 + part * 0.1;
            }
        }
        p.last = Some(shot.clone());
        p.ran = Some(Instant::now());
        let t = p.time();
        let Came { wants, end, saw, thought } = p.order.step(shot, t);
        let acts = !wants.is_empty();
        for w in wants {
            self.does(p, w)?;
        }
        if !same {
            p.eye.add(eye);
            p.mind.add(saw + thought);
            if acts {
                p.hand.add(began.elapsed().as_secs_f64() * 1_000.0);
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
        if p.order.has_news() && !std::mem::replace(&mut p.rang, true) {
            tell(&p.session, "the order tells something", false);
        }
        Ok(Ok(Duration::from_millis(1)))
    }

    /// Keep a picture for the sheet, with what the order takes for its things.
    fn keep(&mut self, p: &mut Playing, now: &Picture, last: bool) {
        let k = (now.w as usize).div_ceil(THUMB);
        let mut small = thumb(now, k);
        for r in p.order.places() {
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
        let mut out = String::new();
        let time = p.time();
        match &p.over {
            Some((true, why)) => out.push_str(&format!("The order \"{}\" is done after {time:.1} s: {why}. Every key is let go.\n", cap(&p.what, 80))),
            Some((false, why)) => out.push_str(&format!("The order \"{}\" ended after {time:.1} s: {why}. Every key is let go; what to do now is yours to judge.\n", cap(&p.what, 80))),
            None => out.push_str(&format!("The order \"{}\" runs, {time:.1} s so far. Look again with {{\"action\":\"play\"}} within {} s, or it lets go. New code changes it, stop:true ends it.\n", cap(&p.what, 80), p.away.as_secs_f64())),
        }
        p.rang = false;
        for (t, line) in p.order.news() {
            out.push_str(&format!("At {t:.2} s it tells: {line}\n"));
        }
        out.push_str(&format!("Seen: {}.\nDone: {}{}.\n", p.order.seen(), p.done(), if p.shared { ", with the person's mouse and keyboard" } else { "" }));
        if p.frames > 0 {
            out.push_str(&format!("Speed: {:.0} new pictures a second; from a picture to the act {}, of it taking the picture {}, looking and deciding {}.\n", p.frames as f64 / time.max(0.05), p.hand.said(), p.eye.said(), p.mind.said()));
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
                picture = p.sheet(9);
                if picture.is_some() {
                    out.push_str("The sheet shows its last moments with the times below; what it took for its things is framed. screenshot shows how it is now.\n");
                }
            } else if let Some(now) = p.last.clone() {
                let now = self.give(&session, now, p.area, Some(&p.window.clone()));
                out.push_str(&format!("Picture {} is how it was at the end of this answer ({}x{}): x and y are its pixels.\n", self.session(&session).count, now.w, now.h));
                picture = Some(now);
            }
        }
        if p.over.is_none() {
            self.playing = Some(p);
        }
        (out, picture)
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
    pub(super) fn playing_on(&self) -> bool {
        self.playing.as_ref().is_some_and(|p| p.over.is_none())
    }

    /// That an order ended and why, once, for whatever is asked next.
    pub(super) fn ended(&mut self, session: &str) -> Option<String> {
        let p = self.playing.as_mut().filter(|p| p.session == session)?;
        let (_, why) = p.over.as_ref()?;
        if std::mem::replace(&mut p.noted, true) {
            return None;
        }
        Some(format!("Your order \"{}\" has ended: {why}. {{\"action\":\"play\"}} tells what it did.\n", cap(&p.what, 80)))
    }

    /// Let go of everything, whatever was going on.
    pub fn drop_all(&mut self) {
        self.over(false, "Meccha ended or something went wrong inside");
        self.desk.release();
    }

    /// The agent of this session no longer follows its order.
    pub fn let_go(&mut self, session: &str, why: &str) {
        if self.playing_on() && self.playing.as_ref().is_some_and(|p| p.session == session) {
            self.over(false, why);
        }
    }
}
