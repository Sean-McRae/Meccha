//! What an order says, and what it sees and wants in one picture. An order is
//! the model's own: a few lines it wrote about what it has just seen, run for
//! every new picture. They see only the named things and the pixels of one
//! place, and may use only the keys and clicks the order names. Everything
//! that has to be quick is here in Rust and told to them as words.
//!
//! All places are in the pixels of the picture the model has.

use crate::eyes::{self, Found, Range};
use crate::{Picture, Rect, Result};
use meccha_watch::moments::{Side, What};
use rquickjs::{CatchResultExt, Context, Function, Runtime};
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// What the lines may take for one picture before they are stopped.
const LONGEST: Duration = Duration::from_millis(60);
const MEMORY: usize = 64 << 20;
/// How long a named thing may be out of sight.
pub const GONE: f64 = 0.35;

/// What the hands are to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Do {
    Hold(String),
    Let(String),
    /// For so many milliseconds.
    Press(String, u64),
    Click(f64, f64),
    Move(f64, f64),
    /// Turn a view: the mouse itself, not to a place.
    MoveBy(f64, f64),
}

/// Something that was heard since the picture before.
#[derive(Clone, Debug)]
pub struct Sound {
    pub what: What,
    /// Where it was then.
    pub side: Side,
    pub at: Instant,
}

impl Sound {
    /// As `listen` names it.
    fn called(&self) -> &'static str {
        match self.what {
            What::Starts { .. } => "start",
            What::Stops { .. } => "stop",
            What::Tone { .. } => "beep",
            What::Louder { .. } => "louder",
            What::Quieter { .. } => "quieter",
            What::Again { .. } => "again",
            What::Moves { .. } => side(self.side),
        }
    }

    /// Whether it is what `listen` tells of by this word.
    fn is(&self, want: &str) -> bool {
        match want {
            "" | "sound" | "anything" => true,
            "tone" => self.called() == "beep",
            "left" | "right" => side(self.side) == want && matches!(self.what, What::Starts { .. } | What::Moves { .. }),
            _ => self.called() == want,
        }
    }
}

fn side(s: Side) -> &'static str {
    match s {
        Side::Left => "left",
        Side::Middle => "middle",
        Side::Right => "right",
    }
}

/// How a thing is known.
#[derive(Clone, Debug)]
enum Look {
    Color(Range),
    /// What people call by a word for a color.
    Word(fn(&[u8]) -> bool),
    /// Cut out of the picture the model had.
    Piece(Picture),
}

struct Named {
    name: String,
    look: Look,
    /// Its absence ends the order, once it was there.
    must: bool,
    /// All of its kind, not one.
    many: bool,
    all: Vec<Item>,
    count: Count,
    at: Option<Found>,
    seen: Option<f64>,
    /// The color it was found in, to name it by.
    color: Option<[u8; 3]>,
    track: Track,
    size: Size,
    /// How many of its kind have had a number.
    ids: u32,
}

/// When and where its middle was.
type Track = VecDeque<(f64, f64, f64)>;
/// Its speed is that of the last moments.
const LATELY: f64 = 0.1;
const AWHILE: f64 = 0.3;

/// One of a kind of which there are several.
struct Item {
    id: u32,
    at: Found,
    seen: f64,
    track: Track,
    size: Size,
    /// Another of its kind took it in: the two are one shape now.
    told: bool,
    /// Where it was first and how large, and whether it has moved since.
    from: (f64, f64, f64),
    moved: bool,
    /// How many times in a row it went further from there, and when last: a
    /// line of text that jumps when a number changes comes from nowhere.
    steps: u32,
    stepped: f64,
    /// Its lines asked whether to act on it: how long it had left when they
    /// were told to, or by the last time they were not, and which it was.
    due: Option<(f64, bool)>,
}

/// What became of the things of one kind that moved.
#[derive(Clone, Debug, Default)]
struct Count {
    came: u32,
    /// Gone where the thing of this name was.
    met: BTreeMap<String, u32>,
    /// Gone anywhere else, and where the last of them was.
    lost: u32,
    last: (i32, i32),
    /// Those the lines waited for: gone without a time to act, where the last
    /// was and how long it still had; and those it was too late for.
    passed: (u32, (i32, i32), f64),
    late: u32,
}

fn speed_of(track: &Track) -> (f64, f64) {
    let lately = track.back().and_then(|b| track.iter().rev().find(|e| b.0 - e.0 > LATELY)).or(track.front());
    match (lately, track.back()) {
        (Some(a), Some(b)) if b.0 - a.0 > 0.015 => ((b.1 - a.1) / (b.0 - a.0), (b.2 - a.2) / (b.0 - a.0)),
        _ => (0.0, 0.0),
    }
}

/// How large a thing was lately, as far as that was to be seen: one that
/// touches another or comes out from behind it changes its size as well, and
/// comes no nearer.
#[derive(Default)]
struct Size {
    /// When, and how wide and high.
    was: VecDeque<(f64, i32, i32)>,
    last: Option<(f64, i32, i32)>,
    /// When it was another size all at once.
    jumped: Option<f64>,
    /// Two of a kind are one shape.
    joined: bool,
    /// How many of its pixels fit, and how it looked before each change that
    /// came all at once.
    n: usize,
    known: Vec<(i32, i32, usize)>,
    /// Since when it is as it never was before.
    strange: Option<f64>,
    /// One of its sides ends at another thing, or where the order's place does.
    cut: bool,
    grew: bool,
}

/// Over these times it is looked at how a size changes, the longest first.
const SPANS: [f64; 4] = [0.6, 0.4, 0.25, 0.15];

/// Whether two sizes are those of one thing in one pose.
fn like(a: (i32, i32, usize), b: (i32, i32, usize)) -> bool {
    let near = |a: f64, b: f64, by: f64, least: f64| (a - b).abs() <= (a.max(b) * by).max(least);
    near(a.0 as f64, b.0 as f64, 0.08, 2.0) && near(a.1 as f64, b.1 as f64, 0.08, 2.0) && near(a.2 as f64, b.2 as f64, 0.15, 4.0)
}

impl Size {
    fn see(&mut self, t: f64, f: &Found, cut: bool) {
        let (r, now) = (&f.rect, (f.rect.w, f.rect.h, f.n));
        // Growing takes time; what is another size from one picture to the
        // next is in another pose, or it is something else.
        if let Some((at, w, h)) = self.last {
            let grows = 1.0 + 3.0 * (t - at).max(0.0);
            let same = like((w, h, self.n), now) || (0.9 / grows..=1.1 * grows).contains(&(f.n as f64 / self.n.max(1) as f64));
            if !same && !cut && !self.cut {
                self.strange = (!self.known.iter().any(|k| like(*k, now))).then_some(t);
                if self.known.len() < 24 && !self.known.iter().any(|k| like(*k, (w, h, self.n))) {
                    self.known.push((w, h, self.n));
                }
            }
        }
        self.n = f.n;
        if let Some((at, w, h)) = self.last.replace((t, r.w, r.h)) {
            let room = |was: i32| 2.0 + was as f64 * (3.0 * (t - at)).max(0.1);
            if (r.w - w).abs() as f64 > room(w) || (r.h - h).abs() as f64 > room(h) {
                self.was.clear();
                self.jumped = Some(t);
                self.joined &= r.w + r.h >= w + h;
            }
        }
        self.cut = cut;
        if cut {
            self.was.clear();
        }
        if !self.hidden() {
            self.was.push_back((t, r.w, r.h));
            while self.was.len() > 2 && t - self.was[1].0 > SPANS[0] {
                self.was.pop_front();
            }
        }
        self.grew |= self.grow().is_some_and(|g| g > 0.05);
    }

    /// It was still as large then.
    fn still(&mut self, t: f64) {
        if let Some(last) = &mut self.last {
            last.0 = last.0.max(t);
        }
    }

    fn hidden(&self) -> bool {
        self.cut || self.joined
    }

    /// Two have become one shape, or two again.
    fn join(&mut self, joined: bool) {
        self.joined = joined;
        self.strange = None;
        self.was.clear();
    }

    /// The part of its size it grows by in a second; none: not known. What
    /// comes nearer at an even pace follows a law: one over its size falls
    /// evenly. What only comes out from behind another does not.
    fn grow(&self) -> Option<f64> {
        let now = self.was.back()?.0;
        for span in SPANS {
            let all: Vec<_> = self.was.iter().filter(|e| now - e.0 <= span + 0.001).collect();
            let (a, b) = (all[0], all[all.len() - 1]);
            if all.len() < 4 || now - a.0 < span * 0.8 {
                continue;
            }
            let (w, h) = (b.1 - a.1, b.2 - a.2);
            if w.abs().max(h.abs()) < 2 && span > 0.3 {
                return Some(0.0);
            }
            if w.abs().min(h.abs()) < 2 || w.signum() != h.signum() {
                continue;
            }
            let n = all.len() as f64;
            let size = |e: &(f64, i32, i32)| (e.1 + e.2) as f64 / 2.0;
            let (x, y) = (all.iter().map(|e| e.0 - now).sum::<f64>() / n, all.iter().map(|e| 1.0 / size(e)).sum::<f64>() / n);
            let (xx, xy) = all.iter().fold((0.0, 0.0), |s, e| (s.0 + (e.0 - now - x).powi(2), s.1 + (e.0 - now - x) * (1.0 / size(e) - y)));
            // One over the size now, and how much more it is a second later.
            let more = xy / xx.max(1e-9);
            let one = y - more * x;
            let off = all.iter().map(|e| (1.0 / (one + more * (e.0 - now)) - size(e)).powi(2)).sum::<f64>() / n;
            if one > 0.0 && off.sqrt() <= 0.8 {
                return Some((-more / one).clamp(-20.0, 20.0));
            }
        }
        None
    }
}

/// Whose a pixel is.
enum Whose {
    Color(Range),
    Word(fn(&[u8]) -> bool),
    Place(Option<Rect>),
}

/// Whether what was found ends on one of its sides at another named thing, or
/// at the end of the place looked at: then it is larger than it looks.
fn cut(p: &Picture, region: Rect, all: &[Whose], own: usize, f: &Found) -> bool {
    let is = |w: &Whose, x: i32, y: i32| {
        let at = (y as usize * p.w as usize + x as usize) * 3;
        match w {
            Whose::Color(c) => c.holds(&p.rgb[at..at + 3]),
            Whose::Word(is) => is(&p.rgb[at..at + 3]),
            Whose::Place(r) => r.is_some_and(|r| r.holds(x, y)),
        }
    };
    if matches!(all[own], Whose::Place(_)) {
        return false;
    }
    let other = |x: i32, y: i32| !region.holds(x, y) || !is(&all[own], x, y) && all.iter().enumerate().any(|(i, w)| i != own && is(w, x, y));
    let (l, t, r, b) = (f.rect.x, f.rect.y, f.rect.x + f.rect.w - 1, f.rect.y + f.rect.h - 1);
    // Along each side, and from there outwards.
    let sides: [(i32, &dyn Fn(i32, i32) -> (i32, i32)); 4] = [(f.rect.w, &|k, d| (l + k, t - d)), (f.rect.w, &|k, d| (l + k, b + d)), (f.rect.h, &|k, d| (l - d, t + k)), (f.rect.h, &|k, d| (r + d, t + k))];
    sides.iter().any(|(long, place)| {
        (0..*long).any(|k| {
            let (x, y) = place(k, 0);
            region.holds(x, y) && is(&all[own], x, y) && (1..=3).any(|d| (-2..=2).any(|e| { let (x, y) = place(k + e, d); other(x, y) }))
        })
    })
}

/// Its middle.
fn middle(r: &Rect) -> (f64, f64) {
    (r.x as f64 + r.w as f64 / 2.0, r.y as f64 + r.h as f64 / 2.0)
}

/// Its middle and its size.
fn spot(r: &Rect) -> (f64, f64, f64) {
    (middle(r).0, middle(r).1, (r.w + r.h) as f64 / 2.0)
}

