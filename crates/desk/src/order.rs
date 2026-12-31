//! What an order says, and what it sees and wants in one picture. An order is
//! the model's own: a few lines it wrote about what it has just seen, run for
//! every new picture. They see only the named things and the pixels of one
//! place, and may use only the keys and clicks the order names. Everything
//! that has to be quick is here in Rust and told to them as words.
//!
//! All places are in the pixels of the picture the model has.

use crate::eyes::{self, Found, Range};
use crate::{Picture, Rect, Result};
use rquickjs::{CatchResultExt, Context, Function, Runtime};
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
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

/// How a thing is known.
#[derive(Clone, Debug)]
enum Look {
    Color(Range),
    /// Cut out of the picture the model had.
    Piece(Picture),
}

struct Named {
    name: String,
    look: Look,
    /// Its absence ends the order.
    must: bool,
    at: Option<Found>,
    seen: Option<f64>,
    /// When and where its middle was.
    track: VecDeque<(f64, f64, f64)>,
}

impl Named {
    fn speed(&self) -> (f64, f64) {
        match (self.track.front(), self.track.back()) {
            (Some(a), Some(b)) if b.0 - a.0 > 0.015 => ((b.1 - a.1) / (b.0 - a.0), (b.2 - a.2) / (b.0 - a.0)),
            _ => (0.0, 0.0),
        }
    }
}

struct World {
    now: Picture,
    was: Picture,
    /// What the model had before its eyes when it gave the order.
    base: Picture,
    region: Rect,
    t: f64,
    named: Vec<Named>,
    keys: Vec<String>,
    clicks: bool,
    held: Vec<String>,
    wants: Vec<Do>,
    log: Vec<String>,
    news: Vec<(f64, String)>,
    end: Option<(bool, String)>,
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
  G.__make = (names, code) => { const f = new Function("t", ...names, code); G.__step = (t, things) => { f(t, ...JSON.parse(things)); }; };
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
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !s.starts_with(|c: char| c.is_ascii_digit()) && !["t", "state", "find", "color", "hold", "press", "click", "move", "stop", "done", "log", "tell", "follow", "away", "within", "ahead"].contains(&s)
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
    let c = eyes::color(text).ok_or_else(|| format!("{v} is no color like \"#ff8000\" and no place [x,y,w,h] in the picture"))?;
    Ok(Look::Color(Range::near(c, near)))
}

/// Where such a thing is, the likeliest first.
fn search(p: &Picture, look: &Look, area: Rect, least: usize, gap: i32) -> Vec<Found> {
    match look {
        Look::Color(c) => eyes::find(p, *c, area, gap, least),
        Look::Piece(t) => eyes::alike(p, t, area, 0.9).into_iter().map(|(rect, _)| Found { rect, n: rect.area() as usize }).collect(),
    }
}

