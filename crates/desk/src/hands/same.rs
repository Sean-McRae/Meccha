//! Which of several alike is meant. A list may get a row between the look and
//! the press: then another button of the same name lies at the same place, or
//! has the same control, as some programs hand theirs from row to row. So a
//! control is known by itself and by what it stands with, and it is looked at
//! once more right before anything is done to it.

use super::press::Seen;
use super::*;
use crate::view::{says, ROWS, WORKS};

fn words(s: &str) -> Vec<String> {
    s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect()
}

/// What tells it from the others: a row's own name, else what stands with it.
pub(super) fn tells(l: &Line) -> &str {
    if ROWS.contains(&l.role.as_str()) { &l.name } else { l.with.first().map_or("", String::as_str) }
}

/// The control that `l` was, in a window as it is now. None: it is not there
/// any more, or nobody can tell which it is.
pub(super) fn resolve(l: &Line, view: &View) -> Option<Line> {
    let row = ROWS.contains(&l.role.as_str());
    let all: Vec<&Line> = view.lines.iter().chain(&view.away).filter(|o| o.index.is_some() && o.role == l.role && (row || o.same(l))).collect();
    let own = all.iter().find(|o| o.node == l.node);
    if let Some(o) = own.filter(|o| tells(l).is_empty() || tells(o) == tells(l)) {
        return Some((*o).clone());
    }
    let one = |fits: &dyn Fn(&Line) -> bool| {
        let mut found = all.iter().filter(|o| o.same(l) && fits(o));
        found.next().filter(|_| found.next().is_none()).map(|o| (*o).clone())
    };
    if let Some(o) = one(&|o| o.with == l.with).or_else(|| one(&|o| tells(o) == tells(l))) {
        return Some(o);
    }
    // The words beside it may count or tell the time: it is the one all the
    // same when no other like it is there, or when it still has a word that
    // no other has.
    let own = own?;
    let others: Vec<&&Line> = all.iter().filter(|o| o.node != own.node).collect();
    let kept = words(tells(own));
    let mine = words(tells(l)).into_iter().any(|w| kept.contains(&w) && !others.iter().any(|o| words(tells(o)).contains(&w)));
    (!row && others.is_empty() && !l.alike || mine).then(|| (*own).clone())
}

/// How a window goes on by itself, as far as it was seen: rows that come in
/// move the others along, or get their controls.
#[derive(Default)]
pub(super) struct Pace {
    /// The controls that others are called like, at the last look, where the
    /// window was then, and when that was.
    pub(super) rows: Vec<Line>,
    from: (i32, i32),
    read: Option<Instant>,
    /// When it last went on. None: it is at rest.
    last: Option<Instant>,
    /// That was seen as it happened, not found out later.
    live: bool,
    /// An older picture was seen to show it otherwise.
    pub(super) shifted: bool,
    /// From one change to the next, as far as both were seen.
    gaps: VecDeque<Duration>,
}

/// What a control is looked at for, the last time before it.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum For {
    /// What can be put right: a value, a tick.
    Change,
    /// A press handed to the control itself.
    Press,
    /// One with the mouse, at a place.
    Mouse,
}

/// Where a control is, and the words it stands with.
struct Stood {
    rect: Rect,
    words: String,
}

/// A window that has not gone on for so long is at rest: before a press, and
/// before what can be put right.
const CALM: [Duration; 2] = [Duration::from_millis(2_500), Duration::from_millis(1_000)];
/// So long the right moment is waited for at most.
const WATCHED: Duration = Duration::from_secs(5);
/// A program needs a while to put a whole row in its place.
const WHOLE: Duration = Duration::from_millis(15);
/// A press gets so many times the room it needed at worst.
const ROOM: u32 = 10;

/// So long a program may take to draw what came of an act, and the screen to
/// show it: three pictures of a slow one.
const DRAWN: Duration = Duration::from_millis(100);

/// Whether it can be read anew which of several alike this is.
pub(super) fn row_known(l: &Line) -> bool {
    l.alike && !tells(l).is_empty() && (!l.head.is_empty() || ROWS.contains(&l.role.as_str()))
}

