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

/// Something in motion shows itself within this time, and in so many pictures
/// where a page draws slowly: it is waited for them once one has come.
const GLANCE: Duration = Duration::from_millis(260);
const ENOUGH: usize = 5;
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

/// What moves at up to four moments of these pictures, the last one first.
fn moving(frames: &Frames) -> Vec<(Moves, (i32, i32))> {
    let (Some(first), Some(last)) = (frames.first(), frames.last()) else { return Vec::new() };
    let span = last.0 - first.0;
    let times = if span < 0.6 { 1 } else { 4 };
    let read = |(t, data): &(f64, Arc<String>)| {
        let p = crate::browser::stream::frames::decode_frame(data).ok()?;
        Some((*t, Picture { w: p.width(), h: p.height(), rgb: p.into_raw() }.within(SIDE)))
    };
    (0..times).filter_map(|k| {
        let end = last.0 - span * k as f64 / times as f64;
        let part: Vec<&(f64, Arc<String>)> = frames.iter().filter(|f| (end - 0.3..=end).contains(&f.0)).collect();
        // Four of them, evenly.
        let picks: std::collections::BTreeSet<usize> = (0..4).map(|i| i * part.len().saturating_sub(1) / 3).collect();
        let pictures: Vec<(f64, Picture)> = picks.into_iter().filter_map(|i| read(part.get(i)?)).collect();
        let area = pictures.last().map(|p| (p.1.w as i32, p.1.h as i32))?;
        let all: Vec<(f64, &Picture)> = pictures.iter().map(|(t, p)| (*t, p)).collect();
        let seen = moves::seen(&all, Rect::new(0, 0, area.0, area.1));
        seen.any().then_some((seen, area))
    }).collect()
}

/// An order for a first try at what comes, and how fast that is: by its color,
/// in the strip it comes along, for the thing it comes to. It acts only on
/// what is seen to come, once for each, and does nothing about the rest. None
/// where it is not known what comes to what: then more has to be seen first.
fn first_order(m: &Moves, (w, h): (i32, i32), keys: &[&str], start: Option<&str>) -> Option<(f64, Value)> {
    let quick: Vec<&Mover> = m.movers.iter().filter(|o| o.speed.is_some_and(|s| s.0.hypot(s.1) >= QUICK)).collect();
    // Edges and specks only where there is nothing larger.
    let large = |o: &&Mover| o.rect.w.min(o.rect.h) >= 8;
    let quick: Vec<&Mover> = if quick.iter().any(large) { quick.into_iter().filter(large).collect() } else { quick };
    let like = |a: &Mover, b: &Mover| (0..3).map(|c| a.color[c].abs_diff(b.color[c]) as u32).sum::<u32>() < 60;
    let one = quick.iter().max_by_key(|a| (quick.iter().filter(|b| like(a, b)).count(), a.n))?;
    let (vx, vy) = one.speed?;
    let across = vx.abs() >= vy.abs();
    let strip = quick.iter().filter(|b| like(one, b)).fold(Rect::default(), |a, o| a.join(&o.rect));
    let whole = Rect::new(0, 0, w, h);
    let strip = if across { Rect::new(0, strip.y - 12, w, strip.h + 24) } else { Rect::new(strip.x - 40, 0, strip.w + 80, h) }.meet(&whole);
    // What it comes to: the largest thing on its way that stays where it is,
    // with all that belongs to it, such as the legs it runs with.
    let stands: Vec<Rect> = m.still.iter().map(|s| s.rect).chain(m.stirs.iter().copied()).filter(|r| r.w * 3 < w && r.h * 3 < h).collect();
    let on = |r: &Rect| {
        let ((x, y), (ox, oy)) = (r.center(), one.rect.center());
        if across { (x - ox) as f64 * vx > 0.0 } else { (y - oy) as f64 * vy > 0.0 }
    };
    let mut me = *stands.iter().filter(|r| r.area() >= 60 && on(r) && (!across || !r.meet(&strip).empty())).max_by_key(|r| r.area())?;
    for _ in 0..stands.len() {
        let near = Rect::new(me.x - 6, me.y - 6, me.w + 12, me.h + 12);
        me = stands.iter().filter(|r| !r.meet(&near).empty()).fold(me, |a, r| a.join(r));
    }
    let [r, g, b] = one.color;
    let color = format!("#{r:02x}{g:02x}{b:02x}");
    // Whatever goes that way comes, also far slower than it was seen: many
    // games slow down with the machine. What stands or goes back does not,
    // nor do the bits of the ground that go along with it.
    let comes = if across { ("vx", vx, "h") } else { ("vy", vy, "w") };
    let small = quick.iter().filter(|b| like(one, b)).map(|b| if across { b.rect.h } else { b.rect.w }).min().unwrap_or(0) / 2;
    let comes = format!("it.filter(i => i.{} {} {:.0} && i.{} > {small})", comes.0, if comes.1 < 0.0 { "<" } else { ">" }, comes.1 / 10.0, comes.2);
    let mut order = if across {
        let key = ["space", "up", "enter"].into_iter().find(|k| keys.contains(k)).or(start).unwrap_or("space");
        // Only what is still to come to it, and nothing of itself.
        let right = me.x + me.w + 4;
        let to = if vx < 0.0 { Rect::new(right, strip.y, w - right, strip.h) } else { Rect::new(0, strip.y, me.x - 4, strip.h) };
        if to.empty() {
            return None;
        }
        json!({"action": "play", "order": format!("press {key} once for each that comes, just before it is here"), "see": {"it*": color}, "region": [to.x, to.y, to.w, to.h], "keys": key,
            "code": format!("const me = {{x:{}, y:{}, w:{}, h:{}}}; const n = first({comes}, me); if (due(n) && state.did !== n.id) {{ state.did = n.id; press(\"{key}\") }}", me.center().0, me.center().1, me.w, me.h)})
    } else {
        json!({"action": "play", "order": "be where the next one comes", "see": {"me?": [me.x, me.y, me.w, me.h], "it*": color}, "keys": "left right",
            "code": format!("follow(me, first({comes}, me), \"left\", \"right\")")})
    };
    let all = order.as_object_mut()?;
    all.insert("sudden".into(), json!(true));
    if let Some(start) = start {
        all.insert("start".into(), json!(start));
    }
    Some((vx.hypot(vy), order))
}

