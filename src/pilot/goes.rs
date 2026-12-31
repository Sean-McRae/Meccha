//! What goes on by itself in a page, said at the first look at it.
//!
//! The text of a page does not say that something moves in it: a game, a
//! simulation, a live chart look like any other page then, and whoever reads
//! only the text goes on to read the code. So where a page has a canvas or a
//! video, or does not come to rest, a few of its pictures are looked at
//! once ([`meccha_desk::moves`]), and the answer says what moves and gives one
//! call, ready to send, that begins to do something about it. The call is a
//! first try and no plan: what comes of it is for the agent to judge.

use super::*;
use crate::browser::stream::{screencast::ConsumerGuard, stream_state};
use meccha_desk::moves::{self, Mover, Moves};
use meccha_desk::{Picture, Rect};

/// Something in motion shows itself within this time.
const GLANCE: Duration = Duration::from_millis(260);
const FIRST: Duration = Duration::from_secs(1);
/// Slower than this, in pixels a second, nobody needs quick hands for it.
const QUICK: f64 = 30.0;
/// An order's places are pixels of a picture no larger than this.
const SIDE: u32 = 1_568;

pub(super) type Frames = Vec<(f64, Arc<String>)>;

/// The keys a page speaks of, by the names orders have for them.
pub(super) fn keys_named(text: &str) -> Vec<&'static str> {
    let low = text.to_lowercase();
    let words: Vec<&str> = low.split(|c: char| !c.is_alphanumeric()).collect();
    let has = |all: &[&str]| words.iter().any(|w| all.contains(w));
    let mut out = Vec::new();
    if has(&["space", "spacebar"]) {
        out.push("space");
    }
    if has(&["enter"]) {
        out.push("enter");
    }
    let arrows = has(&["arrow", "arrows", "cursor"]);
    for key in ["left", "right", "up", "down"] {
        if arrows && (has(&[key]) || !has(&["left", "right", "up", "down"])) {
            out.push(key);
        }
    }
    out
}

/// What moves in the last of these pictures that show any motion.
fn moving(frames: &Frames) -> Option<(Moves, (i32, i32))> {
    let mut end = frames.len();
    for _ in 0..4 {
        let last = frames[..end].last()?.0;
        let from = frames[..end].iter().position(|f| last - f.0 <= 0.3)?;
        // Four of them, evenly.
        let part = &frames[from..end];
        let picks: std::collections::BTreeSet<usize> = (0..4).map(|i| i * (part.len() - 1) / 3).collect();
        let read = |(t, data): &(f64, Arc<String>)| {
            let p = crate::browser::stream::frames::decode_frame(data).ok()?;
            Some((*t, Picture { w: p.width(), h: p.height(), rgb: p.into_raw() }.within(SIDE)))
        };
        let pictures: Vec<(f64, Picture)> = picks.into_iter().filter_map(|i| read(&part[i])).collect();
        let area = pictures.last().map(|p| (p.1.w as i32, p.1.h as i32))?;
        let all: Vec<(f64, &Picture)> = pictures.iter().map(|(t, p)| (*t, p)).collect();
        let seen = moves::seen(&all, Rect::new(0, 0, area.0, area.1));
        if seen.any() {
            return Some((seen, area));
        }
        end = frames[..end].iter().position(|f| last - f.0 <= 1.0).filter(|i| *i > 1)?;
    }
    None
}

