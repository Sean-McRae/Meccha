//! A place in a picture is how the agent says what it means; what it means is
//! the thing that was there. A list may have gone on since: then that thing is
//! looked for in the window as it is now, by the look of its row in that very
//! picture, and by its words from the program. Only when it is there exactly
//! once it is taken. Nothing has to be read for that when a picture is taken,
//! and no time lies between a picture and what it is said to show.

use super::same::{row_known, tells};
use super::*;
use crate::view::{says, ROWS};
use std::collections::BTreeSet;

/// What a place of a picture means now.
pub(super) enum Meant {
    /// What is at that place, as far as this can tell.
    Here,
    Line(Box<Line>),
    /// Nothing that has a name; the line it was in.
    Spot(Spot),
}

/// What it is, its name, and the words it stands with.
type What = (String, String, String);

fn what(l: &Line) -> What {
    (l.role.clone(), l.name.clone(), tells(l).to_string())
}

/// Which of several alike stood where when a picture was taken. A program
/// says where a row is now before it has drawn it there: then a new place and
/// an old drawing look like a match, and the row that has just moved in would
/// be taken for the one that was seen. What was noted then tells them apart.
#[derive(Clone, Default)]
pub(super) struct Names {
    all: Vec<(Rect, What)>,
    /// Nothing moved while it was noted.
    sure: bool,
}

impl Names {
    /// Whether this is what stood at that place of the desktop then. None:
    /// that is not known.
    fn had(&self, (x, y): (i32, i32), l: &Line) -> Option<bool> {
        let mut there = self.all.iter().filter(|n| n.0.holds(x, y)).peekable();
        there.peek()?;
        let is = what(l);
        if there.any(|n| n.1 == is) {
            return Some(true);
        }
        self.sure.then_some(false)
    }
}

/// A picture the agent has seen, and the pixel of it that it named.
pub(super) struct Then {
    names: Names,
    number: u32,
    taken: Instant,
    picture: Picture,
    frame: Frame,
    at: (i32, i32),
}

/// A line of a picture without a name, and where it is now.
pub(super) struct Spot {
    then: Then,
    part: Rect,
    off: i32,
    /// Its place on the desktop.
    pub(super) at: (i32, i32),
}

/// A window as it is now, in the scale of an older picture of it.
struct Now {
    picture: Picture,
    area: Rect,
    k: f64,
    /// Where it shows what has not moved, against that picture.
    still: (i32, i32),
}

/// One that lay at the place, by the look of its words.
struct Hit {
    line: Line,
    head: Rect,
    /// So many pixels of the desktop further down now.
    down: i32,
    off: Off,
    /// All of its row looks as it did, not its words only.
    whole: bool,
}

/// Whether two pictures show the same at two places.
fn alike_at(a: &Picture, part: Rect, b: &Picture, (x, y): (i32, i32)) -> bool {
    let fits = |p: &Picture, r: Rect| r.x >= 0 && r.y >= 0 && r.x + r.w <= p.w as i32 && r.y + r.h <= p.h as i32;
    if part.empty() || !fits(a, part) || !fits(b, Rect::new(x, y, part.w, part.h)) {
        return false;
    }
    let row = |p: &Picture, x: i32, y: i32| (y as usize * p.w as usize + x as usize) * 3;
    let n = part.w as usize * 3;
    (0..part.h).all(|i| {
        let (at, to) = (row(a, part.x, part.y + i), row(b, x, y + i));
        let (one, two) = (&a.rgb[at..at + n], &b.rgb[to..to + n]);
        one == two || one.iter().zip(two).all(|(a, b)| a.abs_diff(*b) <= 12)
    })
}

/// Where else, up or down, a picture shows what another shows at `part`, or
/// that it does there too: so many pixels further down.
fn lies_in(was: &Picture, part: Rect, now: &Picture) -> Vec<i32> {
    (0..=now.h as i32 - part.h).filter(|to| alike_at(was, part, now, (part.x, *to))).map(|to| to - part.y).collect()
}