fn other(was: &Line, from: (i32, i32), now: &Line, at: (i32, i32)) -> bool {
    let off = |r: &Rect, o: (i32, i32)| (r.x - o.0, r.y - o.1);
    tells(was) != tells(now) || !was.rect.empty() && !now.rect.empty() && off(&was.rect, from) != off(&now.rect, at)
}

/// One of several alike, with what it stands with.
fn brief_of(l: &Line) -> String {
    format!("{} \"{}\" ({})", l.role, cap(&l.name, 60), cap(tells(l), 60))
}

/// What takes longer to read may be of several moments.
pub(super) const ONE_MOMENT: Duration = Duration::from_millis(50);

impl Node {
    /// Whether it is there, as far as it says where it is.
    pub(super) fn lies(&self, x: i32, y: i32) -> bool {
        self.rect.empty() || self.rect.holds(x, y)
    }
}

impl Hands {
    /// A window that goes on while it is read gives its upper rows as they
    /// were and its lower ones as they are, and between them a place where
    /// nothing seems to be. A few are asked again; when they have moved, all
    /// that are in view are, each by itself, which takes less time.
    pub(super) fn of_one_moment(&mut self, nodes: &mut [Node], until: Instant) -> Result<bool> {
        let seen: Vec<usize> = (0..nodes.len()).filter(|i| !nodes[*i].away && !nodes[*i].rect.empty()).collect();
        let mut went = false;
        for _ in 0..3 {
            let mut other = false;
            // Those read first are the oldest: a change right after them shows
            // nowhere else.
            for i in seen.iter().take(12).chain(seen.iter().skip(12).step_by((seen.len() / 12).max(1))) {
                if other || Instant::now() > until {
                    break;
                }
                other |= self.desk.node(&nodes[*i].id)?.is_some_and(|n| n.rect != nodes[*i].rect);
            }
            if !other {
                break;
            }
            went = true;
            for i in &seen {
                if Instant::now() > until {
                    return Ok(true);
                }
                if let Some(n) = self.desk.node(&nodes[*i].id)? {
                    nodes[*i] = Node { depth: nodes[*i].depth, ..n };
                }
            }
        }
        Ok(went)
    }

    /// Whether `l` is what lies at a place at this moment; for none, whether
    /// nothing lies there that works. The window is asked for that one place:
    /// what was read of it before may be older than a row that came since.
    /// None: nobody can tell.
    pub(super) fn is_there(&mut self, w: &Window, x: i32, y: i32, l: Option<&Line>) -> Option<bool> {
        if self.odd.contains(&w.id) {
            return None;
        }
        let all = self.desk.under(w.id, x, y, l.map_or("", |l| &l.node)).ok().flatten().filter(|a| !a.is_empty())?;
        if l.is_some_and(|l| all.iter().any(|n| n.id == l.node)) {
            return Some(true);
        }
        let works = all.iter().any(|n| n.role != "document" && WORKS.contains(&n.role.as_str()));
        Some(!works && l.is_none_or(|l| l.role == "document" || !WORKS.contains(&l.role.as_str())))
    }

    /// The control at a place right now, where the window was read before and
    /// still says the same of it: only what lies there is asked, which takes
    /// milliseconds where a long list takes seconds to read.
    pub(super) fn lies_known(&mut self, session: &str, w: &Window, x: i32, y: i32) -> Result<Option<Line>> {
        if self.odd.contains(&w.id) || self.desk.windows()?.iter().any(|p| p.popup && p.pid == w.pid && p.id != w.id && p.rect.holds(x, y)) {
            return Ok(None);
        }
        let Some(all) = self.desk.under(w.id, x, y, "").ok().flatten() else { return Ok(None) };
        let mut works = all.iter().filter(|n| n.role != "document" && WORKS.contains(&n.role.as_str()));
        // One within another: which is meant takes more than this.
        let (Some(n), None) = (works.next(), works.next()) else { return Ok(None) };
        let name = squash(&n.name);
        let known = self.session(session).view.as_ref().filter(|v| v.window == w.id).and_then(|v| v.lines.iter().find(|l| l.node == n.id));
        let Some(l) = known.filter(|l| l.index.is_some() && !name.is_empty() && l.name == name && l.role == n.role && (!l.alike || row_known(l))).cloned() else { return Ok(None) };
        Ok(self.stands(&l)?.filter(|n| !n.rect.empty() && n.rect.holds(x, y)).map(|n| Line { rect: n.rect, disabled: n.disabled, away: n.away, ..l }))
    }