/// An order for a first try at what comes: by its color, in the strip it comes
/// along, with the thing it comes to where one stands there.
fn first_order(m: &Moves, (w, h): (i32, i32), keys: &[&str], start: Option<&str>) -> Option<Value> {
    let quick: Vec<&Mover> = m.movers.iter().filter(|o| o.speed.is_some_and(|s| s.0.hypot(s.1) >= QUICK)).collect();
    // Edges and specks only where there is nothing larger.
    let large = |o: &&Mover| o.rect.w.min(o.rect.h) >= 8;
    let quick: Vec<&Mover> = if quick.iter().any(large) { quick.into_iter().filter(large).collect() } else { quick };
    let like = |a: &Mover, b: &Mover| (0..3).map(|c| a.color[c].abs_diff(b.color[c]) as u32).sum::<u32>() < 60;
    let one = quick.iter().max_by_key(|a| (quick.iter().filter(|b| like(a, b)).count(), a.n))?;
    let kind: Vec<&&Mover> = quick.iter().filter(|b| like(one, b)).collect();
    let (vx, vy) = one.speed?;
    let across = vx.abs() >= vy.abs();
    let strip = kind.iter().fold(Rect::default(), |a, o| a.join(&o.rect));
    let whole = Rect::new(0, 0, w, h);
    let strip = if across { Rect::new(0, strip.y - 12, w, strip.h + 24) } else { Rect::new(strip.x - 40, 0, strip.w + 80, h) }.meet(&whole);
    // What it comes to: the farthest on its way.
    let on = |r: &Rect| {
        let (x, y) = r.center();
        if across { (x as f64 - one.rect.center().0 as f64) * vx.signum() } else { (y as f64 - one.rect.center().1 as f64) * vy.signum() }
    };
    let stands = m.still.iter().map(|s| s.rect).chain(m.stirs.iter().copied());
    let fits = |r: &Rect| r.area() >= 60 && r.area() * 20 < whole.area() && (!across || !r.meet(&strip).empty()) && on(r) > 0.0;
    let me = stands.filter(fits).max_by(|a, b| on(a).total_cmp(&on(b)));
    let key = ["space", "up", "enter"].into_iter().find(|k| keys.contains(k)).unwrap_or("space");
    let [r, g, b] = one.color;
    let color = format!("#{r:02x}{g:02x}{b:02x}");
    let mut order = match (me, across) {
        (Some(me), true) => {
            // Only what is still to come to it.
            let to = if vx < 0.0 { Rect::new(me.x + me.w, strip.y, w - me.x - me.w, strip.h) } else { Rect::new(0, strip.y, me.x, strip.h) };
            json!({"action": "play", "order": format!("press {key} when something reaches me"), "see": {"it*": color}, "region": [to.x, to.y, to.w, to.h], "keys": key,
                "code": format!("const me = {{x:{}, y:{}, w:{}, h:{}}}; const n = first(it, me); if (n && n.in < 0.12) press(\"{key}\")", me.center().0, me.center().1, me.w, me.h)})
        }
        (Some(me), false) => json!({"action": "play", "order": "go under what comes first", "see": {"me?": [me.x, me.y, me.w, me.h], "it*": color}, "keys": "left right",
            "code": "follow(me, first(it, me), \"left\", \"right\")"}),
        (None, _) => json!({"action": "play", "order": "see what comes and what the key does", "see": {"it*": color}, "region": [strip.x, strip.y, strip.w, strip.h], "keys": key,
            "code": format!("if (!state.did) {{ state.did = 1; press(\"{key}\") }} const n = it.find(i => i.age > 0.1); if (n) log(n.x, n.y, n.vx, n.vy)")}),
    };
    let all = order.as_object_mut()?;
    all.insert("sudden".into(), json!(true));
    if let Some(start) = start {
        all.insert("start".into(), json!(start));
    }
    Some(order)
}

/// In words, what these pictures show, and the call that begins with it.
/// `keys`: those the page speaks of, where it draws and takes any. `start`:
/// the key that set it going. `else_`: what there is to say without an order.
pub(super) fn told(frames: &Frames, lead: &str, keys: Option<&[&str]>, start: Option<&str>, else_: &str) -> Option<String> {
    let (seen, area) = moving(frames)?;
    let mut out = format!("{lead} {}", seen.said().trim_end());
    match keys.and_then(|keys| first_order(&seen, area, keys, start)) {
        Some(order) => out.push_str(&format!("\nHands quick enough for it: an order, run for every new picture while you think. Send this as a first try; how it went tells what the next one has to do better:\n{order}")),
        None if else_.is_empty() => {}
        None => out.push_str(&format!("\n{else_}")),
    }
    Some(out)
}