/// The line of a picture around a pixel, so far to both sides, without the
/// frame and what scrolls at the edge. None: there is nothing to tell it by.
fn line_at(p: &Picture, (x, y): (i32, i32), half: i32, k: f64) -> Option<Rect> {
    let px = |n: i32| (n as f64 * k).round() as i32;
    let (from, to) = ((x - px(half)).max(px(24)), x.saturating_add(px(half)).min(p.w as i32 - px(24)));
    let part = Rect::new(from, y - px(8), to - from, px(16));
    (part.y >= 0 && part.y + part.h <= p.h as i32 && !part.empty() && !p.cut(part).plain()).then_some(part)
}

/// How far to both sides: all across, then less of it, as beside a list there
/// may be what does not go on.
const ACROSS: [i32; 3] = [100_000, 300, 150];

/// So wide at most is the frame of a window at its sides.
const FRAME: i32 = 8;

/// So long at most is noted what stands where in a picture.
const NOTING: Duration = Duration::from_millis(150);

/// How a note begins that tells where the thing of a picture is now.
const SHOWED: &str = "in picture";

/// How far apart two rows of the same look lie, in pixels of a picture.
type Off = (i32, i32);

/// Where the picture `was` shows what `now` shows at `head`, so that the
/// control `body` beside it lay over the pixel `at`. It may have gone up or
/// down, and so far to the side as `aside` says.
fn shown_before(now: &Picture, head: Rect, body: Rect, was: &Picture, at: (i32, i32), aside: &[i32]) -> Option<Off> {
    let ys = at.1 - (body.y + body.h - 1)..=at.1 - body.y;
    aside
        .iter()
        .filter(|dx| (body.x + **dx..body.x + body.w + **dx).contains(&at.0))
        .find_map(|dx| ys.clone().find(|dy| alike_at(now, head, was, (head.x + dx, head.y + dy))).map(|dy| (*dx, dy)))
}

/// A place on the desktop as pixels of a picture of `area`, `k` for each.
fn pixels(r: Rect, area: Rect, k: f64) -> Rect {
    let at = |n: i32| (n as f64 * k).round() as i32;
    Rect::new(at(r.x - area.x), at(r.y - area.y), at(r.w), at(r.h))
}

fn further(down: i32) -> String {
    match down {
        0 => "still there".into(),
        d => format!("{} px further {} now", d.abs(), if d > 0 { "down" } else { "up" }),
    }
}

impl Hands {
    fn then(&mut self, session: &str, step: &Value) -> Result<Option<Then>> {
        let Some((x, y)) = pixel(step, (&["target", "index", "element", "on"], "x", "y")) else { return Ok(None) };
        let Some(number) = self.base(session, step)?.map(|b| b.0) else { return Ok(None) };
        let Some(shot) = self.session(session).shots.iter().find(|s| s.number == number) else { return Ok(None) };
        let picture = shot.whole.as_ref().unwrap_or(&shot.picture).clone();
        let (kx, ky) = (picture.w as f64 / shot.frame.w.max(1) as f64, picture.h as f64 / shot.frame.h.max(1) as f64);
        let at = (((x + 0.5) * kx) as i32, ((y + 0.5) * ky) as i32);
        Ok(Some(Then { names: shot.names.clone(), number, taken: shot.at, picture, frame: shot.frame.clone(), at }))
    }

    /// Which of several alike stand where now, for a picture just taken: only
    /// in a window that goes on by itself, of the rows that were read last.
    pub(super) fn names(&mut self, w: &Window) -> Names {
        if !self.goes_on(w) {
            return Names::default();
        }
        let rows: Vec<Line> = self.paces.get(&w.id).map(|p| p.rows.iter().filter(|l| row_known(l) && !l.away).cloned().collect()).unwrap_or_default();
        let (began, mut first, mut names) = (Instant::now(), None, Names { all: Vec::new(), sure: true });
        for l in &rows {
            if began.elapsed() > NOTING {
                names.sure = false;
                break;
            }
            let Ok(now) = self.placed(l) else { return Names::default() };
            let Some((now, _)) = now.filter(|n| !n.0.rect.meet(&w.rect).empty()) else { continue };
            first.get_or_insert_with(|| (l.clone(), now.rect, what(&now)));
            names.all.push((now.rect, what(&now)));
        }
        if let Some((l, r, was)) = first {
            names.sure &= self.placed(&l).ok().flatten().is_some_and(|(o, _)| o.rect == r && what(&o) == was);
        }
        names
    }