/// In words, what these pictures show, and the call that begins with it.
/// `keys`: those the page speaks of, where it draws and takes any. `start`:
/// the key that set it going. `else_`: what there is to say without an order.
pub(super) fn told(frames: &Frames, lead: &str, keys: Option<&[&str]>, start: Option<&str>, else_: &str) -> Option<String> {
    let all = moving(frames);
    let mut out = format!("{lead} {}", all.first()?.0.said().trim_end());
    // Of several moments the one of middling speed: in the one where a round
    // ends all stands still, and in another two things may look like one.
    let mut orders: Vec<(f64, Value)> = keys.map(|keys| all.iter().filter_map(|(m, area)| first_order(m, *area, keys, start)).collect()).unwrap_or_default();
    orders.sort_by(|a, b| a.0.total_cmp(&b.0));
    match orders.get(orders.len() / 2) {
        Some((_, order)) => out.push_str(&format!("\nHands quick enough for it: an order, run for every new picture while you think. A first try, made from colors and places alone; how it goes tells what the next one has to do better:\n{order}")),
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
        // One picture alone may be the first of many, or the only one.
        let most = |n: usize| match n { 0 => GLANCE, 1 => GLANCE * 2, n if n < ENOUGH => FIRST, _ => GLANCE };
        if guard.acquire().await.is_ok() {
            store.wait_frame_after(seen, FIRST).await;
            let from = Instant::now();
            while from.elapsed() < most(out.len()) {
                if let Some(f) = store.frame().filter(|f| f.id > seen) {
                    seen = f.id;
                    out.push((f.ts, f.data));
                }
                store.wait_frame_after(seen, most(out.len()).saturating_sub(from.elapsed())).await;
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
    fn the_first_order_acts_on_what_comes_and_on_nothing_else() {
        // Things come from the right to one whose legs move in place.
        let m = Moves {
            movers: vec![mover(400, 100, 20, 40, (-360.0, 0.0)), mover(560, 104, 30, 36, (-350.0, 0.0)), mover(300, 150, 12, 2, (-360.0, 0.0))],
            still: vec![mover(40, 90, 30, 34, (0.0, 0.0)), mover(0, 146, 800, 2, (0.0, 0.0))],
            stirs: vec![Rect::new(42, 124, 8, 8)],
            ..Moves::default()
        };
        let (speed, o) = first_order(&m, (800, 300), &["space"], Some("space")).unwrap();
        assert_eq!((&o["action"], &o["see"], &o["keys"], &o["start"]), (&json!("play"), &json!({"it*": "#535353"}), &json!("space"), &json!("space")));
        assert_eq!(o["region"], json!([74, 88, 726, 64]), "right of all of it: {o}");
        let code = o["code"].as_str().unwrap();
        assert!(speed >= 350.0 && code.contains("const me = {x:55, y:111, w:30, h:42}") && code.contains("i.vx < -3"), "{o}");
        // Things fall, and something stands below.
        let falls = Moves { movers: vec![mover(200, 40, 16, 16, (0.0, 170.0))], still: vec![mover(300, 390, 80, 12, (0.0, 0.0))], ..Moves::default() };
        let (_, o) = first_order(&falls, (600, 420), &["left", "right"], None).unwrap();
        assert_eq!((&o["see"]["me?"], &o["keys"]), (&json!([300, 390, 80, 12]), &json!("left right")));
        // Whatever it is, the hands can read it.
        meccha_desk::order::Order::new(&o, &Picture::new(600, 420), Rect::new(0, 0, 600, 420)).unwrap();
        // Nothing comes, or it comes to nothing: no order.
        assert!(first_order(&Moves::default(), (600, 420), &[], None).is_none());
        assert!(first_order(&Moves { still: Vec::new(), ..falls }, (600, 420), &[], None).is_none());
    }
}