fn tenth(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn thing(f: &Found, speed: (f64, f64)) -> Value {
    let r = f.rect;
    json!({"x": r.x as f64 + r.w as f64 / 2.0, "y": r.y as f64 + r.h as f64 / 2.0, "left": r.x, "top": r.y, "w": r.w, "h": r.h, "n": f.n, "vx": tenth(speed.0), "vy": tenth(speed.1)})
}

impl World {
    /// Find every named thing in a new picture: near where it was, else
    /// anywhere.
    fn see(&mut self) {
        for n in &mut self.named {
            let near = n.at.as_ref().and_then(|f| {
                let (dx, dy) = ((f.rect.w * 2).max(48), (f.rect.h * 2).max(48));
                let area = Rect::new(f.rect.x - dx, f.rect.y - dy, f.rect.w + dx * 2, f.rect.h + dy * 2).meet(&self.region);
                let mut all = search(&self.now, &n.look, area, 6, 2);
                all.retain(|o| o.n * 10 >= f.n * 4);
                let (x, y) = f.rect.center();
                all.into_iter().min_by_key(|o| {
                    let c = o.rect.center();
                    (c.0 - x).pow(2) + (c.1 - y).pow(2)
                })
            });
            n.at = near.or_else(|| search(&self.now, &n.look, self.region, 6, 2).into_iter().next());
            if let Some(f) = &n.at {
                let at = (self.t, f.rect.x as f64 + f.rect.w as f64 / 2.0, f.rect.y as f64 + f.rect.h as f64 / 2.0);
                // A jump is another one, not a quick one.
                if n.track.back().is_some_and(|b| (b.1 - at.1).abs().max((b.2 - at.2).abs()) > 0.4 * self.region.w.max(self.region.h) as f64) {
                    n.track.clear();
                }
                n.track.push_back(at);
                while n.track.len() > 2 && at.0 - n.track[1].0 > 0.1 {
                    n.track.pop_front();
                }
                n.seen = Some(self.t);
            } else {
                n.track.clear();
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
            "moving" => Value::Array(eyes::moving(&self.was, &self.now, area(arg(0)), 6, 12).iter().take(50).map(|f| thing(f, (0.0, 0.0))).collect()),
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
            "log" | "tell" => {
                let line = crate::view::cap(arg(0).as_str().unwrap_or(""), 300);
                if name == "tell" {
                    self.news.push((self.t, line));
                } else {
                    self.log.push(format!("{:.2} s  {line}", self.t));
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
    /// Read an order given on what the model saw in `base`.
    pub fn new(v: &Value, base: &Picture) -> Result<Order> {
        let code = v.get("code").and_then(Value::as_str).filter(|c| !c.trim().is_empty()).ok_or("an order needs code: a few lines that run for every new picture, for example follow(paddle, ball, \"left\", \"right\")")?;
        let things = v.get("see").and_then(Value::as_object).filter(|o| !o.is_empty()).ok_or("an order names what it acts on: \"see\":{\"ball\":\"#ff0000\",\"paddle\":[300,380,80,12]}, each by its color or by its place in the picture you have. \"name?\" may be missing at times")?;
        let mut named = Vec::new();
        for (name, how) in things {
            let bare = name.trim_end_matches('?');
            if !is_name(bare) {
                return Err(format!("\"{name}\" cannot be a name here: use one plain word that is not used already"));
            }
            named.push(Named { name: bare.into(), look: look(how, base, 28)?, must: bare == name, at: None, seen: None, track: VecDeque::new() });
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
            Some(r) => place(r).map(|r| r.meet(&whole(base))).filter(|r| !r.empty()).ok_or("region is [x,y,w,h] in the picture you have")?,
            None => whole(base),
        };
        let names: Vec<String> = named.iter().map(|n| n.name.clone()).collect();
        let world = Rc::new(RefCell::new(World {
            now: base.clone(),
            was: base.clone(),
            base: base.clone(),
            region,
            t: 0.0,
            named,
            keys,
            clicks,
            held: Vec::new(),
            wants: Vec::new(),
            log: Vec::new(),
            news: Vec::new(),
            end: None,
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

    /// Look at a new picture, `t` seconds after the beginning, and say what to
    /// do now.
    pub fn step(&self, picture: Picture, t: f64) -> Came {
        let mut came = Came::default();
        let began = Instant::now();
        let things = {
            let mut w = self.world.borrow_mut();
            w.t = t;
            w.was = std::mem::replace(&mut w.now, picture);
            w.see();
            let gone = w.named.iter().find(|n| n.must && n.at.is_none() && t - n.seen.unwrap_or(0.0) > GONE).map(|n| format!("{} is not to be seen{}", n.name, n.seen.map_or(String::new(), |s| format!(" since {s:.1} s"))));
            if let Some(gone) = gone {
                came.end = Some((false, gone));
                return came;
            }
            Value::Array(w.named.iter().map(|n| n.at.as_ref().map_or(Value::Null, |f| thing(f, n.speed()))).collect()).to_string()
        };
        came.saw = began.elapsed().as_secs_f64() * 1_000.0;
        let began = Instant::now();
        self.until.set(began + LONGEST);
        let ran = self.context.with(|ctx| -> Result<()> {
            let step: Function = ctx.globals().get("__step").map_err(|e| e.to_string())?;
            step.call::<_, ()>((t, things)).catch(&ctx).map_err(|e| e.to_string())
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

    pub fn region(&self) -> Rect {
        self.world.borrow().region
    }

    pub fn clicks(&self) -> bool {
        self.world.borrow().clicks
    }

    pub fn keys(&self) -> Vec<String> {
        self.world.borrow().keys.clone()
    }

    /// What the named things are doing, in words.
    pub fn seen(&self) -> String {
        let w = self.world.borrow();
        let all: Vec<String> = w
            .named
            .iter()
            .map(|n| match &n.at {
                None => format!("{} not in sight", n.name),
                Some(f) => {
                    let (x, y) = f.rect.center();
                    let (vx, vy) = n.speed();
                    let way = |v: f64, less: &str, more: &str| if v.abs() < 8.0 { String::new() } else { format!(" {} {:.0}/s", if v < 0.0 { less } else { more }, v.abs()) };
                    format!("{} at {x}, {y} ({}x{}){}{}", n.name, f.rect.w, f.rect.h, way(vx, "left", "right"), way(vy, "up", "down"))
                }
            })
            .collect();
        all.join("; ")
    }

    /// Where the named things are, to be marked in a picture.
    pub fn places(&self) -> Vec<Rect> {
        self.world.borrow().named.iter().filter_map(|n| n.at.as_ref().map(|f| f.rect)).collect()
    }

    /// The lines logged since the last time.
    pub fn log(&self) -> Vec<String> {
        std::mem::take(&mut self.world.borrow_mut().log)
    }

    /// What it was to tell the model at once.
    pub fn news(&self) -> Vec<(f64, String)> {
        std::mem::take(&mut self.world.borrow_mut().news)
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
        Order::new(&v, &game(300, 100))
    }

    #[test]
    fn a_paddle_follows_a_ball() {
        let o = order(json!({})).unwrap();
        let c = o.step(game(300, 100), 0.0);
        assert_eq!((c.wants, c.end), (vec![Do::Hold("right".into())], None));
        // Nothing new to do while it is on its way.
        assert!(o.step(game(302, 180), 0.1).wants.is_empty());
        assert!(o.seen().contains("ball at 307, 105") && o.seen().contains("paddle at 210, 284") && o.seen().contains("right 800/s"), "{}", o.seen());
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
        for (extra, says) in [(json!({"code": "if ("}), "cannot be read"), (json!({"see": {}}), "names what it acts on"), (json!({"keys": []}), "names what it may use"), (json!({"see": {"ball": "red"}}), "no color"), (json!({"see": {"a b": "#fff"}}), "cannot be a name")] {
            assert!(order(extra).err().is_some_and(|e| e.contains(says)), "{says}");
        }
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