    /// Whether something lies at a place that was never read.
    pub(super) fn came_since(&mut self, session: &str, w: &Window, x: i32, y: i32) -> bool {
        let all = self.desk.under(w.id, x, y, "").ok().flatten().unwrap_or_default();
        let Some(n) = all.iter().find(|n| n.role != "document" && WORKS.contains(&n.role.as_str())) else { return false };
        !self.session(session).numbers.contains_key(&n.id)
    }

    /// The control at a place right now. A window that moves is read until
    /// it is certain what lies there: a button that is just on its way, or
    /// came while the window was read, must not pass for a place where nothing
    /// is.
    pub(super) fn lies_now(&mut self, run: &mut Run, w: &Window, x: i32, y: i32) -> Result<(Option<Line>, Option<Seen>)> {
        let session = run.ask.session.clone();
        if let Some(l) = self.lies_known(&session, w, x, y)? {
            return Ok((Some(l), None));
        }
        let began = Instant::now();
        let (mut went, mut last) = (false, None);
        for turn in 0..4 {
            if turn > 1 && began.elapsed() > Duration::from_millis(2_500) {
                break;
            }
            let (line, seen) = self.lies_at(&session, w, x, y);
            went |= self.went;
            let near = |l: &Line| l.alike && Rect::new(l.rect.x, l.rect.y - l.rect.h, l.rect.w, l.rect.h * 3).holds(x, y);
            let sure = match (self.is_there(w, x, y, line.as_ref()), &line) {
                (Some(told), _) => told,
                (None, Some(l)) if l.alike || l.role != "document" && WORKS.contains(&l.role.as_str()) => self.desk.node(&l.node)?.is_none_or(|n| n.lies(x, y)),
                // A row that came while a list was read is not in what was
                // read: something may well be there.
                _ if self.went && seen.as_ref().is_some_and(|s| s.view.lines.iter().any(|l| l.alike && !l.rect.empty())) => false,
                // Nothing seems to be there: then what is next to it has to
                // stand where it was read.
                _ => {
                    let mut still = true;
                    for l in seen.iter().flat_map(|s| &s.view.lines).filter(|l| near(l)) {
                        still &= self.desk.node(&l.node)?.is_some_and(|n| n.rect == l.rect);
                    }
                    went |= !still;
                    still
                }
            };
            if sure {
                return Ok((line, seen));
            }
            last = Some((line, seen));
            self.pause(run, 15)?;
        }
        match last {
            // It stands still, and its program names another control there
            // every time: such a one cannot be asked.
            Some(found) if !went => {
                self.odd.insert(w.id);
                Ok(found)
            }
            _ => Err(RESTLESS.into()),
        }
    }

    /// The last look before a press at a place of a picture: what lies there
    /// has to be what was judged, in the row it was judged in and that the
    /// picture showed. In a list that goes on the moment is chosen. Gives
    /// whether it could be looked up what lies there.
    pub(super) fn aim_at(&mut self, run: &mut Run, step: &Value, w: &Window, (x, y): (i32, i32), l: Option<&Line>) -> Result<bool> {
        if let Some(l) = l.filter(|l| l.alike) {
            let mut now = l.clone();
            let n = self.aim(run, w, &mut now, For::Mouse)?;
            if now.node != l.node || !n.lies(x, y) || self.gone_on(&run.ask.session, step, w, l)? {
                self.found_going(&run.ask.session, step, w);
                return Err(MOVED.into());
            }
        }
        let told = self.is_there(w, x, y, l);
        if told == Some(false) {
            return Err(MOVED.into());
        }
        if let Some(l) = l.filter(|l| l.alike) {
            if self.stands(l)?.is_none() {
                return Err(MOVED.into());
            }
        }
        Ok(told.is_some())
    }