fn on_track(track: &mut Track, t: f64, r: &Rect) {
    let (x, y) = middle(r);
    track.push_back((t, x, y));
    while track.len() > 2 && t - track[1].0 > AWHILE {
        track.pop_front();
    }
}

impl Named {
    /// A word for a color fits many, and the frame of a window has some too:
    /// a line is not what is meant by it.
    fn is_one(&self, f: &Found) -> bool {
        !matches!(self.look, Look::Word(_)) || f.rect.w.min(f.rect.h) > 2
    }

    /// Follow each of its kind from the picture before to this one. Gives
    /// back those that are gone. `cuts`: which of them end at another thing.
    fn follow(&mut self, found: Vec<Found>, cuts: &[bool], t: f64) -> Vec<Item> {
        let mut free: Vec<Option<Found>> = found.into_iter().take(100).map(Some).collect();
        // The nearest pairs first, so that two side by side stay two.
        let mut pairs: Vec<(f64, usize, usize)> = Vec::new();
        for (i, item) in self.all.iter().enumerate() {
            let ((x, y), (vx, vy), dt) = (middle(&item.at.rect), speed_of(&item.track), t - item.seen);
            let reach = 24.0 + item.at.rect.w.max(item.at.rect.h) as f64 + vx.hypot(vy) * dt * 0.5 + 900.0 * dt.min(0.05);
            for (j, f) in free.iter().enumerate() {
                let Some(f) = f else { continue };
                let (a, b) = middle(&f.rect);
                let off = (a - x - vx * dt).hypot(b - y - vy * dt);
                if off <= reach && f.n * 4 >= item.at.n && item.at.n * 4 >= f.n {
                    pairs.push((off, i, j));
                }
            }
        }
        pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (_, i, j) in pairs {
            let item = &mut self.all[i];
            if item.seen < t {
                if let Some(f) = free[j].take() {
                    let (now, from) = (spot(&f.rect), item.from);
                    let far = |r: &Rect| (spot(r).0 - from.0).hypot(spot(r).1 - from.1) + (spot(r).2 - from.2).abs();
                    let (was, is) = (far(&item.at.rect), far(&f.rect));
                    (item.at, item.seen, item.told) = (f, t, false);
                    on_track(&mut item.track, t, &f.rect);
                    item.size.see(t, &f, cuts[j]);
                    if is > was {
                        (item.steps, item.stepped) = (item.steps + 1, t);
                    } else if t - item.stepped > 0.3 {
                        (item.steps, item.from) = (0, now);
                    }
                    if !item.moved && is > 8.0 && item.steps >= 3 {
                        item.moved = true;
                        self.count.came += 1;
                    }
                }
            }
        }
        let near = |r: &Rect, (x, y): (f64, f64), by: i32| Rect::new(r.x - by, r.y - by, r.w + by * 2, r.h + by * 2).holds(x as i32, y as i32);
        // One is gone and another, there, is larger all at once: they touch.
        for i in 0..self.all.len() {
            let at = middle(&self.all[i].at.rect);
            if self.all[i].seen < t && !self.all[i].told {
                if let Some(o) = self.all.iter_mut().find(|o| o.seen == t && o.size.jumped == Some(t) && near(&o.at.rect, at, 4)) {
                    o.size.join(true);
                    self.all[i].told = true;
                }
            }
        }
        for (f, cut) in free.into_iter().zip(cuts).filter_map(|(f, cut)| Some((f?, *cut))) {
            if let Some(o) = self.all.iter_mut().find(|o| o.size.joined && near(&o.at.rect, middle(&f.rect), 6)) {
                o.size.join(false);
            }
            let (mut track, mut size) = (Track::new(), Size::default());
            on_track(&mut track, t, &f.rect);
            size.see(t, &f, cut);
            self.ids += 1;
            self.all.push(Item { id: self.ids, at: f, seen: t, track, size, told: false, from: spot(&f.rect), moved: false, steps: 0, stepped: t, due: None });
        }
        // One may flicker for a picture or two.
        let (stay, mut gone): (Vec<Item>, Vec<Item>) = std::mem::take(&mut self.all).into_iter().partition(|i| t - i.seen < FLICKER);
        self.all = stay;
        // Something drawn across one makes two of it for a while: when they are
        // one again the other half has gone nowhere. A frame around it all is
        // no such whole.
        let long = |r: &Rect| r.w.max(r.h);
        gone.retain(|g| {
            let ((x, y), (vx, vy), dt) = (middle(&g.at.rect), speed_of(&g.track), t - g.seen);
            let whole = self.all.iter_mut().find(|o| {
                let (a, b) = middle(&o.at.rect);
                let whole = long(&o.at.rect) <= long(&g.at.rect) * 2 + 12;
                g.moved && o.seen == t && whole && (x + vx * dt - a).hypot(y + vy * dt - b) < long(&o.at.rect) as f64
            });
            match whole {
                Some(o) if o.moved => self.count.came = self.count.came.saturating_sub(1),
                Some(o) => o.moved = true,
                None => return true,
            }
            false
        });
        gone
    }
}

/// So long one of several may be out of sight and still be the same.
const FLICKER: f64 = 0.1;
/// What came up less than so long ago may be a control the program has not yet
/// told of.
const SETTLED: f64 = 0.3;
/// So long after it came a thing may still be drawn bit by bit.
const DRAWN: f64 = 0.05;
/// As far as a thing may go from the picture to the click.
const AROUND: i32 = 48;
/// A picture that stays the same tells nothing new until the next one is
/// overdue: at least so long, at most so long, else twice the longest wait of
/// the last pictures.
const OVERDUE: (f64, f64) = (0.1, 0.5);
/// All that moved standing still for so long is no pause between two pictures.
const RESTS: f64 = 0.7;
/// So many new pictures in a row are something that goes on.
const GOES_ON: u32 = 5;

/// Since when a thing is as it is: it has just come, it became all at once as
/// it never was before, or neither.
enum Age {
    New,
    Strange,
    Known,
}

struct World {
    now: Picture,
    was: Picture,
    /// What the model had before its eyes when it gave the order.
    base: Picture,
    region: Rect,
    /// When the picture was drawn, or that it still stood so then.
    t: f64,
    /// When it is looked at.
    clock: f64,
    looked: bool,
    /// When the last new picture was drawn, and the last waits from one to the
    /// next.
    fresh: f64,
    waits: VecDeque<f64>,
    /// When a picture told something last: a new one, or that all still stood.
    told: f64,
    named: Vec<Named>,
    /// What its lines found by themselves in this picture, and by which look.
    given: Vec<(Look, Found)>,
    /// The pictures of the last moments, where it may click.
    before: VecDeque<(f64, Picture)>,
    keys: Vec<String>,
    clicks: bool,
    held: Vec<String>,
    wants: Vec<Do>,
    log: Vec<String>,
    news: Vec<(f64, String)>,
    end: Option<(bool, String)>,
    /// What was heard since the picture before; none: nobody listens.
    sounds: Option<Vec<Sound>>,
    /// Its lines ask for sounds.
    hears: bool,
    goes: Goes,
}

/// Whether anything goes on in the order's place, since [`Order::anew`].
#[derive(Default)]
struct Goes {
    /// How many pictures were new, and when the first and the last of them came.
    new: u32,
    first: f64,
    last: f64,
    /// Since when all of its kinds that had moved stand where they are.
    stand: Option<f64>,
}

/// Whether two pictures are the same in this place.
fn same_in(a: &Picture, b: &Picture, r: Rect) -> bool {
    let r = r.meet(&whole(a));
    let row = |p: &Picture, y: i32| {
        let from = (y as usize * p.w as usize + r.x as usize) * 3;
        from..from + r.w as usize * 3
    };
    (a.w, a.h) == (b.w, b.h) && (r.empty() || (r.y..r.y + r.h).all(|y| a.rgb[row(a, y)] == b.rgb[row(b, y)]))
}

/// An order the hands can follow.
pub struct Order {
    world: Rc<RefCell<World>>,
    context: Context,
    until: Rc<Cell<Instant>>,
    _runtime: Runtime,
}

/// What came of one picture.
#[derive(Debug, Default)]
pub struct Came {
    pub wants: Vec<Do>,
    /// It is over: whether as meant, and why.
    pub end: Option<(bool, String)>,
    /// How long looking and the lines took, in milliseconds.
    pub saw: f64,
    pub thought: f64,
}