    /// Whether this stood at the place that is meant when its picture was
    /// taken. None: that is not known.
    fn stood_there(then: &Then, l: &Line) -> Option<bool> {
        let k = then.picture.w as f64 / then.frame.area.w.max(1) as f64;
        then.names.had((then.frame.area.x + (then.at.0 as f64 / k) as i32, then.frame.area.y + (then.at.1 as f64 / k) as i32), l)
    }

    /// The same as it is now. None: they do not compare.
    fn now_like(&mut self, then: &Then, w: &Window) -> Result<Option<Now>> {
        let from = then.frame.area;
        let (picture, area, moved) = if let Some((_, was)) = then.frame.window {
            let all = self.desk.windows()?;
            let Some(w) = all.iter().find(|o| o.id == w.id).cloned() else { return Ok(None) };
            let (p, area) = self.window_picture(&w, &all)?;
            (p, area, (area.x - w.rect.x - from.x + was.x, area.y - w.rect.y - from.y + was.y))
        } else {
            (self.desk.capture(from)?, from, (0, 0))
        };
        let of = |p: &Picture, r: &Rect| p.w as f64 / r.w.max(1) as f64;
        let k = of(&then.picture, &from);
        let times = k / of(&picture, &area).max(0.01);
        if times < 0.99 || (times - times.round()).abs() > 0.01 {
            return Ok(None);
        }
        let px = |n: i32| (n as f64 * k).round() as i32;
        Ok(Some(Now { picture: picture.larger(times.round() as u32), area, k, still: (px(moved.0), px(moved.1)) }))
    }

    /// One of several alike as it is now, with the words it stands with now,
    /// and where those are.
    fn placed(&mut self, l: &Line) -> Result<Option<(Line, Rect)>> {
        let Some(n) = self.desk.node(&l.node)?.filter(|n| !n.away && !n.rect.empty()) else { return Ok(None) };
        let row = ROWS.contains(&l.role.as_str());
        let (words, head) = if row {
            (squash(&n.name), n.rect)
        } else {
            let Some(h) = self.desk.node(&l.head)?.filter(|h| !h.away && !h.rect.empty()) else { return Ok(None) };
            (says(&h), h.rect)
        };
        if words.is_empty() {
            return Ok(None);
        }
        let mut now = Line { rect: n.rect, disabled: n.disabled, away: false, ..l.clone() };
        if words != tells(l) {
            if row { now.name = words } else { now.with = vec![words] }
        }
        Ok(Some((now, head)))
    }

    /// Which of these lay at the place of the picture, as it looks now.
    fn hits(then: &Then, now: &Now, there: &[(Line, Rect)]) -> Vec<Hit> {
        let mut out = Vec::new();
        // From column to column, where they lie beside each other.
        let columns: BTreeSet<i32> = there.iter().map(|t| pixels(t.1, now.area, now.k).x).collect();
        for (line, head) in there {
            // Room at both ends: "Request 3" is not the start of "Request 39".
            // The frame of a window lets what is behind it shine through, which
            // is another thing further down.
            let inner = Rect::new(now.area.x + FRAME, now.area.y, now.area.w - 2 * FRAME, now.area.h);
            let part = Rect::new(head.x - head.h, head.y, head.w + 2 * head.h, head.h).meet(&inner).join(&head.meet(&now.area));
            let body = pixels(line.rect, now.area, now.k);
            let look = pixels(part, now.area, now.k);
            if now.picture.cut(look).plain() {
                continue;
            }
            let from = pixels(*head, now.area, now.k).x;
            let aside: Vec<i32> = std::iter::once(from).chain(columns.iter().copied().filter(|x| *x != from)).map(|x| x - from + now.still.0).collect();
            let Some((dx, dy)) = shown_before(&now.picture, look, body, &then.picture, then.at, &aside) else { continue };
            // From its words to the control, which itself may look pressed.
            let to = if line.rect.x >= head.x + head.w { line.rect.x } else { line.rect.x + line.rect.w };
            let between = if line.rect.x < head.x + head.w && to > head.x { Rect::default() } else { Rect::new(to.min(head.x), head.y, (to - head.x).abs(), head.h) };
            let row = pixels(part.join(&between.meet(&now.area)), now.area, now.k);
            let whole = alike_at(&now.picture, row, &then.picture, (row.x + dx, row.y + dy));
            out.push(Hit { line: line.clone(), head: *head, down: ((now.still.1 - dy) as f64 / now.k).round() as i32, off: (dx, dy), whole });
        }
        out
    }