    /// A control as it is now, if it still stands where it stood. None: it or
    /// what stands with it has become another, and the window has to be read.
    pub(super) fn stands(&mut self, l: &Line) -> Result<Option<Node>> {
        let Some(n) = self.desk.node(&l.node)? else { return Ok(None) };
        if ROWS.contains(&l.role.as_str()) && !l.name.is_empty() && squash(&n.name) != l.name {
            return Ok(None);
        }
        if !l.head.is_empty() && self.desk.node(&l.head)?.is_none_or(|h| says(&h) != tells(l)) {
            return Ok(None);
        }
        Ok(Some(n))
    }

    /// A window was read: whether it went on by itself since the last time.
    pub(super) fn went_on(&mut self, w: &Window, view: &View) {
        let rows: Vec<Line> = view.lines.iter().filter(|l| l.alike && l.index.is_some()).cloned().collect();
        if self.paces.len() > 40 {
            self.paces.clear();
        }
        let (did, at) = (self.did, (w.rect.x, w.rect.y));
        let p = self.paces.entry(w.id).or_default();
        // What came after an act of Meccha's own may have come of it.
        if p.read.is_some_and(|r| did.is_none_or(|d| d < r)) {
            let was: HashMap<&str, &Line> = p.rows.iter().map(|l| (l.node.as_str(), l)).collect();
            if rows.iter().any(|l| was.get(l.node.as_str()).is_some_and(|o| other(o, p.from, l, at))) {
                (p.last, p.live) = (Some(Instant::now()), false);
            }
        }
        (p.rows, p.from, p.read) = (rows, at, Some(Instant::now()));
    }

    /// One control was seen to be elsewhere, or to be another's, than when
    /// its window was read.
    fn found_moved(&mut self, w: &Window) {
        let did = self.did;
        if let Some(p) = self.paces.get_mut(&w.id) {
            if p.last.is_none() && p.from == (w.rect.x, w.rect.y) && p.read.is_some_and(|r| did.is_none_or(|d| d < r)) {
                (p.last, p.live) = (Some(Instant::now()), false);
            }
        }
    }

    /// It is not as a picture shows it any more, by itself or by what was
    /// done to it since.
    pub(super) fn found_going(&mut self, session: &str, step: &Value, w: &Window) {
        let number = self.base(session, step).ok().flatten().map(|b| b.0);
        let taken = self.session(session).shots.iter().find(|s| Some(s.number) == number).map(|s| s.at);
        let own = self.did.zip(taken).is_some_and(|(d, t)| d > t);
        let p = self.paces.entry(w.id).or_default();
        p.shifted = true;
        if p.last.is_none() && !own {
            (p.last, p.live) = (Some(Instant::now()), false);
        }
    }

    /// The same cut of the same window as it is now, in the same size, and
    /// where that is. None: there is no such cut any more.
    fn once_more(&mut self, frame: &Frame) -> Result<Option<(Picture, Rect)>> {
        let all = self.desk.windows()?;
        let window = frame.window.and_then(|(id, was)| all.iter().find(|o| o.id == id).map(|o| (o.clone(), was)));
        let (now, area) = match window {
            Some((w, was)) => {
                let area = Rect::new(frame.area.x + w.rect.x - was.x, frame.area.y + w.rect.y - was.y, frame.area.w, frame.area.h);
                let (whole, r) = self.window_picture(&w, &all)?;
                if r == area {
                    (whole, area)
                } else if area.meet(&r) == area {
                    (whole.of(&r, &area), area)
                } else {
                    return Ok(None);
                }
            }
            None => (self.desk.capture(frame.area)?, frame.area),
        };
        Ok(Some((legible(now).within(SIDE), area)))
    }