const PRELUDE: &str = r#"
(() => {
  const native = globalThis.__desk;
  delete globalThis.__desk;
  const ask = (name, ...args) => {
    const r = JSON.parse(native(name, JSON.stringify(args)));
    if (r && r.error) throw new Error(r.error);
    return r;
  };
  const show = (v) => typeof v === "string" ? v : JSON.stringify(v);
  const spot = (x, y) => typeof x === "object" && x ? [x.x, x.y] : [x, y];
  const G = globalThis;
  G.state = {};
  G.find = (what, o = {}) => ask("find", what, o)[0] || null;
  G.findAll = (what, o = {}) => ask("find", what, o);
  G.color = (x, y) => ask("color", ...spot(x, y));
  G.changed = (place) => ask("changed", place || null);
  G.moving = (place) => ask("moving", place || null);
  G.slid = (place) => ask("slid", place || null);
  G.hold = (key) => ask("hold", key);
  G.release = (key) => ask("release", key === undefined ? null : key);
  G.press = (key, ms = 40) => ask("press", key, ms);
  G.click = (x, y) => ask("click", ...spot(x, y));
  G.move = (x, y) => ask("move", ...spot(x, y));
  G.moveBy = (x, y) => ask("moveBy", x, y);
  G.heard = (what) => ask("heard", what === undefined ? null : what);
  G.log = (...a) => ask("log", a.map(show).join(" "));
  G.console = { log: G.log };
  G.tell = (...a) => ask("tell", a.map(show).join(" "));
  G.done = (why) => ask("end", true, why === undefined ? "" : show(why));
  G.stop = (why) => ask("end", false, why === undefined ? "" : show(why));
  // Words for what hands do all the time.
  const upright = (key) => /^(up|down|w|s)$/i.test(key);
  G.ahead = (it, seconds) => it && { ...it, x: it.x + it.vx * seconds, y: it.y + it.vy * seconds };
  G.within = (value, low, high, less, more) => {
    if (value < low) { release(less); hold(more); return false; }
    if (value > high) { release(more); hold(less); return false; }
    release(less); release(more); return true;
  };
  G.follow = (me, it, less, more, slack) => {
    if (!me || !it) { release(less); release(more); return false; }
    const at = upright(less) || upright(more) ? "y" : "x";
    const s = slack === undefined ? Math.max(3, (at === "x" ? me.w : me.h) / 6) : slack;
    return within(me[at] - it[at], -s, s, less, more);
  };
  G.away = (me, it, less, more, reach) => {
    if (!me || !it) { release(less); release(more); return true; }
    const at = upright(less) || upright(more) ? "y" : "x";
    const far = reach === undefined ? (at === "x" ? me.w + it.w : me.h + it.h) : reach;
    const d = me[at] - it[at];
    if (Math.abs(d) > far) { release(less); release(more); return true; }
    if (d < 0) { release(more); hold(less); } else { release(less); hold(more); }
    return false;
  };
  // Which of several is here first. Towards `me`: by when they touch it and
  // when they have left it. Without: by how they grow. Where that is not known, by
  // how large those are that are known: then it has no time of its own.
  G.first = (all, me) => {
    // From when what is done now takes effect.
    const late = 0.03 + every / 2 + age;
    const list = [].concat(all || []).filter(Boolean);
    let best = null;
    if (me) {
      for (const it of list) {
        const [x, v, w] = Math.abs(it.vx) >= Math.abs(it.vy) ? ["x", "vx", "w"] : ["y", "vy", "h"];
        if (Math.abs(it[v]) < 15) continue;
        const d = me[x] - it[x], half = Math.sign(it[v]) * (me[w] + it[w]) / 2;
        const from = Math.max(0, (d - half) / it[v] - late), to = (d + half) / it[v] - late;
        if (to <= 0) continue;
        if (!best || from < best.in || from === best.in && it.w > best.w) best = { ...it, in: from, out: to };
      }
      return best;
    }
    const known = list.filter((i) => i.grow > 0.05).map((i) => i.w / i.grow).sort((a, b) => a - b);
    const like = known.length ? known[known.length >> 1] : 1;
    const when = (i) => i.grow > 0.05 ? 1 / i.grow : i.grow === undefined ? like / i.w : Infinity;
    for (const it of list) if (!best || when(it) < when(best) || when(it) === when(best) && it.w > best.w) best = it;
    if (!best) return null;
    const at = best.grow === undefined ? undefined : Math.max(0, when(best) - late);
    return { ...best, in: at, out: at };
  };
  // Which of several things come to where `me` is, and when: from the time
  // they touch its line until they have left it.
  let quick = 0, every = 0.03, before = null, waits = [], age = 0;
  G.gather = (me, good, bad, less, more) => {
    if (!me) { release(less); release(more); return null; }
    const up = upright(less) || upright(more);
    const [x, y, vx, vy, w, h] = up ? ["y", "x", "vy", "vx", "h", "w"] : ["x", "y", "vx", "vy", "w", "h"];
    quick = Math.max(quick, Math.min(Math.abs(me[vx]), 3000));
    const pace = quick > 60 ? quick : 300;
    const list = (v) => [].concat(v || []).filter(Boolean);
    const all = [...list(good), ...list(bad)];
    const known = all.map((i) => i[vy]).filter((v) => Math.abs(v) > 15);
    const usual = known.length ? known.reduce((a, b) => a + b) / known.length : 0;
    const coming = (v) => list(v).map((it) => {
      // One that came just now goes like the others.
      const s = it.age !== undefined && it.age < 0.05 ? usual : it[vy];
      if (Math.abs(s) < 15) return null;
      const d = me[y] - it[y], half = Math.sign(s) * (me[h] + it[h]) / 2;
      const from = (d - half) / s, to = (d + half) / s;
      return { it, from: Math.max(0, from), to, at: it[x] + it[vx] * Math.max(0, from), reach: (me[w] + it[w]) / 2 };
    }).filter((c) => c && c.to > 0).sort((a, b) => a.from - b.from);
    const wanted = coming(good), shun = coming(bad);
    // Where it is by the time a key takes effect.
    const now = me[x] + me[vx] * (0.03 + every / 2);
    const time = (a, b) => Math.abs(a - b) / pace;
    const free = (c, p) => Math.abs(p - c.at) > c.reach + 5;
    let goal = null, target = null, then = 0;
    for (const g of wanted) {
      const need = Math.max(0, Math.abs(g.at - now) - g.reach * 0.7) / pace;
      if (need > g.to) continue;
      // Something bad comes to the same place before it, and there is no time
      // to step aside and back: the next one, then.
      const b = shun.find((b) => b.from < g.to && !free(b, g.at));
      if (b && b.to > g.from && Math.abs(g.at - b.at) < b.reach * 0.6) continue;
      goal = g.at; target = g.it; then = g.to; break;
    }
    if (goal === null) goal = now;
    for (const b of shun) {
      const inside = !free(b, now), across = (now - b.at) * (goal - b.at) < 0;
      if (free(b, goal) && !inside && !across) continue;
      const leave = b.reach + 6 + pace * every, side = goal >= b.at ? 1 : -1;
      // Through before it is there, or wait on this side until it is past.
      const beyond = b.at + side * leave;
      // What is wanted is there first, and there is time to leave after it.
      if (target && !across && then + time(goal, beyond) + 0.08 < b.from) continue;
      if (time(now, beyond) + 0.08 < b.from) {
        if (free(b, goal) || b.from > 1.2) continue;
        goal = beyond; break;
      }
      const here = now >= b.at ? 1 : -1;
      goal = b.at + here * leave; break;
    }
    const slack = Math.max(3, me[w] / 16, pace * every / 2);
    within(now, goal - slack, goal + slack, less, more);
    return target;
  };
  G.__kept = () => JSON.stringify(G.state);
  // Whether to act now so as to act `lead` seconds before it is there: at the
  // next picture it would be too late, and that may take as long as the last
  // ones did. One of them that took very long says nothing of the next.
  G.due = (it, lead) => {
    if (!it || it.in === undefined) return false;
    const now = it.in - Math.max([...waits].sort((a, b) => b - a)[1] || 0, every) < (lead === undefined ? 0.15 : lead);
    if (it.id !== undefined) ask("due", it.name, it.id, it.in, now);
    return now;
  };
  G.__make = (names, code) => { const f = new Function("t", ...names, code); G.__step = (t, things, fresh, old) => { age = old; if (fresh) { if (before !== null) { const w = t - before; every = every * 0.8 + Math.min(0.25, Math.max(0.005, w)) * 0.2; if (w < 0.6) waits = [...waits, Math.min(0.25, w)].slice(-8); } before = t; } f(t, ...JSON.parse(things)); }; };
  G.__set = (o) => { Object.assign(G.state, JSON.parse(o)); };
})();
"#;

fn whole(p: &Picture) -> Rect {
    Rect::new(0, 0, p.w as i32, p.h as i32)
}

/// `[x, y, w, h]`.
pub fn place(v: &Value) -> Option<Rect> {
    let one = |v: &Value| v.as_f64().or_else(|| v.as_str()?.trim().parse().ok());
    let n: Vec<f64> = match v {
        Value::Object(o) => [["x", "x"], ["y", "y"], ["w", "width"], ["h", "height"]].iter().filter_map(|k| one(o.get(k[0]).or_else(|| o.get(k[1]))?)).collect(),
        _ => v.as_array()?.iter().filter_map(one).collect(),
    };
    (n.len() == 4 && n[2] >= 1.0 && n[3] >= 1.0).then(|| Rect::new(n[0].round() as i32, n[1].round() as i32, n[2].round() as i32, n[3].round() as i32))
}

/// A name the lines can use, and no word they already have.
fn is_name(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !s.starts_with(|c: char| c.is_ascii_digit()) && !["t", "state", "find", "color", "hold", "press", "click", "move", "stop", "done", "log", "tell", "follow", "away", "within", "ahead", "gather", "first", "due", "heard"].contains(&s)
}

fn look(v: &Value, base: &Picture, near: u8) -> Result<Look> {
    if let Some(r) = place(v) {
        let part = base.cut(r);
        if part.w < 3 || part.h < 3 {
            return Err(format!("{v} is not in the picture"));
        }
        return Ok(Look::Piece(part));
    }
    let text = v.as_str().unwrap_or("");
    if let Some(word) = eyes::named(text) {
        return Ok(Look::Word(word));
    }
    let c = eyes::color(text).ok_or_else(|| format!("{v} is no color like \"orange\" or \"#ff8000\" and no place [x,y,w,h] in the picture"))?;
    Ok(Look::Color(Range::near(c, near)))
}

/// Where such a thing is, the likeliest first.
fn search(p: &Picture, look: &Look, area: Rect, least: usize, gap: i32) -> Vec<Found> {
    match look {
        Look::Color(c) => eyes::find(p, *c, area, gap, least),
        Look::Word(is) => eyes::find_by(p, *is, area, gap, least),
        Look::Piece(t) => eyes::alike(p, t, area, 0.9).into_iter().map(|(rect, _)| Found { rect, n: rect.area() as usize }).collect(),
    }
}

/// The color in the middle of what was found by its color.
fn middle_color(p: &Picture, look: &Look, f: &Found) -> Option<[u8; 3]> {
    let (x, y) = f.rect.center();
    let fits = |c: &[u8]| match look {
        Look::Color(r) => r.holds(c),
        Look::Word(is) => is(c),
        Look::Piece(_) => false,
    };
    let at = (y as usize * p.w as usize + x as usize) * 3;
    p.rgb.get(at..at + 3).filter(|c| fits(c)).map(|c| [c[0], c[1], c[2]])
}