    /// What the agent means by a place of a picture, in a window that goes on
    /// by itself. An error: it is not there any more, or cannot be told.
    pub(super) fn means(&mut self, run: &mut Run, step: &Value, w: &Window) -> Result<Meant> {
        let shifted = self.paces.get_mut(&w.id).is_some_and(|p| std::mem::take(&mut p.shifted));
        let known = |h: &Self| -> Vec<Line> { h.paces.get(&w.id).map(|p| p.rows.iter().filter(|l| row_known(l) && !l.away).cloned().collect()).unwrap_or_default() };
        let rows = known(&*self);
        let goes = shifted || self.goes_on(w);
        if !goes && rows.is_empty() {
            return Ok(Meant::Here);
        }
        let session = run.ask.session.clone();
        let Some(then) = self.then(&session, step)?.filter(|t| t.frame.window.is_none_or(|f| f.0 == w.id)) else { return Ok(Meant::Here) };
        // Those that are looked at once more, and whether it never stood
        // still for long enough.
        let (mut maybe, mut restless): (Vec<Hit>, bool) = (Vec::new(), false);
        // First the one that lies where that line of the picture is now, then
        // among the rows that were read last, and only then all is read.
        let (near, off) = self.near(&then, w, &rows)?;
        if !goes && (near.is_empty() || off == Some(0)) {
            return Ok(Meant::Here);
        }
        // It is not to be seen, and all it can be was read since.
        let gone = off.is_none() && self.read_since(w.id, then.taken);
        for (first, read) in [(true, false), (false, false), (false, true)] {
            if read {
                if gone {
                    break;
                }
                self.look(&session, w)?;
            }
            let rows = if first { near.clone() } else { known(&*self) };
            if rows.is_empty() {
                if read {
                    return Ok(Meant::Here);
                }
                continue;
            }
            // The picture and the places of the rows have to be of one moment.
            let (mut before, mut other): (Option<(String, What, i32)>, Option<Line>) = (None, None);
            for _ in 0..5 {
                self.check(run)?;
                (restless, other) = (true, None);
                let mut there = Vec::new();
                for l in &rows {
                    there.extend(self.placed(l)?);
                }
                let Some(now) = self.now_like(&then, w)? else { return Ok(Meant::Here) };
                let hits = Self::hits(&then, &now, &there);
                let mut stood = true;
                let few: Vec<(&Line, Rect)> = if hits.is_empty() { there.iter().map(|t| (&t.0, t.1)).collect() } else { hits.iter().map(|h| (&h.line, h.head)).collect() };
                for (l, head) in few {
                    stood &= self.placed(l)?.is_some_and(|(o, h)| h == head && o.rect == l.rect && tells(&o) == tells(l));
                    if !stood {
                        break;
                    }
                }
                if !stood {
                    continue;
                }
                restless = false;
                // What lies behind the edge of its list is not to be seen.
                let mut seen = Vec::new();
                for h in hits {
                    let (x, y) = h.line.rect.center();
                    if self.is_there(w, x, y, Some(&h.line)) != Some(false) {
                        seen.push(h);
                    }
                }
                // A button lies in its row: the smaller one is meant.
                seen.sort_by_key(|h| h.line.rect.area());
                let mut offs = HashSet::new();
                seen.retain(|h| offs.insert(h.off));
                // Those of one name and with the same words cannot be told
                // apart later on.
                let like = |a: &Line, b: &Line| a.role == b.role && a.name == b.name && tells(a) == tells(b);
                let mut twice = seen.len() > 1 || seen.iter().any(|h| there.iter().filter(|o| like(&o.0, &h.line)).count() > 1);
                if let Some(h) = seen.first().filter(|_| first && !twice) {
                    // Those that were like it when they were read are asked too.
                    for o in known(&*self).iter().filter(|o| o.node != h.line.node && like(o, &h.line)) {
                        twice |= self.placed(o)?.is_some_and(|(o, _)| like(&o, &h.line));
                    }
                }
                maybe = seen;
                if let Some(h) = maybe.first().filter(|h| h.whole && !twice) {
                    let l = h.line.clone();
                    match Self::stood_there(&then, &l) {
                        Some(true) => {}
                        // It is where that one was, and not drawn there yet.
                        Some(false) => {
                            (restless, other) = (true, Some(l));
                            continue;
                        }
                        // Nobody noted it: a second look has to say the same.
                        None => {
                            let is = (l.node.clone(), what(&l), h.down);
                            if before.as_ref() != Some(&is) {
                                (restless, before) = (true, Some(is));
                                continue;
                            }
                        }
                    }
                    if h.down != 0 {
                        // It may be tried several times.
                        run.notes.retain(|n| !n.starts_with(SHOWED));
                        run.notes.push(format!("{SHOWED} {} it lay at that place; it is {}", then.number, further(h.down)));
                        self.found_going(&session, step, w);
                    }
                    self.is_now(&session, w, &l);
                    return Ok(Meant::Line(Box::new(l)));
                }
                break;
            }
            if let Some(l) = other.filter(|_| restless) {
                self.is_now(&session, w, &l);
                (run.surprised, run.knows) = (true, run.ask.sees);
                return Err(format!("at that place picture {} showed another one than {}, which is there now: nothing was pressed. Look again, and take the one you mean by its [index] or by the new picture", then.number, self.brief(&l)));
            }
        }
        if restless {
            return Err(MOVED.into());
        }
        if maybe.is_empty() {
            // Nothing of a list: a button beside it, which stays.
            let (x, y) = match self.on_screen_now(&then, w)? {
                Some(p) => p,
                None => return Ok(Meant::Here),
            };
            let here = match self.lies_known(&session, w, x, y)? {
                // What came since that reading was not in the picture.
                None if gone && self.came_since(&session, w, x, y) => return Err(self.not_there(run, &then, &[])),
                None => self.lies_at(&session, w, x, y).0,
                known => known,
            };
            let here = here.filter(|l| l.role != "document");
            let Some(l) = here else { return Ok(Meant::Here) };
            if Self::stood_there(&then, &l) == Some(false) {
                return Err(self.not_there(run, &then, &[]));
            }
            // Of a row, with the words it stands with. One whose words no
            // picture shows was not looked for above, so that it was not
            // found says nothing: the picture tells whether it is as it was.
            let whole = if l.alike { self.placed(&l)?.map(|(o, head)| o.rect.join(&head)) } else { Some(l.rect) };
            if let Some(whole) = whole {
                let Some(now) = self.now_like(&then, w)? else { return Ok(Meant::Here) };
                let part = pixels(whole.meet(&now.area), now.area, now.k);
                // Where other rows look just like it, it may be one of them.
                let twice = l.alike && !now.picture.cut(part).plain() && lies_in(&now.picture, part, &now.picture).len() > 1;
                if !twice && alike_at(&now.picture, part, &then.picture, (part.x + now.still.0, part.y + now.still.1)) {
                    return Ok(Meant::Here);
                }
            }
        }
        for h in &maybe {
            self.is_now(&session, w, &h.line);
        }
        Err(self.not_there(run, &then, &maybe))
    }