    /// A picture right after an act that was not waited for may still be the
    /// one from before it: the program has yet to draw, and the screen to show
    /// that. Whoever judges by it does the same once more. So it is waited for
    /// until something is new where the act was. When nothing comes: what to
    /// say of it.
    pub(super) fn drawn_since(&mut self, run: &mut Run, w: Option<&Window>) -> Result<Option<String>> {
        let Some((id, at, when)) = self.quick.take().filter(|q| q.2.elapsed() < DRAWN && w.is_none_or(|w| w.id == q.0)) else { return Ok(None) };
        let of = w.map(|_| id);
        let session = run.ask.session.clone();
        let Some((was, frame)) = self.session(&session).shots.iter().rev().find(|s| s.at < when && s.frame.window.map(|f| f.0) == of).map(|s| (s.picture.clone(), s.frame.clone())) else { return Ok(None) };
        loop {
            let Some((now, area)) = self.once_more(&frame)?.filter(|(p, _)| (p.w, p.h) == (was.w, was.h)) else { return Ok(None) };
            let f = Frame { area, w: now.w, h: now.h, window: None };
            let near = at.map(|(x, y)| (f.back(x - 32, y - 32), f.back(x + 32, y + 32))).map(|(a, b)| Rect::new(a.0, a.1, b.0 - a.0, b.1 - a.1));
            if now.changes(&was).iter().any(|r| near.is_none_or(|n| !r.meet(&n).empty())) {
                return Ok(None);
            }
            let left = DRAWN.saturating_sub(when.elapsed());
            if left.is_zero() {
                return Ok(Some(format!("\nNothing is new {} {} ms after it: it may take longer, or have done nothing.", if at.is_some() { "at the place of your last act" } else { "since your last act," }, when.elapsed().as_millis())));
            }
            self.check(run)?;
            self.desk.next(left.min(Duration::from_millis(20)));
        }
    }

    /// Whether a window was read after that moment.
    pub(super) fn read_since(&self, window: u64, then: Instant) -> bool {
        self.paces.get(&window).and_then(|p| p.read).is_some_and(|r| r > then)
    }

    pub(super) fn goes_on(&self, w: &Window) -> bool {
        self.went || self.paces.get(&w.id).is_some_and(|p| p.last.is_some())
    }

    fn stood(&mut self, l: &Line) -> Result<Option<Stood>> {
        let Some(n) = self.desk.node(&l.node)? else { return Ok(None) };
        let words = if ROWS.contains(&l.role.as_str()) {
            squash(&n.name)
        } else if l.head.is_empty() {
            String::new()
        } else {
            self.desk.node(&l.head)?.map(|h| says(&h)).unwrap_or_default()
        };
        Ok(Some(Stood { rect: n.rect, words }))
    }

    /// The control that stands with the words of `l` now, among those that
    /// were there at the last look, the nearest first. It is quicker than to
    /// read the window again, and in a list that goes on that counts.
    fn handed_on(&mut self, w: &Window, l: &Line) -> Result<Option<Line>> {
        let rows: Vec<Line> = self.paces.get(&w.id).map(|p| p.rows.iter().filter(|o| o.same(l)).cloned().collect()).unwrap_or_default();
        let Some(at) = rows.iter().position(|o| o.node == l.node).filter(|_| l.alike && !tells(l).is_empty()) else { return Ok(None) };
        if rows.iter().filter(|o| tells(o) == tells(l)).count() > 1 {
            return Ok(None);
        }
        let mut near: Vec<(usize, &Line)> = rows.iter().enumerate().collect();
        near.sort_by_key(|(i, _)| i.abs_diff(at));
        for (_, o) in near {
            if let Some(s) = self.stood(o)?.filter(|s| s.words == tells(l)) {
                return Ok(Some(Line { node: o.node.clone(), head: o.head.clone(), index: o.index, rect: s.rect, ..l.clone() }));
            }
        }
        Ok(None)
    }