impl Drive<'_> {
    /// A few pictures in a row, as the page draws them.
    async fn glance(&self) -> Frames {
        let store = &stream_state(self.state).frames;
        let mut seen = store.frame().map_or(0, |f| f.id);
        let guard = ConsumerGuard::new(self.state).await;
        let mut out = Frames::new();
        if guard.acquire().await.is_ok() {
            store.wait_frame_after(seen, FIRST).await;
            let from = Instant::now();
            while from.elapsed() < GLANCE {
                if let Some(f) = store.frame().filter(|f| f.id > seen) {
                    seen = f.id;
                    out.push((f.ts, f.data));
                }
                store.wait_frame_after(seen, GLANCE.saturating_sub(from.elapsed())).await;
            }
        }
        guard.release().await;
        out
    }

    /// At the first look at a document: what goes on in it, if anything may.
    pub(super) async fn goes(&self, v: &View, restless: bool) -> Option<String> {
        let target = self.inst.focused_target()?;
        if !(v.pictures || restless) || self.tab(&target).glanced == v.document {
            return None;
        }
        self.update(&target, |t| t.glanced = v.document.clone());
        let frames = self.glance().await;
        let text: String = v.lines.iter().map(|l| l.show() + "\n").collect();
        let (keys, drawn) = (keys_named(&text), v.pictures && v.takes_keys);
        let shows = r#"{"action":"play","seconds":3} shows how, in timed pictures."#.to_string() + if v.takes_keys { r#" {"action":"play"} tells how your hands can follow it."# } else { "" };
        let said = tokio::task::spawn_blocking(move || told(&frames, "It goes on by itself.", drawn.then_some(keys.as_slice()), None, &shows)).await.ok().flatten();
        // At rest: whether a key sets it going shows when it is pressed.
        said.or_else(|| {
            let key = match keys_named(&text).first() {
                Some(&"space") => "space",
                Some(&"enter") => "Enter",
                Some(_) => "ArrowRight",
                None => return drawn.then(|| "It draws itself and takes keys. What a key does shows by pressing it: {\"action\":\"play\",\"steps\":[{\"action\":\"key_press\",\"key\":\"ArrowRight\"}],\"seconds\":2}".to_string()),
            };
            drawn.then(|| format!("It draws itself and takes keys, and nothing moves yet. What then moves shows by pressing one: {}", json!({"action": "play", "steps": [{"action": "key_press", "key": key}], "seconds": 2})))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mover(x: i32, y: i32, w: i32, h: i32, speed: (f64, f64)) -> Mover {
        Mover { rect: Rect::new(x, y, w, h), color: [83, 83, 83], n: (w * h) as usize, speed: Some(speed), grow: 0.0 }
    }

    #[test]
    fn the_keys_a_page_speaks_of_are_known() {
        assert_eq!(keys_named("# Press Space to start"), ["space"]);
        assert_eq!(keys_named("Left and right arrow keys move it"), ["left", "right"]);
        assert_eq!(keys_named("Use the arrow keys, Enter shoots"), ["enter", "left", "right", "up", "down"]);
        assert!(keys_named("What is left of the week").is_empty());
    }

    #[test]
    fn the_first_order_waits_where_things_come_to() {
        // Things come from the right to one whose legs move in place.
        let m = Moves { movers: vec![mover(400, 100, 20, 40, (-360.0, 0.0)), mover(560, 104, 30, 36, (-350.0, 0.0)), mover(300, 150, 12, 2, (-360.0, 0.0))], stirs: vec![Rect::new(40, 120, 30, 20)], ..Moves::default() };
        let o = first_order(&m, (800, 300), &["space"], Some("space")).unwrap();
        assert_eq!((&o["action"], &o["see"], &o["keys"], &o["start"]), (&json!("play"), &json!({"it*": "#535353"}), &json!("space"), &json!("space")));
        assert_eq!(o["region"], json!([70, 88, 730, 64]), "right of it, and not the ground");
        assert!(o["code"].as_str().unwrap().contains("const me = {x:55, y:130, w:30, h:20}"), "{o}");
        // Things fall, and something stands below.
        let m = Moves { movers: vec![mover(200, 40, 16, 16, (0.0, 170.0))], still: vec![mover(300, 390, 80, 12, (0.0, 0.0))], ..Moves::default() };
        let o = first_order(&m, (600, 420), &["left", "right"], None).unwrap();
        assert_eq!((&o["see"]["me?"], &o["keys"]), (&json!([300, 390, 80, 12]), &json!("left right")));
        assert!(first_order(&Moves::default(), (600, 420), &[], None).is_none());
        // Whatever it is, the hands can read it.
        let base = Picture::new(600, 420);
        meccha_desk::order::Order::new(&o, &base, Rect::new(0, 0, 600, 420)).unwrap();
    }
}