    /// The rows that lie where the line of the picture is now, by its look, of
    /// those that were read last; and how far from its place that is. None:
    /// that line is nowhere to be seen.
    fn near(&mut self, then: &Then, w: &Window, rows: &[Line]) -> Result<(Vec<Line>, Option<i32>)> {
        let Some(now) = self.now_like(then, w)?.filter(|n| (n.picture.w, n.picture.h, n.still) == (then.picture.w, then.picture.h, (0, 0))) else { return Ok((Vec::new(), Some(0))) };
        let mut gone = false;
        for half in ACROSS {
            // Too little of it to tell.
            let Some(part) = line_at(&then.picture, then.at, half, now.k) else {
                gone = false;
                continue;
            };
            match lies_in(&then.picture, part, &now.picture)[..] {
                [] => gone = true,
                [off] => {
                    let Some((x, y)) = self.on_screen_now(then, w)? else { break };
                    let there = self.desk.under(w.id, x, y + (off as f64 / now.k).round() as i32, "").ok().flatten().unwrap_or_default();
                    return Ok((rows.iter().filter(|l| there.iter().any(|n| n.id == l.node)).cloned().collect(), Some(off)));
                }
                _ => return Ok((Vec::new(), Some(0))),
            }
        }
        Ok((Vec::new(), (!gone).then_some(0)))
    }