    /// The last look before something is done to a control, which is put into
    /// `l` as it is now. In a window that goes on by itself the moment is
    /// chosen: right after it went on, when the next time is furthest away.
    /// A press cannot be taken back, so without enough room for it nothing is
    /// done.
    pub(super) fn aim(&mut self, run: &mut Run, w: &Window, l: &mut Line, what: For) -> Result<Node> {
        let press = what != For::Change;
        if !row_known(l) {
            return self.yet_there(run, w, l);
        }
        let mut was = self.stood(l)?;
        if was.as_ref().is_none_or(|s| s.words != tells(l)) {
            self.found_moved(w);
        }
        let Some((last, live)) = self.paces.get(&w.id).and_then(|p| Some((p.last?, p.live))) else { return self.yet_there(run, w, l) };
        let shortest = |h: &Self| h.paces.get(&w.id).and_then(|p| p.gaps.iter().min().copied());
        // One that was seen a moment ago is as good as the next.
        let fresh = shortest(self).map_or(Duration::from_millis(100), |g| g / 2);
        let mut seen = Some(last).filter(|t| live && t.elapsed() < fresh);
        let (began, mut whole, mut checked) = (Instant::now(), Instant::now(), Instant::now());
        let mut lost: Option<Instant> = None;
        loop {
            std::thread::sleep(Duration::from_millis(3));
            if checked.elapsed() > Duration::from_millis(40) {
                self.check(run)?;
                checked = Instant::now();
            }
            let now = self.stood(l)?;
            let same = matches!((&was, &now), (Some(a), Some(b)) if a.rect == b.rect && a.words == b.words) || was.is_none() && now.is_none();
            if !same {
                let at = Instant::now();
                if let Some(p) = self.paces.get_mut(&w.id) {
                    // What follows at once is still the same change.
                    if let Some(before) = seen.filter(|b| at - *b > WHOLE * 2) {
                        p.gaps.push_back(at - before);
                        if p.gaps.len() > 8 {
                            p.gaps.pop_front();
                        }
                    }
                    (p.last, p.live) = (Some(at), true);
                }
                (seen, whole, was) = (Some(at), at, now);
            }
            if was.as_ref().is_none_or(|s| s.words != tells(l)) {
                // Its row has another control by now, or will in a moment.
                if let Some(o) = self.handed_on(w, l)? {
                    was = self.stood(&o)?;
                    (*l, lost) = (o, None);
                } else if lost.get_or_insert_with(Instant::now).elapsed() > WHOLE * 2 {
                    return Err(MOVED.into());
                }
                whole = Instant::now();
                continue;
            }
            lost = None;
            if whole.elapsed() < WHOLE {
                continue;
            }
            if seen.unwrap_or(began).elapsed() >= CALM[usize::from(!press)] {
                if let Some(p) = self.paces.get_mut(&w.id) {
                    p.last = None;
                }
                return self.yet_there(run, w, l);
            }
            if let Some(at) = seen {
                // The first time nobody knows yet how long it rests.
                let room = shortest(self).map(|g| g.saturating_sub(at.elapsed()));
                let mouse = what == For::Mouse;
                let needs = self.needed[usize::from(mouse)].iter().max().copied().unwrap_or(Duration::from_millis(if mouse { 25 } else { 8 })) * ROOM;
                if !press || room.is_some_and(|r| r >= needs) {
                    if let Some(n) = self.stands(l)? {
                        return Ok(n);
                    }
                    continue;
                }
                let gap = shortest(self).unwrap_or_default();
                if room.is_some() && gap < needs + WHOLE * 3 {
                    let first = if mouse { "Click it without \"by\":\"mouse\", which is quicker, pause" } else { "Pause" };
                    return Err(format!(
                        "nothing was pressed: this list goes on by itself, at times after only {} ms, and {} may be another row's before a press arrives. {first} the list, narrow it by a search or a filter, or open that row by itself, and press then",
                        gap.as_millis(),
                        self.brief(l)
                    ));
                }
            }
            if began.elapsed() > WATCHED {
                return Err(RESTLESS.into());
            }
        }
    }

    /// How long a press took from the last look until it was handed over.
    /// What takes much longer is the program's answer, not the way to it.
    pub(super) fn needed(&mut self, l: &Line, what: For, took: Duration) {
        if l.alike {
            let mouse = what == For::Mouse;
            let all = &mut self.needed[usize::from(mouse)];
            all.push_back(took.min(Duration::from_millis(if mouse { 50 } else { 20 })));
            if all.len() > 20 {
                all.pop_front();
            }
        }
    }