fn tenth(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

/// One that is followed. How it grows is left out where that is not known.
fn followed(name: &str, f: &Found, track: &Track, size: &Size) -> Value {
    let mut v = thing(f, speed_of(track));
    v["name"] = json!(name);
    if let Some(grow) = size.grow() {
        v["grow"] = json!((grow * 1_000.0).round() / 1_000.0);
    }
    v
}

fn thing(f: &Found, speed: (f64, f64)) -> Value {
    let r = f.rect;
    json!({"x": r.x as f64 + r.w as f64 / 2.0, "y": r.y as f64 + r.h as f64 / 2.0, "left": r.x, "top": r.y, "w": r.w, "h": r.h, "n": f.n, "vx": tenth(speed.0), "vy": tenth(speed.1)})
}

impl World {
    /// Whether it became, a moment ago and all at once, as it never was before.
    fn strange(&self, s: &Size) -> bool {
        !s.joined && s.strange.is_some_and(|at| self.clock - at < SETTLED)
    }

    /// The thing at a place in this picture, of those it named or found: its
    /// look, how it is, since when, and its name.
    fn aimed(&self, x: f64, y: f64) -> Option<(&Look, Found, Age, &str)> {
        let here = |f: &Found| Rect::new(f.rect.x - 1, f.rect.y - 1, f.rect.w + 2, f.rect.h + 2).holds(x as i32, y as i32);
        let mut all: Vec<(&Look, Found, Age, &str)> = Vec::new();
        let age = |track: &Track, size: &Size| match track.front() {
            Some(first) if self.clock - first.0 < DRAWN => Age::New,
            _ if self.strange(size) => Age::Strange,
            _ => Age::Known,
        };
        for n in &self.named {
            let name = n.name.as_str();
            if n.many {
                all.extend(n.all.iter().filter(|i| i.seen == self.t).map(|i| (&n.look, i.at, age(&i.track, &i.size), name)));
            } else if let Some(at) = n.at {
                all.push((&n.look, at, age(&n.track, &n.size), name));
            }
        }
        all.extend(self.given.iter().map(|(look, f)| (look, *f, Age::Known, "what it found")));
        all.into_iter().filter(|a| here(&a.1)).min_by_key(|a| a.1.rect.area())
    }

    /// Find every named thing in a new picture: near where it was, else
    /// anywhere.
    fn see(&mut self) {
        let mut gone: Vec<(usize, Item)> = Vec::new();
        let whose: Vec<Whose> = self
            .named
            .iter()
            .map(|n| match &n.look {
                Look::Color(c) => Whose::Color(*c),
                Look::Word(is) => Whose::Word(*is),
                Look::Piece(_) => Whose::Place(n.at.map(|f| f.rect)),
            })
            .collect();
        let place = self.region.meet(&whole(&self.now));
        for (i, n) in self.named.iter_mut().enumerate() {
            if n.many {
                let found = search(&self.now, &n.look, self.region, 12, 2);
                if !found.is_empty() {
                    n.seen = Some(self.t);
                }
                let cuts: Vec<bool> = found.iter().take(100).map(|f| cut(&self.now, place, &whose, i, f)).collect();
                gone.extend(n.follow(found, &cuts, self.t).into_iter().map(|g| (i, g)));
                // Of one that moves: letters and edges have such colors too.
                if n.color.is_none() {
                    n.color = n.all.iter().find(|i| i.moved && i.seen == self.t).and_then(|i| middle_color(&self.now, &n.look, &i.at));
                }
                continue;
            }
            let near = n.at.as_ref().and_then(|f| {
                let (dx, dy) = ((f.rect.w * 2).max(48), (f.rect.h * 2).max(48));
                let area = Rect::new(f.rect.x - dx, f.rect.y - dy, f.rect.w + dx * 2, f.rect.h + dy * 2).meet(&self.region);
                let mut all = search(&self.now, &n.look, area, 6, 2);
                all.retain(|o| o.n * 10 >= f.n * 4 && n.is_one(o));
                let (x, y) = f.rect.center();
                all.into_iter().min_by_key(|o| {
                    let c = o.rect.center();
                    (c.0 - x).pow(2) + (c.1 - y).pow(2)
                })
            });
            n.at = near.or_else(|| search(&self.now, &n.look, self.region, 6, 2).into_iter().find(|f| n.is_one(f)));
            if let Some(f) = &n.at {
                let at = (self.t, f.rect.x as f64 + f.rect.w as f64 / 2.0, f.rect.y as f64 + f.rect.h as f64 / 2.0);
                // A jump is another one, not a quick one.
                if n.track.back().is_some_and(|b| (b.1 - at.1).abs().max((b.2 - at.2).abs()) > 0.4 * self.region.w.max(self.region.h) as f64) {
                    (n.track, n.size) = Default::default();
                }
                on_track(&mut n.track, self.t, &f.rect);
                n.size.see(self.t, f, cut(&self.now, place, &whose, i, f));
                n.seen = Some(self.t);
                n.color = n.color.or_else(|| middle_color(&self.now, &n.look, f));
            } else {
                (n.track, n.size) = Default::default();
            }
        }
        // Gone where one of the others is, or anywhere else: what that means
        // is the model's to say.
        for (i, g) in gone {
            let (vx, vy) = speed_of(&g.track);
            // As far as it came while it was not seen.
            let dt = (self.t - g.seen).min(0.06);
            let r = g.at.rect;
            let went = r.join(&Rect::new(r.x + (vx * dt) as i32, r.y + (vy * dt) as i32, r.w, r.h));
            // One that was already past it did not end there, even if that has
            // come after it since.
            let (x, y) = middle(&r);
            let past = |o: &Rect| {
                let (a, b) = middle(o);
                if vy.abs() >= vx.abs() { (y - b) * vy.signum() > o.h as f64 / 2.0 } else { (x - a) * vx.signum() > o.w as f64 / 2.0 }
            };
            let at = |o: &Rect| !Rect::new(o.x - 2, o.y - 2, o.w + 4, o.h + 4).meet(&went).empty() && !past(o);
            let with = self.named.iter().filter(|n| !n.many).find(|n| n.at.is_some_and(|f| at(&f.rect))).map(|n| n.name.clone());
            let count = &mut self.named[i].count;
            match with.filter(|_| g.moved) {
                Some(name) => *count.met.entry(name).or_default() += 1,
                None if g.moved => (count.lost, count.last) = (count.lost + 1, r.center()),
                None => {}
            }
            match g.due.filter(|_| g.moved) {
                // One that was still far off went for another reason.
                Some((left, false)) if left < 0.5 => count.passed = (count.passed.0 + 1, r.center(), left),
                Some((left, true)) if left <= 0.0 => count.late += 1,
                _ => {}
            }
        }
    }

    fn may(&self, key: &Value) -> Result<String> {
        let name = key.as_str().unwrap_or("");
        let k = crate::keys::key(name)?;
        if self.keys.contains(&k) { Ok(k) } else { Err(format!("this order may use {}, not {name}: name it in \"keys\"", if self.keys.is_empty() { "no keys".into() } else { self.keys.join(", ") })) }
    }

    fn answer(&mut self, name: &str, a: &[Value]) -> Result<Value> {
        let nil = Value::Null;
        let arg = |i: usize| a.get(i).unwrap_or(&nil);
        let num = |i: usize| arg(i).as_f64().filter(|n| n.is_finite()).ok_or_else(|| format!("{name} needs numbers, or a thing that was found"));
        let area = |v: &Value| place(v).map_or(self.region, |r| r.meet(&self.region));
        Ok(match name {
            "find" => {
                let o = arg(1);
                let n = |k: &str, or: f64| o.get(k).and_then(Value::as_f64).unwrap_or(or);
                let l = look(arg(0), &self.base, n("near", 28.0).clamp(0.0, 255.0) as u8)?;
                let all = search(&self.now, &l, area(o.get("in").unwrap_or(&nil)), n("least", 6.0) as usize, n("gap", 2.0) as i32);
                self.given.extend(all.iter().take(200).map(|f| (l.clone(), *f)));
                Value::Array(all.iter().take(200).map(|f| thing(f, (0.0, 0.0))).collect())
            }
            "color" => {
                let (x, y) = (num(0)? as i32, num(1)? as i32);
                if !whole(&self.now).holds(x, y) {
                    return Ok(nil);
                }
                let at = (y as usize * self.now.w as usize + x as usize) * 3;
                json!(format!("#{:02x}{:02x}{:02x}", self.now.rgb[at], self.now.rgb[at + 1], self.now.rgb[at + 2]))
            }
            "changed" => json!(eyes::changed(&self.was, &self.now, area(arg(0)))),
            "moving" => {
                let all = eyes::moving(&self.was, &self.now, area(arg(0)), 6, 12);
                self.given.extend(all.iter().take(50).map(|f| (Look::Piece(self.now.cut(f.rect)), *f)));
                Value::Array(all.iter().take(50).map(|f| thing(f, (0.0, 0.0))).collect())
            }
            "slid" => {
                let (x, y) = eyes::shift(&self.was, &self.now, area(arg(0)));
                json!({"x": x, "y": y})
            }
            "hold" => {
                let k = self.may(arg(0))?;
                if !self.held.contains(&k) {
                    self.held.push(k.clone());
                    self.wants.push(Do::Hold(k));
                }
                nil
            }
            "release" => {
                let keys = if arg(0).is_null() { self.held.clone() } else { vec![self.may(arg(0))?] };
                for k in keys {
                    if self.held.contains(&k) {
                        self.held.retain(|h| *h != k);
                        self.wants.push(Do::Let(k));
                    }
                }
                nil
            }
            "press" => {
                let k = self.may(arg(0))?;
                self.wants.push(Do::Press(k, num(1)?.clamp(5.0, 2_000.0) as u64));
                nil
            }
            "click" | "move" => {
                let (x, y) = (num(0)?, num(1)?);
                if !self.clicks {
                    return Err("this order may not use the mouse: give it \"clicks\":true".into());
                }
                if !self.region.holds(x as i32, y as i32) {
                    return Err(format!("{x:.0}, {y:.0} is outside the place this order is for"));
                }
                self.wants.push(if name == "click" { Do::Click(x, y) } else { Do::Move(x, y) });
                nil
            }
            "moveBy" => {
                if !self.clicks {
                    return Err("this order may not use the mouse: give it \"clicks\":true".into());
                }
                self.wants.push(Do::MoveBy(num(0)?, num(1)?));
                nil
            }
            "heard" => {
                let Some(sounds) = &self.sounds else {
                    return Err("nothing is listened to: send listen with \"on\":true and the program first, then heard(\"beep\") tells of it".into());
                };
                let want = arg(0).as_str().unwrap_or("").trim().trim_end_matches('s').to_lowercase();
                self.hears = true;
                match sounds.iter().find(|s| s.is(&want)) {
                    Some(s) => {
                        let hz = if let What::Tone { hz } = &s.what { hz.first() } else { None };
                        json!({"what": s.called(), "side": side(s.side), "hz": hz, "ago": s.at.elapsed().as_secs_f64()})
                    }
                    None => nil,
                }
            }
            "due" => {
                let (id, left, now) = (num(1)? as u32, num(2)?, arg(3) == &json!(true));
                if let Some(i) = self.named.iter_mut().find(|n| arg(0) == &json!(n.name)).and_then(|n| n.all.iter_mut().find(|i| i.id == id)) {
                    if i.due.is_none_or(|d| !d.1) {
                        i.due = Some((left, now));
                    }
                }
                nil
            }
            "log" | "tell" => {
                let line = crate::view::cap(arg(0).as_str().unwrap_or(""), 300);
                if name == "tell" {
                    self.news.push((self.clock, line));
                } else {
                    self.log.push(format!("{:.2} s  {line}", self.clock));
                    if self.log.len() > 400 {
                        self.log.remove(0);
                    }
                }
                nil
            }
            "end" => {
                self.end.get_or_insert((arg(0) == &json!(true), arg(1).as_str().unwrap_or("").to_string()));
                nil
            }
            other => return Err(format!("there is no {other}")),
        })
    }
}

impl Order {
    /// Read an order given on what the model saw in `base`, for the place of
    /// it where the window is.
    pub fn new(v: &Value, base: &Picture, window: Rect) -> Result<Order> {
        let code = v.get("code").and_then(Value::as_str).filter(|c| !c.trim().is_empty()).ok_or("an order needs code: a few lines that run for every new picture, for example follow(paddle, ball, \"left\", \"right\")")?;
        // What is only heard has nothing to be named by.
        let none = serde_json::Map::new();
        let things = v.get("see").and_then(Value::as_object).filter(|o| !o.is_empty()).or_else(|| code.contains("heard(").then_some(&none)).ok_or("an order names what it acts on: \"see\":{\"ball\":\"red\",\"paddle\":[300,380,80,12]}, each by its color or by its place in the picture you have. \"name?\" may be missing at times, \"name*\" is a list of all of that kind")?;
        let mut named = Vec::new();
        for (name, how) in things {
            let bare = name.trim_end_matches(['?', '*']);
            if !is_name(bare) {
                return Err(format!("\"{name}\" cannot be a name here: use one plain word that is not used already"));
            }
            named.push(Named { name: bare.into(), look: look(how, base, 28)?, must: bare == name, many: name.ends_with('*'), all: Vec::new(), count: Count::default(), at: None, seen: None, color: None, track: VecDeque::new(), size: Size::default(), ids: 0 });
        }
        let keys = match v.get("keys") {
            Some(Value::Array(a)) => a.iter().map(|k| crate::keys::key(k.as_str().unwrap_or(""))).collect::<Result<Vec<_>>>()?,
            Some(Value::String(s)) => s.split([' ', ',']).filter(|k| !k.is_empty()).map(crate::keys::key).collect::<Result<Vec<_>>>()?,
            _ => Vec::new(),
        };
        let clicks = v.get("clicks").is_some_and(|c| c == &json!(true));
        if keys.is_empty() && !clicks {
            return Err("an order names what it may use: \"keys\":[\"left\",\"right\"], or \"clicks\":true, or both".into());
        }
        let region = match v.get("region").filter(|r| !r.is_null()) {
            Some(r) => place(r).map(|r| r.meet(&window)).filter(|r| !r.empty()).ok_or("region is [x,y,w,h] in the picture you have")?,
            None => window,
        };
        let names: Vec<String> = named.iter().map(|n| n.name.clone()).collect();
        let world = Rc::new(RefCell::new(World {
            now: base.clone(),
            was: base.clone(),
            base: base.clone(),
            region,
            t: -1.0,
            clock: 0.0,
            looked: false,
            fresh: -1.0,
            waits: VecDeque::new(),
            told: 0.0,
            named,
            given: Vec::new(),
            before: VecDeque::new(),
            keys,
            clicks,
            held: Vec::new(),
            wants: Vec::new(),
            log: Vec::new(),
            news: Vec::new(),
            end: None,
            sounds: None,
            hears: false,
            goes: Goes::default(),
        }));
        let bad = |e: rquickjs::Error| format!("could not start the order: {e}");
        let runtime = Runtime::new().map_err(bad)?;
        runtime.set_memory_limit(MEMORY);
        let until = Rc::new(Cell::new(Instant::now() + Duration::from_secs(2)));
        let end = until.clone();
        runtime.set_interrupt_handler(Some(Box::new(move || Instant::now() > end.get())));
        let context = Context::full(&runtime).map_err(bad)?;
        let eyes = world.clone();
        context.with(|ctx| -> Result<()> {
            let native = Function::new(ctx.clone(), move |name: String, args: String| -> String {
                let args: Vec<Value> = serde_json::from_str(&args).unwrap_or_default();
                let out = eyes.borrow_mut().answer(&name, &args).unwrap_or_else(|e| json!({"error": e}));
                out.to_string()
            })
            .map_err(|e| e.to_string())?;
            ctx.globals().set("__desk", native).map_err(|e| e.to_string())?;
            ctx.eval::<(), _>(PRELUDE).catch(&ctx).map_err(|e| e.to_string())?;
            let make: Function = ctx.globals().get("__make").map_err(|e| e.to_string())?;
            make.call::<_, ()>((names, code.to_string())).catch(&ctx).map_err(|e| format!("the code cannot be read: {}", said(&e.to_string())))
        })?;
        let order = Order { world, context, until, _runtime: runtime };
        if let Some(state) = v.get("state") {
            order.set(state)?;
        }
        Ok(order)
    }

    /// Change what the lines keep in `state`, while they run.
    pub fn set(&self, values: &Value) -> Result<()> {
        if !values.is_object() {
            return Err("state is an object of values, for example {\"speed\":3}".into());
        }
        self.context.with(|ctx| {
            let set: Function = ctx.globals().get("__set").map_err(|e| e.to_string())?;
            set.call::<_, ()>((values.to_string(),)).catch(&ctx).map_err(|e| e.to_string())
        })
    }

    /// Take over from the order before, while it runs: the keys in `held` are
    /// down already, and what the lines kept stays. If both speak of the `same`
    /// pixels, what has the same name goes on as it was, with its count.
    pub fn takes_over(&self, old: &Order, held: &[String], same: bool) -> Result<()> {
        let kept = old.context.with(|ctx| -> Result<String> {
            let kept: Function = ctx.globals().get("__kept").map_err(|e| e.to_string())?;
            kept.call::<_, String>(()).catch(&ctx).map_err(|e| e.to_string())
        });
        if let Some(kept) = kept.ok().and_then(|k| serde_json::from_str::<Value>(&k).ok()).filter(Value::is_object) {
            self.set(&kept)?;
        }
        let (mut new, mut old) = (self.world.borrow_mut(), old.world.borrow_mut());
        new.held = held.to_vec();
        // The same picture may be the first it looks at.
        (new.t, new.fresh, new.waits) = (old.t, old.fresh, std::mem::take(&mut old.waits));
        if same {
            new.before = std::mem::take(&mut old.before);
        }
        for n in new.named.iter_mut().filter(|_| same) {
            if let Some(o) = old.named.iter_mut().find(|o| o.name == n.name && o.many == n.many) {
                (n.all, n.count, n.track) = (std::mem::take(&mut o.all), std::mem::take(&mut o.count), std::mem::take(&mut o.track));
                (n.at, n.seen, n.color, n.ids, n.size) = (o.at, o.seen, o.color, o.ids, std::mem::take(&mut o.size));
            }
        }
        Ok(())
    }

    /// It still waits for something to come up that it needs, or for all of it.
    pub fn awaits(&self) -> bool {
        let w = self.world.borrow();
        w.named.iter().any(|n| n.must && n.seen.is_none()) || !w.named.is_empty() && w.named.iter().all(|n| n.seen.is_none())
    }

    /// What it does answers sounds: nothing in the picture has to change.
    pub fn by_ear(&self) -> bool {
        self.world.borrow().hears
    }

    /// What was heard since the last picture; none: nobody listens.
    pub fn hears(&self, sounds: Option<Vec<Sound>>) {
        self.world.borrow_mut().sounds = sounds;
    }

    /// Look at a new picture, `t` seconds after the beginning, and say what to
    /// do now.
    pub fn step(&self, picture: Picture, t: f64) -> Came {
        self.look(picture, t, t)
    }

    /// The same for one that was `drawn` some time before `now`. Where things
    /// are and how quick is judged by when they were drawn: how long a picture
    /// is on its way changes from one to the next. One that is looked at again
    /// tells nothing new, or what goes on would seem slow between two pictures.
    pub fn look(&self, picture: Picture, drawn: f64, now: f64) -> Came {
        let mut came = Came::default();
        let began = Instant::now();
        let (things, new, age) = {
            let mut w = self.world.borrow_mut();
            let new = !same_in(&picture, &w.now, w.region);
            let longest = w.waits.iter().copied().fold(0.0, f64::max);
            let again = !new && w.looked && now - w.told < (longest * 2.0).clamp(OVERDUE.0, OVERDUE.1);
            let t = if again {
                w.t
            } else if new || !w.looked {
                // Time goes on, also where two are told of at once.
                drawn.max(w.t + 0.001)
            } else {
                // It still stood so, as long before now as a picture takes.
                now - (w.told - w.t)
            };
            if new || !w.looked {
                let wait = t - w.fresh;
                if w.looked && wait < 0.6 {
                    w.waits.push_back(wait);
                    if w.waits.len() > 8 {
                        w.waits.pop_front();
                    }
                }
                w.fresh = t;
            }
            if !again {
                w.told = now;
            }
            (w.looked, w.t, w.clock) = (true, t, now);
            w.was = std::mem::replace(&mut w.now, picture);
            if new {
                // What changed once, long before, was not the beginning of it.
                if w.goes.new == 0 || t - w.goes.last >= RESTS {
                    (w.goes.new, w.goes.first) = (0, t);
                }
                w.goes.new += 1;
                w.goes.last = t;
            }
            w.given.clear();
            if w.clicks {
                if w.before.back().is_none_or(|b| now - b.0 >= 0.04) {
                    let seen = w.now.clone();
                    w.before.push_back((now, seen));
                }
                while w.before.len() > 1 && now - w.before[1].0 >= SETTLED {
                    w.before.pop_front();
                }
            }
            if again {
                // What is another size next time became so since this look.
                let (t, at) = (w.t, now - (w.told - w.t));
                for n in w.named.iter_mut() {
                    if n.at.is_some() {
                        n.size.still(at);
                    }
                    n.all.iter_mut().filter(|i| i.seen == t).for_each(|i| i.size.still(at));
                }
            } else {
                w.see();
            }
            let there: Vec<bool> = w.named.iter().flat_map(|n| n.all.iter()).filter(|i| i.moved && i.seen == t).map(|i| speed_of(&i.track)).map(|(x, y)| x.hypot(y) < 15.0).collect();
            w.goes.stand = (!there.is_empty() && there.iter().all(|s| *s)).then(|| w.goes.stand.unwrap_or(t));
            // By the clock: it stays gone while the picture stays the same.
            let gone = w.named.iter().find(|n| n.must && !n.many && n.at.is_none() && n.seen.is_some_and(|s| now - s > GONE)).map(|n| format!("{} is not to be seen since {:.1} s", n.name, n.seen.unwrap_or(0.0)));
            if let Some(gone) = gone {
                came.end = Some((false, gone));
                return came;
            }
            // The lines speak of what they name: before that has come up they
            // have nothing to go by. "name?" and lists may be empty.
            if w.named.iter().any(|n| n.must && n.seen.is_none()) {
                came.saw = began.elapsed().as_secs_f64() * 1_000.0;
                return came;
            }
            let one = |n: &Named| n.at.as_ref().map_or(Value::Null, |f| followed(&n.name, f, &n.track, &n.size));
            let each = |n: &Named, i: &Item| {
                let mut v = followed(&n.name, &i.at, &i.track, &i.size);
                v["id"] = json!(i.id);
                v["age"] = json!(i.track.front().zip(i.track.back()).map_or(0.0, |(a, b)| b.0 - a.0));
                v
            };
            (Value::Array(w.named.iter().map(|n| if n.many { n.all.iter().filter(|i| i.seen == t).map(|i| each(n, i)).collect() } else { one(n) }).collect()).to_string(), new, (now - t).max(0.0))
        };
        came.saw = began.elapsed().as_secs_f64() * 1_000.0;
        let began = Instant::now();
        self.until.set(began + LONGEST);
        let ran = self.context.with(|ctx| -> Result<()> {
            let step: Function = ctx.globals().get("__step").map_err(|e| e.to_string())?;
            step.call::<_, ()>((now, things, new, age)).catch(&ctx).map_err(|e| e.to_string())
        });
        came.thought = began.elapsed().as_secs_f64() * 1_000.0;
        let mut w = self.world.borrow_mut();
        came.wants = std::mem::take(&mut w.wants);
        came.end = w.end.clone();
        if let Err(e) = ran {
            let slow = began.elapsed() >= LONGEST;
            came.end = Some((false, if slow { format!("the code took more than {} ms for one picture: search less, or in smaller places", LONGEST.as_millis()) } else { format!("the code failed: {}", said(&e)) }));
        }
        came
    }

    /// The place to look at once more right before a click there: what it
    /// aims at, with some ground around it.
    pub fn around(&self, x: f64, y: f64) -> Rect {
        let w = self.world.borrow();
        let long = |r: &Rect| r.w.max(r.h);
        // What may come to an empty place has to fit in.
        let most = w.named.iter().flat_map(|n| n.all.iter().map(|i| &i.at).chain(&n.at)).map(|f| long(&f.rect)).max().unwrap_or(0);
        let (r, more) = w.aimed(x, y).map_or((Rect::new(x as i32, y as i32, 1, 1), most.min(200)), |a| (a.1.rect, 0));
        let more = more.max(AROUND);
        Rect::new(r.x - more, r.y - more, r.w + more * 2, r.h + more * 2).meet(&whole(&w.now))
    }

    /// Whether what it aims at is still there: `fresh` shows `area` at this
    /// moment. Gives where that is now, or in words what is there instead.
    pub fn aims(&self, x: f64, y: f64, area: Rect, fresh: &Picture) -> Result<(f64, f64)> {
        let w = self.world.borrow();
        let of = |f: &Found| (f.rect.w, f.rect.h, f.n);
        let there = |look: &Look| -> Vec<Found> {
            let all = search(fresh, look, whole(fresh), 6, 2);
            all.into_iter().map(|f| Found { rect: Rect::new(f.rect.x + area.x, f.rect.y + area.y, f.rect.w, f.rect.h), ..f }).collect()
        };
        if let Some((look, f, age, name)) = w.aimed(x, y) {
            let far = |o: &Found| (middle(&o.rect).0 - middle(&f.rect).0).hypot(middle(&o.rect).1 - middle(&f.rect).1);
            // What has only just come may have been drawn in part so far.
            let whole = |o: &Found| matches!(age, Age::New) && (f.n..=f.n * 4).contains(&o.n) && o.rect.meet(&f.rect).area() * 10 >= f.rect.area() * 9;
            let now = there(look).into_iter().filter(|o| like(of(o), of(&f)) || whole(o)).min_by(|a, b| far(a).total_cmp(&far(b)));
            let Some(now) = now.filter(|o| far(o) <= AROUND as f64) else { return Err(format!("{name} is no longer there as it was: something else has come up")) };
            if matches!(age, Age::Strange) {
                return Err(format!("{name} is not as it was a moment ago ({}x{} now): something else may lie there", f.rect.w, f.rect.h));
            }
            return Ok((x + middle(&now.rect).0 - middle(&f.rect).0, y + middle(&now.rect).1 - middle(&f.rect).1));
        }
        // A place, and no thing: it has to look as it did a while ago, for a
        // program tells of a new control later than it shows it.
        let was = w.before.front().map(|b| &b.1).filter(|b| (b.w, b.h) == (w.now.w, w.now.h)).unwrap_or(&w.now);
        let r = Rect::new(x as i32 - 10, y as i32 - 10, 21, 21).meet(&area).meet(&whole(was));
        let same = |mine: &[Rect], dx: i32, dy: i32| {
            let (mut off, mut n) = (0, 0);
            for b in r.y..r.y + r.h {
                for a in r.x..r.x + r.w {
                    let (i, j) = (a - area.x + dx, b - area.y + dy);
                    if i < 0 || j < 0 || i >= fresh.w as i32 || j >= fresh.h as i32 || mine.iter().any(|m| m.holds(a + dx, b + dy)) {
                        continue;
                    }
                    let (k, l) = ((b as usize * was.w as usize + a as usize) * 3, (j as usize * fresh.w as usize + i as usize) * 3);
                    n += 1;
                    off += usize::from((0..3).map(|c| was.rgb[k + c].abs_diff(fresh.rgb[l + c]) as u32).sum::<u32>() > 48);
                }
            }
            off * 25 <= n
        };
        let still = |mine: &[Rect]| (-1..=1).any(|dy| (-1..=1).any(|dx| same(mine, dx, dy)));
        if still(&[]) {
            return Ok((x, y));
        }
        // What was named may have come there.
        let mut mine: Vec<Rect> = Vec::new();
        for n in &w.named {
            let many = n.all.iter().filter(|i| i.track.len() > 1 && !w.strange(&i.size)).map(|i| of(&i.at));
            let known: Vec<_> = many.chain(n.at.iter().filter(|_| !n.many && !w.strange(&n.size)).map(of)).collect();
            if !known.is_empty() {
                mine.extend(there(&n.look).iter().filter(|f| known.iter().any(|k| like(of(f), *k))).map(|f| Rect::new(f.rect.x - 2, f.rect.y - 2, f.rect.w + 4, f.rect.h + 4)));
            }
        }
        if still(&mine) {
            return Ok((x, y));
        }
        Err("what lies there came up only now, and it is nothing the order names. Name what to click, or click where the picture stays the same".into())
    }

    /// Something went on in its place and stands still now: when it began, and
    /// since when it stands.
    pub fn rests(&self) -> Option<(f64, f64)> {
        let w = self.world.borrow();
        let since = w.goes.stand.map_or(w.goes.last, |s| s.min(w.goes.last));
        (w.goes.new >= GOES_ON && !w.hears && w.clock - since >= RESTS).then_some((w.goes.first, since))
    }

    /// From now on it is looked at anew whether something goes on.
    pub fn anew(&self) {
        self.world.borrow_mut().goes = Goes::default();
    }

    /// The model hears of this at once.
    pub fn says(&self, line: String) {
        let mut w = self.world.borrow_mut();
        let t = w.clock;
        w.news.push((t, line));
    }

    pub fn region(&self) -> Rect {
        self.world.borrow().region
    }

    pub fn clicks(&self) -> bool {
        self.world.borrow().clicks
    }

    pub fn keys(&self) -> Vec<String> {
        self.world.borrow().keys.clone()
    }

    /// What the named things are doing, in words, and what became of them.
    pub fn seen(&self) -> String {
        let w = self.world.borrow();
        let way = |v: f64, less: &str, more: &str| if v.abs() < 8.0 { String::new() } else { format!(" {} {:.0}/s", if v < 0.0 { less } else { more }, v.abs()) };
        let place = |f: &Found, track: &Track, size: &Size| {
            let ((x, y), (vx, vy)) = (f.rect.center(), speed_of(track));
            let grow = if size.grew && size.hidden() { ", touching or partly covered: how it grows is not known now".into() } else { crate::moves::growing(size.grow().unwrap_or(0.0)) };
            format!("at {x}, {y} ({}x{}){}{}{grow}", f.rect.w, f.rect.h, way(vx, "left", "right"), way(vy, "up", "down"))
        };
        let called = |n: &Named| n.color.map_or(n.name.clone(), |[r, g, b]| format!("{} (#{r:02x}{g:02x}{b:02x})", n.name));
        let many = |n: &Named| {
            let c = &n.count;
            let mut out = format!("{}: ", called(n));
            let here: Vec<String> = n.all.iter().filter(|i| i.moved && i.seen == w.t).take(4).map(|i| place(&i.at, &i.track, &i.size)).collect();
            if !here.is_empty() {
                out.push_str(&here.join(" and "));
            } else if n.all.is_empty() {
                out.push_str("none in sight");
            } else {
                out.push_str(&format!("{} in sight, none that moves", n.all.len()));
                // What it takes for one, where none has ever come.
                if let Some(i) = n.all.iter().max_by_key(|i| i.at.n).filter(|_| c.came == 0) {
                    let ((x, y), r) = (i.at.rect.center(), i.at.rect);
                    out.push_str(&format!(" (the largest at {x}, {y}, {}x{})", r.w, r.h));
                }
            }
            if c.came > 0 {
                let met: String = c.met.iter().map(|(name, k)| format!(", {k} went at {name}")).collect();
                let lost = if c.lost > 0 { format!(", {} elsewhere (the last at {}, {})", c.lost, c.last.0, c.last.1) } else { String::new() };
                out.push_str(&format!("; so far {} came{met}{lost}", c.came));
                if c.passed.0 > 0 {
                    let (k, (x, y), left) = c.passed;
                    out.push_str(&format!("; {k} went without an act, as due(...) never said it was time (the last at {x}, {y}, {left:.2} s before it would have been here)"));
                }
                if c.late > 0 {
                    out.push_str(&format!("; for {} the act came too late: it was here already when due(...) said it was time", c.late));
                }
            } else if n.seen.is_none() {
                out.push_str(" so far: if some are there, their color is another");
            }
            out
        };
        let all: Vec<String> = w
            .named
            .iter()
            .map(|n| match &n.at {
                _ if n.many => many(n),
                None if n.seen.is_none() => format!("{} not in sight so far", n.name),
                None => format!("{} not in sight", n.name),
                Some(f) => format!("{} {}", called(n), place(f, &n.track, &n.size)),
            })
            .collect();
        if all.is_empty() { "nothing is named, it goes by ear".into() } else { all.join("; ") }
    }

    /// Where the named things are, to be marked in a picture.
    pub fn places(&self) -> Vec<Rect> {
        self.world.borrow().named.iter().flat_map(|n| n.at.iter().map(|f| f.rect).chain(n.all.iter().filter(|i| i.moved).map(|i| i.at.rect))).collect()
    }

    /// The lines logged since the last time.
    pub fn log(&self) -> Vec<String> {
        std::mem::take(&mut self.world.borrow_mut().log)
    }

    /// What it was to tell the model at once.
    pub fn news(&self) -> Vec<(f64, String)> {
        std::mem::take(&mut self.world.borrow_mut().news)
    }

    /// The last of it, which stays until [`Order::news`] takes it.
    pub fn newest(&self) -> Option<String> {
        self.world.borrow().news.last().map(|n| n.1.clone())
    }

    pub fn has_news(&self) -> bool {
        !self.world.borrow().news.is_empty()
    }
}

/// An error of the lines, without the inside of this file.
fn said(e: &str) -> String {
    crate::view::cap(e.lines().filter(|l| !l.contains("eval_script")).collect::<Vec<_>>().join(" ").trim(), 300)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paint(p: &mut Picture, r: Rect, c: [u8; 3]) {
        for y in r.y..r.y + r.h {
            for x in r.x..r.x + r.w {
                let at = (y as usize * p.w as usize + x as usize) * 3;
                p.rgb[at..at + 3].copy_from_slice(&c);
            }
        }
    }

    fn game(ball: i32, paddle: i32) -> Picture {
        let mut p = Picture::new(400, 300);
        paint(&mut p, Rect::new(ball, 100, 10, 10), [255, 0, 0]);
        paint(&mut p, Rect::new(paddle, 280, 60, 8), [0, 200, 0]);
        p
    }

    fn order(extra: Value) -> Result<Order> {
        let mut v = json!({"see": {"ball": "#ff0000", "paddle": [100, 280, 60, 8]}, "keys": ["left", "right"], "code": "follow(paddle, ball, 'left', 'right')"});
        for (k, x) in extra.as_object().unwrap() {
            v[k.as_str()] = x.clone();
        }
        Order::new(&v, &game(300, 100), Rect::new(0, 0, 400, 300))
    }

    #[test]
    fn a_paddle_follows_a_ball() {
        let o = order(json!({})).unwrap();
        let c = o.step(game(300, 100), 0.0);
        assert_eq!((c.wants, c.end), (vec![Do::Hold("right".into())], None));
        // Nothing new to do while it is on its way.
        assert!(o.step(game(302, 180), 0.1).wants.is_empty());
        assert!(o.seen().contains("ball (#ff0000) at 307, 105") && o.seen().contains("paddle at 210, 284") && o.seen().contains("right 800/s"), "{}", o.seen());
        assert_eq!(o.step(game(300, 275), 0.2).wants, [Do::Let("right".into())]);
        assert_eq!(o.step(game(100, 275), 0.3).wants, [Do::Hold("left".into())]);
    }

    #[test]
    fn it_ends_when_what_it_acts_on_is_gone() {
        let o = order(json!({})).unwrap();
        o.step(game(300, 100), 0.0);
        let mut empty = game(300, 100);
        paint(&mut empty, Rect::new(300, 100, 10, 10), [0; 3]);
        assert!(o.step(empty.clone(), 0.2).end.is_none(), "for a moment it may be");
        let c = o.step(empty.clone(), 0.5);
        assert!(c.end.is_some_and(|(meant, why)| !meant && why.contains("ball")) && c.wants.is_empty());
        let o = order(json!({"see": {"ball?": "#ff0000", "paddle": "#00c800"}})).unwrap();
        o.step(game(300, 100), 0.0);
        assert!(o.step(empty, 2.0).end.is_none());
    }

    #[test]
    fn nothing_outside_the_order_is_possible() {
        let fails = |extra: Value, says: &str| {
            let o = order(extra).unwrap();
            let c = o.step(game(300, 100), 0.0);
            assert!(c.end.as_ref().is_some_and(|(m, why)| !m && why.contains(says)), "{says}: {c:?}");
            assert!(c.wants.is_empty());
        };
        fails(json!({"code": "press('enter')"}), "may use left, right, not enter");
        fails(json!({"code": "click(ball)"}), "may not use the mouse");
        fails(json!({"code": "click(ball)", "clicks": true, "region": [0, 200, 400, 100], "see": {"ball?": "#ff0000"}}), "needs numbers");
        fails(json!({"code": "click(5, 5)", "clicks": true, "region": [0, 200, 400, 100], "see": {"ball?": "#ff0000"}}), "outside the place");
        fails(json!({"code": "for (;;) {}"}), "took more than");
        for (extra, says) in [(json!({"code": "if ("}), "cannot be read"), (json!({"see": {}}), "names what it acts on"), (json!({"keys": []}), "names what it may use"), (json!({"see": {"ball": "nice"}}), "no color"), (json!({"see": {"a b": "#fff"}}), "cannot be a name")] {
            assert!(order(extra).err().is_some_and(|e| e.contains(says)), "{says}");
        }
    }

    /// Fish of one color, stones of another, a basket below.
    fn falls(fish: &[(i32, i32)], stones: &[(i32, i32)], basket: i32) -> Picture {
        let mut p = Picture::new(400, 300);
        fish.iter().for_each(|f| paint(&mut p, Rect::new(f.0, f.1, 10, 10), [255, 140, 26]));
        stones.iter().for_each(|f| paint(&mut p, Rect::new(f.0, f.1, 10, 10), [136, 136, 153]));
        paint(&mut p, Rect::new(basket, 280, 60, 8), [0, 200, 0]);
        p
    }

    fn catches(code: &str) -> Order {
        order(json!({"see": {"basket": "green", "fish*": "orange", "stone*": "grey"}, "code": code})).unwrap()
    }

    // The ground has the color of what comes along it, and touches it.
    #[test]
    fn what_comes_along_a_line_of_its_own_color_is_followed() {
        let o = catches("const n = first(stone, basket); if (due(n)) log('due')");
        for i in 0..40 {
            let mut p = Picture::new(400, 300);
            let grey = [136, 136, 153];
            paint(&mut p, Rect::new(0, 280, 320, 2), grey);
            paint(&mut p, Rect::new(300 - i * 5, 244, 18, 34), grey);
            paint(&mut p, Rect::new(20, 240, 30, 38), [0, 200, 0]);
            assert!(o.step(p, i as f64 * 0.033).end.is_none());
            println!("{:.2} s {}", i as f64 * 0.033, o.seen());
        }
        assert!(o.seen().contains("(18x34) left 15") && o.seen().contains("so far 1 came"), "{}", o.seen());
    }

    #[test]
    fn several_of_a_kind_are_followed_and_counted() {
        let o = catches("log(fish.length, stone.length)");
        assert!(o.awaits() && o.step(falls(&[], &[], 170), 0.0).end.is_none() && !o.awaits());
        assert!(o.seen().contains("fish: none in sight so far"), "{}", o.seen());
        for i in 1..30 {
            let y = 100 + i * 10;
            // One ends in the basket, one below it, side by side.
            let fish: Vec<(i32, i32)> = [(195, 270), (20, 290)].into_iter().filter(|f| y <= f.1).map(|f| (f.0, y)).collect();
            let c = o.step(falls(&fish, &[], 170), i as f64 * 0.05);
            assert!(c.end.is_none(), "{c:?}");
            if i == 8 {
                let ids: Vec<u32> = o.world.borrow().named[1].all.iter().map(|f| f.id).collect();
                assert!(ids == [1, 2] || ids == [2, 1], "each keeps its number: {ids:?}");
                assert!(o.seen().contains("fish (#ff8c1a): at 200, 185 (10x10) down 200/s and at 25, 185") || o.seen().contains("fish (#ff8c1a): at 25, 185 (10x10) down 200/s and at 200, 185"), "{}", o.seen());
            }
        }
        let said = o.seen();
        assert!(said.contains("so far 2 came, 1 went at basket, 1 elsewhere (the last at 25, ") && said.contains("stone: none in sight so far"), "{said}");
    }

    /// A band across it, as a browser may leave one while it draws.
    #[test]
    fn two_halves_are_one_thing() {
        let o = catches("log(stone.length)");
        for i in 0..18 {
            let (y, mut p) = (20 + i * 10, falls(&[], &[], 170));
            paint(&mut p, Rect::new(100, y, 10, 14), [136, 136, 153]);
            if (4..10).contains(&i) {
                paint(&mut p, Rect::new(90, y + 4, 40, 6), [0; 3]);
            }
            o.step(p, i as f64 * 0.05);
        }
        assert!(o.seen().contains("stone (#888899): at 105, 197 (10x14) down 200/s; so far 1 came"), "{}", o.seen());
        assert!(!o.seen().contains("elsewhere"), "{}", o.seen());
    }

    /// A thin frame of its color turns up around where a stone was.
    #[test]
    fn a_thing_does_not_become_a_frame() {
        let o = catches("log(stone.length)");
        for i in 0..30 {
            let y = 100 + i * 10;
            let stone: Vec<(i32, i32)> = (y <= 270).then_some((100, y)).into_iter().collect();
            let mut p = falls(&[], &stone, 170);
            if stone.is_empty() {
                for r in [Rect::new(5, 150, 160, 1), Rect::new(5, 297, 160, 1), Rect::new(5, 150, 1, 148), Rect::new(164, 150, 1, 148)] {
                    paint(&mut p, r, [136, 136, 153]);
                }
            }
            o.step(p, i as f64 * 0.05);
        }
        assert!(o.seen().contains("stone (#888899): 1 in sight, none that moves; so far 1 came, 1 elsewhere"), "{}", o.seen());
    }

    /// A small one close by is there before a large one far off.
    #[test]
    fn what_grows_comes_nearer() {
        let o = catches("const n = first(fish); if (n) log(n.x, n.in, fish.length)");
        // Both come at the same pace; one is 1.5 away and small, one 3.
        for i in 0..=10 {
            let (t, mut p) = (i as f64 * 0.05, falls(&[], &[], 170));
            for (x, size, far) in [(100.0, 150.0, 3.0), (300.0, 30.0, 1.5)] {
                let r = size / (far - t);
                paint(&mut p, Rect::new((x - r / 2.0).round() as i32, (120.0 - r / 2.0).round() as i32, r.round() as i32, r.round() as i32), [255, 140, 26]);
            }
            o.step(p, t);
        }
        // Neither goes anywhere, and yet both have come.
        assert!(o.seen().contains("so far 2 came") && o.seen().contains(" growing "), "{}", o.seen());
        let last = o.log().pop().unwrap();
        let said: Vec<f64> = last.split("s  ").nth(1).unwrap().split(' ').map(|n| n.parse().unwrap()).collect();
        assert!((said[0] - 300.0).abs() < 2.0 && (0.8..1.25).contains(&said[1]) && said[2] == 2.0, "{last}");
    }

    /// A small one far off comes out from behind a large one, and seems to
    /// grow fast.
    #[test]
    fn what_comes_out_from_behind_comes_no_nearer() {
        let o = catches("const n = first([...fish, ...stone]); log(n.name, stone[0].grow === undefined ? 'unknown' : stone[0].grow)");
        for i in 0..=18 {
            let mut p = falls(&[], &[], 170);
            paint(&mut p, Rect::new(88, 108, 60, 60), [255, 140, 26]);
            paint(&mut p, Rect::new(88, 108, 6 + i, 6 + i), [136, 136, 153]);
            o.step(p, i as f64 / 60.0);
            let said = o.log().pop().unwrap();
            assert!(said.ends_with("  fish unknown"), "{said}");
        }
        // One that did come nearer, and then touches another.
        let o = catches("log(fish[0].grow === undefined ? 'unknown' : fish[0].grow)");
        for i in 0..=30 {
            let (t, mut p) = (i as f64 / 60.0, falls(&[], &[], 170));
            let size = (60.0 / (1.6 - t)).round() as i32;
            paint(&mut p, Rect::new(200 - size / 2, 120 - size / 2, size, size), [255, 140, 26]);
            if i == 30 {
                assert!(o.seen().contains(" growing "), "{}", o.seen());
                paint(&mut p, Rect::new(200 + size - size / 2, 110, 20, 20), [136, 136, 153]);
            }
            o.step(p, t);
        }
        assert!(o.log().pop().unwrap().ends_with("  unknown") && o.seen().contains("how it grows is not known now"), "{}", o.seen());
    }

    /// While two of a kind are one shape nobody knows how large each is.
    #[test]
    fn two_that_touch_have_no_size_of_their_own() {
        let o = catches("log(fish.length, ...fish.map((f) => f.grow === undefined ? 'unknown' : f.grow))");
        let mut last = Vec::new();
        for i in 0..=100 {
            let (t, mut p) = (i as f64 / 60.0, falls(&[], &[], 170));
            // They slide into each other, stay so, and part again.
            let off = 14 + ((i as i32 - 50).abs() - 20).max(0);
            for x in [150 - off / 2, 150 + off / 2] {
                paint(&mut p, Rect::new(x - 10, 100, 20, 20), [255, 140, 26]);
            }
            o.step(p, t);
            last = o.log();
            let line = last.last().unwrap();
            if line.contains("  1 ") {
                assert!(line.ends_with("unknown"), "at {t}: {line}");
            }
        }
        assert!(last.last().unwrap().contains("  2 "), "{last:?}");
    }

    /// The code speaks of what it names: before that is there it is not run.
    #[test]
    fn the_code_waits_for_what_it_names() {
        let o = catches("log(basket.x)");
        for i in 0..3 {
            let c = o.step(Picture::new(400, 300), i as f64 * 0.05);
            assert!(c.end.is_none() && c.wants.is_empty() && o.awaits(), "{c:?}");
        }
        assert!(o.log().is_empty());
        assert!(o.step(falls(&[], &[], 170), 0.2).end.is_none() && o.log().len() == 1);
    }

    /// Right before a click it is looked once more: only what it aims at is
    /// pressed.
    #[test]
    fn a_click_goes_only_to_what_it_aims_at() {
        let (orange, grey) = ([255, 140, 26], [90, 90, 90]);
        let disc = |p: &mut Picture, x: i32, y: i32, r: i32, c| (-r..=r).for_each(|dy| {
            let wide = ((r * r - dy * dy) as f64).sqrt() as i32;
            paint(p, Rect::new(x - wide, y + dy, wide * 2 + 1, 1), c);
        });
        let scene = |things: &dyn Fn(&mut Picture)| {
            let mut p = Picture::new(400, 300);
            things(&mut p);
            p
        };
        let clicks = |code: &str| order(json!({"see": {"disc*": "orange"}, "keys": [], "clicks": true, "code": code})).unwrap();
        let now = |o: &Order, x: f64, y: f64, p: &Picture| {
            let place = o.around(x, y);
            o.aims(x, y, place, &p.cut(place))
        };
        let there = scene(&|p| disc(p, 200, 100, 18, orange));
        let o = clicks("if (disc[0]) click(disc[0])");
        let c = o.step(there.clone(), 0.0);
        let [Do::Click(x, y)] = c.wants[..] else { panic!("{c:?}") };
        assert_eq!(now(&o, x, y, &there), Ok((x, y)));
        // It was drawn only by half when it was decided on.
        let half = scene(&|p| { disc(p, 200, 100, 18, orange); paint(p, Rect::new(170, 100, 60, 30), [255, 255, 255]) });
        let c = clicks("if (disc[0]) click(disc[0])");
        let half = c.step(half, 0.0);
        let [Do::Click(a, b)] = half.wants[..] else { panic!("{half:?}") };
        assert_eq!(now(&c, a, b, &there), Ok((x, y)));
        // It went on a little: the click goes with it.
        assert_eq!(now(&o, x, y, &scene(&|p| disc(p, 205, 103, 18, orange))), Ok((x + 5.0, y + 3.0)));
        let gone: [&dyn Fn(&mut Picture); 4] = [
            // A button over all of it, over a part, in its own color, or none.
            &|p| paint(p, Rect::new(170, 80, 60, 40), grey),
            &|p| { disc(p, 200, 100, 18, orange); paint(p, Rect::new(190, 90, 60, 40), grey) },
            &|p| paint(p, Rect::new(180, 85, 40, 30), orange),
            &|_| {},
        ];
        for (i, other) in gone.into_iter().enumerate() {
            let e = now(&o, x, y, &scene(other)).unwrap_err();
            assert!(e.contains("disc is no longer there as it was"), "{i}: {e}");
        }
        // One of its own color came over it before the picture it decided on:
        // it became another size all at once. After a while that is how it is.
        let larger = scene(&|p| disc(p, 200, 100, 20, orange));
        o.step(there.clone(), 0.1);
        o.step(larger.clone(), 0.12);
        assert!(now(&o, x, y, &larger).unwrap_err().contains("not as it was a moment ago"));
        o.step(larger.clone(), 0.5);
        assert!(now(&o, x, y, &larger).is_ok());
        // Poses it has been seen in are its own.
        o.step(there.clone(), 0.52);
        assert!(now(&o, x, y, &there).is_ok());
        // Also when the picture before it was only looked at again.
        let o = clicks("0");
        o.step(there.clone(), 0.0);
        o.step(there.clone(), 0.09);
        o.step(larger.clone(), 0.1);
        assert!(now(&o, x, y, &larger).unwrap_err().contains("not as it was a moment ago"));

        // A place that is no thing has to look the same for a while.
        let o = clicks("0");
        let empty = scene(&|_| {});
        for i in 0..10 {
            o.step(empty.clone(), i as f64 * 0.05);
        }
        assert_eq!(now(&o, 300.0, 200.0, &empty), Ok((300.0, 200.0)));
        let button = scene(&|p| paint(p, Rect::new(280, 180, 60, 40), grey));
        assert!(now(&o, 300.0, 200.0, &button).is_err(), "it came up after the picture");
        o.step(button.clone(), 0.5);
        o.step(button.clone(), 0.6);
        assert!(now(&o, 300.0, 200.0, &button).unwrap_err().contains("came up only now"));
        for i in 0..8 {
            o.step(button.clone(), 0.65 + i as f64 * 0.05);
        }
        assert!(now(&o, 300.0, 200.0, &button).is_ok(), "by now a control has been told of");
        // A thing that comes to the place it was sent ahead to is no button.
        let o = clicks("0");
        for i in 0..10 {
            o.step(scene(&|p| disc(p, 100 + i * 8, 100, 18, orange)), i as f64 * 0.05);
        }
        let ahead = scene(&|p| disc(p, 184, 100, 18, orange));
        assert_eq!(now(&o, 205.0, 100.0, &ahead), Ok((205.0, 100.0)));
        // What its lines find by themselves is a thing too.
        let o = clicks("const b = find('orange'); if (b) click(b)");
        o.step(there.clone(), 0.0);
        assert!(now(&o, x, y, &there).is_ok() && now(&o, x, y, &button).is_err());
    }

    #[test]
    fn who_reaches_me_first_and_when() {
        let o = catches("const n = first(stone, basket); if (n) log(n.x, n.in.toFixed(2), n.out.toFixed(2))");
        for i in 0..10 {
            // One falls past it at 200 a second, one stands still, one goes away.
            o.step(falls(&[], &[(180, 100 + i * 10), (20, 200), (300, 200 - i * 10)], 170), i as f64 * 0.05);
        }
        // Its lower edge is at 200, the basket's upper one at 280: 0.40 s from
        // the picture, 0.35 from when a key takes effect.
        assert!(o.log().pop().unwrap().ends_with("185 0.35 0.44"));
    }

    /// The same words act in time at sixty pictures a second and at seven.
    #[test]
    fn what_comes_is_due_by_the_pace_of_the_pictures() {
        for every in [0.016, 0.05, 0.14] {
            let o = catches("const n = first(stone, basket); if (due(n) && !state.did) { state.did = 1; hold('left') }");
            let there = 1.25;
            let acted = (0..200).map(|i| i as f64 * every).take_while(|t| *t < there).find(|t| !o.step(falls(&[], &[(180, 20 + (200.0 * t) as i32)], 170), *t).wants.is_empty());
            let left = there - acted.unwrap_or_else(|| panic!("never at {every}"));
            println!("a picture every {every} s: {left:.2} s before it is there");
            assert!((0.12..0.45).contains(&left), "{left} at {every}");
        }
    }

    /// One long wait among short ones does not make it act long before.
    #[test]
    fn one_long_wait_does_not_make_it_act_too_early() {
        let o = catches("const n = first(stone, basket); if (due(n) && !state.did) { state.did = 1; hold('left') }");
        let there = 1.25;
        let times = (0..30).map(|i| i as f64 * 0.05 + if i > 10 { 0.2 } else { 0.0 });
        let acted = times.take_while(|t| *t < there).find(|t| !o.step(falls(&[], &[(180, 20 + (200.0 * t) as i32)], 170), *t).wants.is_empty());
        let left = there - acted.expect("it acts");
        assert!((0.12..0.35).contains(&left), "{left}");
    }

    /// The pictures of a busy machine: one every 65 ms, each read 30 to 90 ms
    /// after it was drawn, and the last one looked at again in between.
    #[test]
    fn how_quick_a_thing_is_goes_by_when_it_was_drawn() {
        let o = catches("const n = stone[0]; if (n && t > 0.4) log(n.vy, first(stone, basket).in + t)");
        let (mut looks, mut read) = (Vec::new(), 0.0f64);
        for i in 0..14 {
            let drawn = i as f64 * 0.065;
            read = (drawn + [0.03, 0.09, 0.05, 0.08][i % 4]).max(read + 0.004);
            looks.extend([(drawn, read), (drawn, read + 0.05)]);
        }
        let next: Vec<f64> = looks.iter().step_by(2).skip(1).map(|l| l.1).chain([9.0]).collect();
        for (k, (drawn, now)) in looks.into_iter().enumerate() {
            if now < next[k / 2] {
                o.look(falls(&[], &[(180, 20 + (200.0 * drawn) as i32)], 170), drawn, now);
            }
        }
        // Its lower edge, at 30 in the beginning, meets the basket's upper one
        // at 280, that is 1.25 s after the beginning. A key takes a little
        // time, and so does the next picture.
        let said = o.log();
        assert!(said.len() > 8, "{said:?}");
        for line in &said {
            let of: Vec<f64> = line.split_whitespace().skip(2).map(|v| v.parse().unwrap()).collect();
            assert!((of[0] - 200.0).abs() < 12.0 && (1.05..1.25).contains(&of[1]), "{line} of {said:#?}");
        }
    }

    /// Seven pictures a second, each looked at again until the next: it does not
    /// stand still in between.
    #[test]
    fn a_slow_page_does_not_seem_to_stand_still() {
        let o = catches("if (stone[0] && t > 0.6) log(stone[0].vy)");
        for i in 0..8 {
            let drawn = i as f64 * 0.14;
            for k in 1..8 {
                o.look(falls(&[], &[(180, 20 + 28 * i)], 170), drawn, drawn + k as f64 * 0.02);
            }
        }
        let said = o.log();
        assert!(said.len() > 20 && said.iter().all(|l| l.ends_with("  200")), "{said:#?}");
        assert_eq!(o.rests(), None);
    }

    /// Better lines take over while the picture stays the same.
    #[test]
    fn the_next_order_may_begin_with_the_same_picture() {
        let old = catches("log(1)");
        for i in 0..5 {
            old.step(falls(&[(200, 100 + i * 10)], &[], 170), i as f64 * 0.05);
        }
        let new = catches("log(fish.length, fish[0].vy)");
        new.takes_over(&old, &[], true).unwrap();
        new.look(falls(&[(200, 140)], &[], 170), 0.2, 0.22);
        let said = new.log().pop().unwrap();
        assert!(said.contains("s  1 ") && new.seen().contains("so far 1 came"), "{said}; {}", new.seen());
    }

    /// What goes by without an act is told, and so is an act that came too late.
    #[test]
    fn what_the_lines_let_pass_is_told() {
        let run = |code: &str| {
            let o = catches(code);
            for i in 0..60 {
                let t = i as f64 * 0.05;
                let y = 20 + (200.0 * t) as i32;
                let there = if y < 290 { vec![(180, y)] } else { vec![] };
                o.step(falls(&[], &there, 170), t);
            }
            o.seen()
        };
        let never = run("due(first(stone, basket), -9)");
        assert!(never.contains("; 1 went without an act, as due(...) never said it was time (the last at 1"), "{never}");
        // Its lines want to act only when it is as good as here.
        let late = run("due(first(stone, basket), -0.04)");
        assert!(late.contains("for 1 the act came too late"), "{late}");
        let right = run("due(first(stone, basket))");
        assert!(!right.contains("without an act") && !right.contains("too late"), "{right}");
    }

    /// Something went on and stands still: not before it began, not between two
    /// pictures, and also where a word blinks beside it.
    #[test]
    fn what_went_on_and_stands_still_is_known() {
        let o = catches("log");
        let stone = |i: i32| falls(&[], &[(180, 20 + 10 * i)], 170);
        for i in 0..20 {
            o.step(stone(0), i as f64 * 0.05);
        }
        assert_eq!(o.rests(), None, "nothing went on yet");
        for i in 0..10 {
            o.step(stone(i), 1.0 + i as f64 * 0.05);
            assert_eq!(o.rests(), None);
        }
        let mut told = None;
        for i in 0..30 {
            let t = 1.5 + i as f64 * 0.05;
            let mut p = stone(9);
            paint(&mut p, Rect::new(10, 10, 20, 8), if i % 4 < 2 { [0, 0, 250] } else { [0, 0, 0] });
            o.step(p, t);
            told = told.or(o.rests().map(|r| (t, r)));
        }
        let (at, (first, since)) = told.expect("it stands still");
        assert!((2.1..2.6).contains(&at) && (1.0..1.1).contains(&first) && (1.4..1.75).contains(&since), "{at} {first} {since}");
        o.anew();
        assert_eq!(o.rests(), None);
    }

    /// A line of text that grows with its number moves nothing.
    #[test]
    fn what_jumps_now_and_then_did_not_come() {
        let o = catches("log(stone.length)");
        for i in 0..80 {
            o.step(falls(&[], &[(20 + i / 20 * 12, 10)], 170), i as f64 * 0.05);
        }
        assert!(o.seen().contains("stone: 1 in sight, none that moves"), "{}", o.seen());
    }

    /// The basket goes back over a stone that has just fallen past it.
    #[test]
    fn what_fell_past_did_not_end_there() {
        let o = catches("log(stone.length)");
        for i in 0..24 {
            let y = 106 + i * 10;
            let stone: Vec<(i32, i32)> = (y <= 286).then_some((100, y)).into_iter().collect();
            o.step(falls(&[], &stone, if y < 286 { 170 } else { 90 }), i as f64 * 0.05);
        }
        assert!(o.seen().contains("stone (#888899): none in sight; so far 1 came, 1 elsewhere"), "{}", o.seen());
    }

    #[test]
    fn the_good_is_met_and_the_bad_is_not() {
        let wants = |fish: &[(i32, i32)], stones: &[(i32, i32)]| {
            let o = catches("gather(basket, fish, stone, 'left', 'right')");
            let falling = |all: &[(i32, i32)], i: i32| all.iter().map(|f| (f.0, f.1 + i * 8)).collect::<Vec<_>>();
            (0..4).flat_map(|i| o.step(falls(&falling(fish, i), &falling(stones, i), 100), i as f64 * 0.04).wants).collect::<Vec<_>>()
        };
        let hold = |k: &str| Do::Hold(k.into());
        assert_eq!(wants(&[(300, 100)], &[]), [hold("right")]);
        assert_eq!(wants(&[(5, 150), (300, 40)], &[]), [hold("left")], "the one that is there first");
        assert!(wants(&[(125, 150)], &[]).is_empty(), "it comes by itself");
        assert_eq!(wants(&[], &[(140, 200)]), [hold("left")], "out of its way");
        assert!(wants(&[], &[(300, 150)]).is_empty());
    }

    #[test]
    fn the_next_order_goes_on_where_the_last_one_was() {
        let old = catches("hold('right'); state.n = (state.n || 0) + 1");
        for i in 0..5 {
            old.step(falls(&[(200, 100 + i * 10)], &[], 170), i as f64 * 0.05);
        }
        let new = catches("hold('right'); log('n', state.n)");
        new.takes_over(&old, &["right".into()], true).unwrap();
        let c = new.step(falls(&[(200, 150)], &[], 170), 0.25);
        assert!(c.wants.is_empty() && c.end.is_none(), "{c:?}");
        assert!(new.log()[0].ends_with("n 5"));
        assert!(new.seen().contains("so far 1 came") && new.seen().contains("down 200/s"), "it is not counted twice: {}", new.seen());
    }

    #[test]
    fn a_sound_is_heard_once() {
        let o = order(json!({"code": "const b = heard('beep'); if (b) done([b.what, b.hz, b.side, heard('left') !== null, heard('right')].join(' '))"})).unwrap();
        o.hears(Some(Vec::new()));
        assert!(o.step(game(300, 100), 0.0).end.is_none());
        o.hears(Some(vec![Sound { what: What::Starts { level: -10.0, side: Side::Left }, side: Side::Left, at: Instant::now() }, Sound { what: What::Tone { hz: vec![880.0] }, side: Side::Left, at: Instant::now() }]));
        assert_eq!(o.step(game(300, 100), 0.1).end, Some((true, "beep 880 left true ".into())));
        assert!(o.by_ear());
        // There may be nothing to see at all.
        let o = order(json!({"see": {}, "code": "if (heard('right')) press('right')"})).unwrap();
        assert!(!o.awaits() && order(json!({"see": {}, "code": "press('right')"})).is_err_and(|e| e.contains("names what it acts on")));
        o.hears(Some(vec![Sound { what: What::Moves { to: Side::Right }, side: Side::Right, at: Instant::now() }]));
        assert_eq!(o.step(game(300, 100), 0.0).wants, [Do::Press("right".into(), 40)]);
        let o = order(json!({"code": "heard('beep')"})).unwrap();
        assert!(o.step(game(300, 100), 0.0).end.is_some_and(|(m, why)| !m && why.contains("nothing is listened to")));
    }

    #[test]
    fn it_tells_and_keeps_numbers() {
        let o = order(json!({"state": {"n": 2}, "code": "state.n += 1; log('n', state.n); if (state.n > 4) tell('five'); if (state.n > 5) done(state.n)"})).unwrap();
        for i in 0..2 {
            assert!(o.step(game(300, 100), i as f64 / 60.0).end.is_none());
        }
        assert!(!o.has_news());
        o.step(game(300, 100), 0.1);
        assert_eq!(o.news(), [(0.1, "five".to_string())]);
        o.set(&json!({"n": 9})).unwrap();
        assert_eq!(o.step(game(300, 100), 0.2).end, Some((true, "10".into())));
        assert_eq!(o.log().len(), 4);
    }
}