    /// The desktop's point of a picture's pixel, where its window is now.
    fn on_screen_now(&mut self, then: &Then, w: &Window) -> Result<Option<(i32, i32)>> {
        let k = then.picture.w as f64 / then.frame.area.w.max(1) as f64;
        let (x, y) = (then.frame.area.x + (then.at.0 as f64 / k) as i32, then.frame.area.y + (then.at.1 as f64 / k) as i32);
        let Some((_, was)) = then.frame.window else { return Ok(Some((x, y))) };
        Ok(self.desk.windows()?.iter().find(|o| o.id == w.id).map(|o| (x + o.rect.x - was.x, y + o.rect.y - was.y)))
    }

    /// From now on its number means it as it is told of.
    fn is_now(&mut self, session: &str, w: &Window, l: &Line) {
        if let Some(i) = l.index {
            self.session(session).seen.insert(i, (w.id, l.clone()));
        }
    }

    fn not_there(&mut self, run: &mut Run, then: &Then, maybe: &[Hit]) -> String {
        run.surprised = true;
        // Its number, or the new picture, says enough.
        run.knows = !maybe.is_empty() || run.ask.sees;
        run.just_read = then.frame.window.is_some_and(|f| Instant::now().checked_sub(Duration::from_millis(500)).is_some_and(|t| self.read_since(f.0, t)));
        let age = then.taken.elapsed().as_secs_f64();
        if let Some(h) = maybe.first() {
            let why = if h.whole || maybe.len() > 1 { "more than one looks like it" } else { "the rest of its row looks different now" };
            let all: Vec<String> = maybe.iter().take(3).map(|h| format!("{}, {}", self.brief(&h.line), further(h.down))).collect();
            let more = if maybe.len() > 3 { format!(" ({} more)", maybe.len() - 3) } else { String::new() };
            return format!("the window went on in the {age:.1} s since picture {}. At that place there was {}{more}, but {why}, so nothing was pressed. Take the one you mean by its [index]", then.number, all.join("; or "));
        }
        let row = if run.ask.sees {
            let half = (24 * then.picture.w as i32 / then.frame.area.w.max(1)).max(12);
            run.beside.push(legible(then.picture.cut(Rect::new(0, then.at.1 - half, then.picture.w as i32, half * 2))).within(SIDE));
            " The small picture shows what was there."
        } else {
            ""
        };
        format!("the window went on in the {age:.1} s since picture {}: what it showed at that place is not in view any more, or looks different. Nothing was pressed.{row} Look again, and take the one you mean by its [index] or by the new picture", then.number)
    }