    /// The control that was seen as `l`, wherever it is now.
    pub(super) fn as_now(&mut self, run: &mut Run, w: &Window, l: &Line) -> Result<Line> {
        if let Some(n) = self.stands(l)? {
            if l.alike && !n.rect.empty() && self.paces.get(&w.id).is_some_and(|p| p.rows.iter().any(|o| o.node == l.node && !o.rect.empty() && o.rect != n.rect)) {
                self.found_moved(w);
            }
            return Ok(Line { rect: n.rect, disabled: n.disabled, away: n.away, ..l.clone() });
        }
        let was = l.index.unwrap_or(0);
        if let Some(now) = self.handed_on(w, l)? {
            self.found_moved(w);
            let note = format!("[{was}] is now [{}]", now.index.unwrap_or(0));
            if now.index != l.index && !run.notes.contains(&note) {
                run.notes.push(note);
            }
            return Ok(now);
        }
        let session = run.ask.session.clone();
        let view = self.look(&session, w)?;
        let Some(now) = resolve(l, &view) else {
            let there = view.lines.iter().find(|o| o.node == l.node && !tells(o).is_empty()).map(|o| format!(", and \"{}\" stands there now", cap(tells(o), 60))).unwrap_or_default();
            return Err(format!("{} is gone{there}: nothing was done. The window now:\n{}", self.brief(&Line { alike: true, ..l.clone() }), view.show(0, CHANGED)));
        };
        let note = if now.index != l.index {
            format!("[{was}] is now [{}]", now.index.unwrap_or(0))
        } else if now.node == l.node && tells(&now) != tells(l) {
            format!("beside it stood \"{}\" when you looked, now \"{}\"", cap(tells(l), 60), cap(tells(&now), 60))
        } else {
            String::new()
        };
        if !note.is_empty() && !run.notes.contains(&note) {
            run.notes.push(note);
        }
        Ok(now)
    }

    fn yet_there(&mut self, run: &mut Run, w: &Window, l: &Line) -> Result<Node> {
        if let Some(n) = self.stands(l)? {
            return Ok(n);
        }
        let now = self.as_now(run, w, l)?;
        if now.node != l.node {
            return Err(MOVED.into());
        }
        // Just read with the window, should it not answer by itself.
        Ok(self.desk.node(&l.node)?.unwrap_or(Node { rect: now.rect, away: now.away, disabled: now.disabled, ..Node::default() }))
    }

    /// Aim at a control and press it, wherever it has gone in the meantime.
    /// What takes time is done before the last look.
    pub(super) fn click_on(&mut self, run: &mut Run, place: &mut Place, line: &Line, button: Button, times: u8, with: &[String]) -> Result<()> {
        let (mut x, mut y) = self.reach(run, place)?;
        self.glide(run, x, y, 6, 2)?;
        if !run.shared {
            self.weigh(run, &[Step::Down { button, count: 1 }])?;
        }
        let mut line = line.clone();
        let now = self.aim(run, &place.window.clone(), &mut line, For::Mouse)?;
        if line.alike {
            let there = Line { away: now.away, ..line.clone() };
            place.line = Some(if now.rect.empty() { there } else { Line { rect: now.rect, ..there } });
            (x, y) = self.reach(run, place)?;
            self.glide(run, x, y, 3, 1)?;
        }
        let line = &line;
        self.pause(run, if run.shared { 8 } else { 0 })?;
        for _ in 0..5 {
            let now = self.yet_there(run, &place.window.clone(), line)?;
            let Some(l) = place.line.as_mut().filter(|l| now.rect != l.rect && !now.rect.empty()) else { break };
            (l.rect, l.away) = (now.rect, now.away);
            (x, y) = self.reach(run, place)?;
            self.glide(run, x, y, 3, 1)?;
        }
        let looked = Instant::now();
        self.click_here(run, button, times, with)?;
        self.needed(line, For::Mouse, looked.elapsed());
        self.took(run, line, Some((x, y)))
    }

    /// Looked at right after something was done to one of several alike. A
    /// press cannot be stopped on its way: where the list went on in just
    /// that moment, another row may have got it, and that is said.
    pub(super) fn took(&mut self, run: &mut Run, line: &Line, at: Option<(i32, i32)>) -> Result<()> {
        if !line.alike {
            return Ok(());
        }
        for wait in [0, 30] {
            if wait > 0 {
                self.pause(run, wait)?;
            }
            if self.desk.node(&line.node)?.is_none() {
                return Ok(());
            }
            let now = self.stood(line)?.unwrap_or(Stood { rect: Rect::default(), words: String::new() });
            if (now.words == tells(line) || !row_known(line)) && at.is_none_or(|(x, y)| now.rect.empty() || now.rect.holds(x, y)) {
                continue;
            }
            let there = if now.words.is_empty() || now.words == tells(line) { String::new() } else { format!(", and beside it stands \"{}\" now", cap(&now.words, 60)) };
            let note = match self.which_took(run, line, &now.words)? {
                Some(true) => format!("the window went on in the moment of this act, but {} got it: its row is gone, and the others are there", self.brief(line)),
                Some(false) => format!("the WRONG row got this, since the window went on in just that moment: \"{}\" is gone, and \"{}\" is still there. Tell the person, and put it right if that can be done", cap(&now.words, 60), cap(tells(line), 60)),
                None => format!("the window went on in the moment of this act{there}: another row may have got it. Check that it was {}", self.brief(line)),
            };
            run.notes.push(note);
            return Ok(());
        }
        // Seen, not supposed: the same row before and after.
        if self.paces.values().any(|p| p.last.is_some() && p.rows.iter().any(|o| o.node == line.node)) {
            run.notes.push("this list goes on by itself; its row was looked at right before and right after, and was this one both times".into());
        }
        Ok(())
    }

    /// Which of two rows an act went to, where one of them is gone after it
    /// and the other is not. A row that is gone because it was the last to be
    /// seen tells nothing: one that came after it has to be there still.
    fn which_took(&mut self, run: &mut Run, line: &Line, there: &str) -> Result<Option<bool>> {
        let meant = tells(line).to_string();
        let Some((w, rows)) = self.paces.iter().find(|(_, p)| p.rows.iter().any(|o| o.node == line.node)).map(|(w, p)| (*w, p.rows.clone())) else { return Ok(None) };
        if meant.is_empty() || there.is_empty() {
            return Ok(None);
        }
        self.pause(run, 200)?;
        let Some(w) = self.desk.windows()?.into_iter().find(|o| o.id == w) else { return Ok(None) };
        let session = run.ask.session.clone();
        let view = self.look(&session, &w)?;
        let is = |words: &str| view.lines.iter().any(|l| tells(l) == words);
        let gone = |words: &str| !is(words) && rows.iter().rposition(|l| tells(l) == words).is_some_and(|i| rows[i + 1..].iter().any(|l| tells(l) != words && !tells(l).is_empty() && is(tells(l))));
        Ok(match (gone(&meant), gone(there)) {
            (true, false) if is(there) => Some(true),
            (false, true) if is(&meant) => Some(false),
            _ => None,
        })
    }

    /// Whether what stands beside a control at a place of a picture has
    /// changed since the model saw that picture: it may mean another one.
    pub(super) fn gone_on(&mut self, session: &str, step: &Value, w: &Window, l: &Line) -> Result<bool> {
        if !l.alike || l.head.is_empty() {
            return Ok(false);
        }
        let Some(number) = self.base(session, step)?.map(|b| b.0) else { return Ok(false) };
        let old = || format!("picture {number} is too old, shows too little of it, or the window has another size now, so it cannot be told whether it showed {} at that place. Nothing was pressed. Take the one you mean by its [index], or by a new picture", brief_of(l));
        let Some((shot, frame)) = self.session(session).shots.iter().find(|s| s.number == number).map(|s| (s.picture.clone(), s.frame.clone())) else { return Err(old()) };
        let Some(head) = self.desk.node(&l.head)?.map(|n| n.rect).filter(|r| !r.empty()) else { return Ok(false) };
        let Some((now, area)) = self.once_more(&frame)?.filter(|(p, _)| (p.w, p.h) == (shot.w, shot.h)) else { return Err(old()) };
        if head.meet(&area).empty() {
            // It never showed the words of that row.
            return if self.goes_on(w) { Err(old()) } else { Ok(false) };
        }
        let k = now.w as f64 / area.w.max(1) as f64;
        let at = |n: i32| (n as f64 * k) as i32;
        let strip = Rect::new(at(head.x - area.x), at(head.y - area.y), at(head.w).max(1), at(head.h).max(1));
        Ok(now.changes(&shot).iter().any(|r| !r.meet(&strip).empty()))
    }
}