    /// The same where the program names nothing: by the look of the line the
    /// place is in. Where other lines moved along and this one is gone, or it
    /// is there twice, nobody can tell. Anything else that changes there, as
    /// in a game, says nothing against the place.
    pub(super) fn by_sight(&mut self, run: &mut Run, step: &Value, w: &Window) -> Result<Meant> {
        let session = run.ask.session.clone();
        let Some(then) = self.then(&session, step)?.filter(|t| t.frame.window.is_some_and(|f| f.0 == w.id)) else { return Ok(Meant::Here) };
        let Some(now) = self.now_like(&then, w)?.filter(|n| (n.picture.w, n.picture.h, n.still) == (then.picture.w, then.picture.h, (0, 0))) else { return Ok(Meant::Here) };
        let px = |n: i32| (n as f64 * now.k).round() as i32;
        let (was, (x, mid)) = (&then.picture, then.at);
        let mut found = None;
        for half in ACROSS {
            // None: it is as it was, or empty.
            let moved = |mid: i32| -> Option<Vec<i32>> {
                let part = line_at(was, (x, mid), half, now.k)?;
                (!alike_at(was, part, &now.picture, (part.x, part.y))).then(|| lies_in(was, part, &now.picture))
            };
            let Some(at) = moved(mid) else { continue };
            // A list that went on takes the lines around along; a ball or a
            // clock goes alone.
            let mut along: BTreeMap<i32, usize> = BTreeMap::new();
            for i in (-6..=6).filter(|i| *i != 0) {
                if let Some(&[off]) = moved(mid + px(i * 12)).as_deref() {
                    *along.entry(off).or_default() += 1;
                }
            }
            if along.values().any(|n| *n >= 4) {
                found = line_at(was, (x, mid), half, now.k).map(|part| (part, at));
                break;
            }
        }
        let Some((part, at)) = found else { return Ok(Meant::Here) };
        run.notes.retain(|n| !n.starts_with(SHOWED));
        if let [off] = at[..] {
            let down = (off as f64 / now.k).round() as i32;
            let Some((x, y)) = self.on_screen_now(&then, w)? else { return Ok(Meant::Here) };
            run.notes.push(format!("{SHOWED} {} that line lay at that place; it is {}, and was taken there", then.number, further(down)));
            return Ok(Meant::Spot(Spot { part, then, off, at: (x, y + down) }));
        }
        if at.is_empty() {
            return Err(self.not_there(run, &then, &[]));
        }
        run.surprised = true;
        Err(format!("the window went on since picture {}, and the line it showed at that place is there {} times now, so nothing was pressed. Look again, and take the one you mean by the new picture", then.number, at.len()))
    }

    /// Whether a line without a name is still where it was found.
    pub(super) fn yet_seen(&mut self, w: &Window, spot: &Spot) -> Result<bool> {
        let (part, was) = (spot.part, &spot.then.picture);
        Ok(self.now_like(&spot.then, w)?.is_some_and(|n| n.still == (0, 0) && alike_at(was, part, &n.picture, (part.x, part.y + spot.off))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rows of twenty pixels, each with a pattern of its number.
    fn rows(all: &[u8]) -> Picture {
        let mut p = Picture::new(200, 200);
        p.rgb.fill(250);
        for (i, n) in all.iter().enumerate() {
            for b in (0..8).filter(|b| n >> b & 1 == 1) {
                for y in 0..8 {
                    let at = ((i * 20 + 6 + y) * 200 + 20 + b * 6) * 3;
                    p.rgb[at..at + 9].fill(0);
                }
            }
        }
        p
    }

    #[test]
    fn a_row_is_found_where_it_was() {
        let (was, now) = (rows(&[9, 8, 7, 6]), rows(&[12, 11, 9, 8, 7, 6]));
        let head = |i: i32| Rect::new(18, i * 20 + 4, 60, 12);
        let body = |i: i32| Rect::new(120, i * 20 + 2, 60, 16);
        // The pixel is on the button of the row with 8.
        let at = (150, 31);
        let hits: Vec<(i32, Off)> = (0..6).filter_map(|i| Some((i, shown_before(&now, head(i), body(i), &was, at, &[0])?))).collect();
        assert_eq!(hits, [(3, (0, -40))]);
        // One that is new was not there.
        assert_eq!(shown_before(&now, head(0), body(0), &was, at, &[0]), None);
    }
}
