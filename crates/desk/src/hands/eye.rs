//! One eye on the whole desktop, from the first use of the computer until it
//! rests: every screen, every window, menus and notices too. It keeps the
//! last while in memory, never on disk, and tells each session once what
//! happened since that session's last answer. It tells and never acts.
//!
//! Where the system says what is new ([`Desk::stirred`]) only that is looked
//! at, at once; else whole pictures are compared a few times a second. A
//! window that others cover is looked at by itself now and then, oftener
//! while things happen in it. The windows in which the person keeps secrets
//! are named and never pictured one by one or read ([`guard`]).

use super::{and, Frame, Hands, Run, Session, Shot};
use crate::picture::Picture;
use crate::view::{cap, squash};
use crate::{guard, Desk, Rect, Result, Stirred, Window};
use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How long pictures of what happened are kept, how much room they take, and
/// how many things are remembered in words.
const WHILE: Duration = Duration::from_secs(180);
const ROOM: usize = 48 << 20;
const THINGS: usize = 2_000;
/// How long a look waits for news of the system.
const BEAT: Duration = Duration::from_millis(25);
/// How often it looks where the system tells of nothing: while something
/// happens, and at rest where looking is slow.
const OFTEN: Duration = Duration::from_millis(250);
const SELDOM: Duration = Duration::from_secs(5);
/// Looking takes at most this part of its time, and at rest this one.
const BUSY: u32 = 20;
const CALM: u32 = 60;
/// How often the windows are listed though nothing says that one is new:
/// where the system would say so, and where it would not.
const LISTED: [Duration; 2] = [Duration::from_secs(5), Duration::from_secs(1)];
/// How often a covered window is looked at, at most and at least.
const COVERED: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(3)];
/// Changes of one place no further apart than this are one; when they last
/// longer than that, it goes on by itself.
const PAUSE: Duration = Duration::from_millis(1_500);
const LASTS: Duration = Duration::from_secs(3);
/// Longest side of a picture that is kept, and of the whole desktop beside
/// the one of the window worked in.
const KEPT: u32 = 420;
const WHOLE: u32 = 1_000;
/// Lines of one answer, and of what is asked for later.
const LINES: usize = 12;
const PAGE: usize = 40;
/// The computer was not used for so long: the eye rests.
pub(super) const IDLE: Duration = Duration::from_secs(300);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum What {
    Came,
    Closed,
    Title,
    /// Put away, or brought back.
    State,
    /// It looks different.
    Changed,
    /// Nobody watched for a while.
    Unseen,
}

/// One thing that happened.
#[derive(Clone, Debug)]
pub(super) struct Thing {
    no: u64,
    what: What,
    /// The window as it was then; none: the desktop itself.
    window: Option<Window>,
    /// A hint or a notice, which the system does not count as a window.
    notice: bool,
    area: Rect,
    /// When it began and when it was seen last, and when it was looked before
    /// that: it happened in between.
    at: Instant,
    until: Instant,
    from: Instant,
    times: u32,
    /// The pauses before it, of the same at the same place.
    gaps: Vec<Duration>,
    /// Looked at only so often.
    slack: Duration,
    /// It goes on by itself; and it has stopped, or gone again.
    goes: bool,
    over: bool,
    words: String,
}

impl Thing {
    fn id(&self) -> u64 {
        self.window.as_ref().map_or(0, |w| w.id)
    }

    /// How long nothing may come until it has stopped.
    fn pause(&self) -> Duration {
        let beat = self.gaps.last().filter(|_| self.goes).map_or(Duration::ZERO, |g| *g * 5 / 2);
        PAUSE.max(self.slack * 5 / 2).max(beat)
    }

    /// It came up in the program worked in, on an act of the agent's: in this
    /// call, or right before (`acted`). A look brings nothing up.
    fn follows(&self, at: &Work, acted: Option<Instant>) -> bool {
        self.window.as_ref().is_some_and(|w| w.popup && Some(w.pid) == at.pid) && (acted.is_some_and(|d| self.at < d + PAUSE) || at.acts.is_some_and(|a| self.at >= a))
    }

    /// A menu that the agent opened itself: its controls are read with that
    /// program's. The words of a notice are not, so it is always told.
    fn menu_of(&self, at: &Work, acted: Option<Instant>) -> bool {
        !self.notice && self.follows(at, acted)
    }
}

/// Where the agent works, and since when it has been doing something there in
/// this call.
#[derive(Default)]
struct Work {
    pid: Option<u32>,
    acts: Option<Instant>,
}

/// Whether the pauses are alike, as those of a clock are.
fn alike(gaps: &[Duration]) -> bool {
    let (least, most) = (gaps.iter().min(), gaps.iter().max());
    gaps.len() >= 3 && least.zip(most).is_some_and(|(a, b)| *b <= *a * 13 / 10)
}

/// What the eye saw: written by it and by the hands, read for the answers.
#[derive(Default)]
pub(super) struct Seen {
    things: VecDeque<Thing>,
    count: u64,
    /// Pictures of them, in the order they were taken.
    frames: VecDeque<(u64, Instant, Picture)>,
    bytes: usize,
    /// The windows, then the notices, as last listed and when.
    listed: [(Option<Instant>, Vec<Window>); 2],
    pub(super) screens: Vec<Rect>,
    /// Covered windows and when they were last looked at; none: they give no
    /// picture of themselves.
    covered: Vec<(Window, Option<Instant>)>,
    /// Since when nobody watches, and why.
    resting: Option<(Instant, String)>,
    /// Since when it watches without a break.
    since: Option<Instant>,
}

/// What of it a session was told.
#[derive(Default)]
pub(super) struct Told {
    begun: bool,
    upto: u64,
    /// How each thing stood then: going on, over, and until when it had been
    /// seen.
    marks: HashMap<u64, (bool, bool, Instant)>,
    /// The window of its last call, and when that was answered.
    pub(super) done: Option<(u64, Instant)>,
    /// When its last call that did something was answered.
    pub(super) acted: Option<Instant>,
    /// Windows of which it was told that they cannot be looked into.
    blind: Vec<u64>,
    /// It was told that nobody watches here.
    unseen: bool,
}

/// What an answer says of it.
#[derive(Default)]
pub(super) struct Happened {
    /// Before the call that is answered began, and since.
    pub(super) before: String,
    pub(super) now: String,
    /// The whole desktop, small, when something changed outside the window
    /// that is worked in.
    pub(super) picture: Option<Picture>,
    /// A window or a notice came up.
    #[allow(dead_code)]
    pub(super) urgent: bool,
}

/// Whether a window is Meccha's own.
pub(super) fn mine(w: &Window, own: &[u32]) -> bool {
    !w.shell && (w.file.to_lowercase().starts_with("meccha") || own.contains(&w.pid))
}

pub(super) fn lock(seen: &Mutex<Seen>) -> MutexGuard<'_, Seen> {
    seen.lock().unwrap_or_else(|p| p.into_inner())
}

fn around(r: &Rect, by: i32) -> Rect {
    Rect::new(r.x - by, r.y - by, r.w + 2 * by, r.h + 2 * by)
}

impl Seen {
    /// The windows there are, listed at this moment.
    pub(super) fn list(&mut self, all: &[Window], notices: bool, taken: Instant, own: &[u32]) {
        let had = &mut self.listed[notices as usize];
        // The other one was quicker.
        if had.0.is_some_and(|t| t >= taken) {
            return;
        }
        let from = had.0.replace(taken);
        let was = std::mem::replace(&mut had.1, all.to_vec());
        let Some(from) = from else { return };
        let others = |w: &&Window| !w.shell && !mine(w, own);
        for w in all.iter().filter(others) {
            match was.iter().find(|o| o.id == w.id) {
                None => self.put(What::Came, Some(w), notices, w.rect, from, taken, Duration::ZERO),
                Some(o) if o.title != w.title && !w.popup && !notices => self.put(What::Title, Some(w), false, w.rect, from, taken, Duration::ZERO),
                Some(o) if o.minimised != w.minimised => self.put(What::State, Some(w), false, w.rect, from, taken, Duration::ZERO),
                _ => 0,
            };
        }
        for o in was.iter().filter(others).filter(|o| !all.iter().any(|w| w.id == o.id)) {
            if !o.popup && !notices {
                self.put(What::Closed, Some(o), false, o.rect, from, taken, Duration::ZERO);
            } else if let Some(t) = self.things.iter_mut().rev().find(|t| t.what == What::Came && t.id() == o.id) {
                t.over = true;
            }
        }
    }

    /// Something happened: a new thing, or more of one that goes on. Its
    /// number.
    #[allow(clippy::too_many_arguments)]
    fn put(&mut self, what: What, window: Option<&Window>, notice: bool, area: Rect, from: Instant, at: Instant, slack: Duration) -> u64 {
        let id = window.map_or(0, |w| w.id);
        let mut gaps = Vec::new();
        if matches!(what, What::Changed | What::Title) {
            for goes in [true, false] {
                let near = |t: &Thing| what == What::Title || !around(&t.area, 24).meet(&area).empty();
                let Some(t) = self.things.iter_mut().rev().find(|t| t.what == what && t.id() == id && t.goes == goes && !t.over && near(t)) else { continue };
                let gap = at.saturating_duration_since(t.until);
                // Far more than what was going on there: something else.
                let other = what == What::Changed && goes && t.area.join(&area).area() > t.area.area() * 2 + 4_000;
                if !other && gap <= t.pause() {
                    t.area = t.area.join(&area);
                    (t.from, t.until, t.slack) = (from, at, slack);
                    t.times += 1;
                    t.goes |= t.times >= 4 && at.saturating_duration_since(t.at) >= LASTS;
                    if let Some(w) = window {
                        t.window = Some(w.clone());
                    }
                    return t.no;
                }
                if !goes {
                    gaps = t.gaps.iter().rev().take(2).rev().copied().chain([gap]).collect();
                }
            }
        }
        self.count += 1;
        let goes = alike(&gaps);
        self.things.push_back(Thing { no: self.count, what, window: window.cloned(), notice, area, at, until: at, from, times: 1, gaps, slack, goes, over: false, words: String::new() });
        if self.things.len() > THINGS {
            self.things.pop_front();
        }
        self.count
    }

    /// How it looked, or looks now, for whoever asks later.
    fn keep(&mut self, no: u64, at: Instant, p: Picture) {
        // Of what moves four a second are enough, and the last.
        let mut mine = self.frames.iter_mut().rev().filter(|f| f.0 == no);
        if let (Some(last), Some(before)) = (mine.next(), mine.next()) {
            if at.saturating_duration_since(before.1) < OFTEN && at >= last.1 {
                self.bytes = self.bytes - last.2.rgb.len() + p.rgb.len();
                *last = (no, at, p);
                return;
            }
        }
        self.bytes += p.rgb.len();
        self.frames.push_back((no, at, p));
        while self.bytes > ROOM {
            let Some(f) = self.frames.pop_front() else { break };
            self.bytes -= f.2.rgb.len();
        }
    }

    /// What has stopped has stopped, and old pictures go.
    fn sweep(&mut self, now: Instant) {
        for t in self.things.iter_mut().filter(|t| t.goes && !t.over) {
            t.over = now.saturating_duration_since(t.until) > t.pause();
        }
        while self.frames.front().is_some_and(|f| now.saturating_duration_since(f.1) > WHILE) {
            if let Some(f) = self.frames.pop_front() {
                self.bytes -= f.2.rgb.len();
            }
        }
    }

    /// Nobody watches from now on.
    fn rest(&mut self, now: Instant, why: &str) {
        self.since = None;
        if self.resting.is_none() {
            self.resting = Some((now, why.into()));
        }
        self.covered.clear();
    }

    /// It watches (again).
    fn wake(&mut self, now: Instant) {
        if self.since.is_none() {
            self.since = Some(now);
            if let Some((from, why)) = self.resting.take() {
                let no = self.put(What::Unseen, None, false, Rect::default(), from, from, Duration::ZERO);
                if let Some(t) = self.things.iter_mut().rev().find(|t| t.no == no) {
                    (t.until, t.words) = (now, why);
                }
            }
        }
    }

    /// Whether this is news for a session.
    fn new_to(told: &Told, t: &Thing) -> bool {
        match told.marks.get(&t.no) {
            None => t.no > told.upto,
            Some((goes, over, until)) if t.what == What::Changed || t.what == What::Title => t.goes && !goes || t.over && *goes && !over || !t.goes && t.until > *until,
            Some(_) => false,
        }
    }

    /// What this session has not been told. `but`: the window it works in and
    /// since when; what changes in there is told by the answer itself.
    fn fresh(&self, told: &Told, but: Option<(u64, Instant)>, work: &Work) -> Vec<Thing> {
        let shown = |t: &Thing| {
            let inside = matches!(t.what, What::Changed | What::State);
            // Seen while its last call was still being answered.
            let answered = told.done.is_some_and(|(id, at)| inside && t.id() == id && t.from < at && t.at < at + PAUSE && !t.goes);
            answered || t.menu_of(work, told.acted) || but.is_some_and(|(id, since)| inside && t.id() == id && t.at >= since)
        };
        self.things.iter().filter(|t| Self::new_to(told, t) && !shown(t)).cloned().collect()
    }

    /// The windows of which there are pictures.
    #[cfg(test)]
    pub(super) fn pictured(&self) -> Vec<u64> {
        self.things.iter().filter(|t| self.frames.iter().any(|f| f.0 == t.no)).map(Thing::id).collect()
    }

    fn pid(&self, window: Option<u64>) -> Option<u32> {
        self.listed[0].1.iter().find(|w| Some(w.id) == window).map(|w| w.pid)
    }

    fn mark(&self, told: &mut Told) {
        told.marks = self.things.iter().map(|t| (t.no, (t.goes, t.over, t.until))).collect();
        told.upto = self.count;
    }
}

/// What looks: on a thread and a connection of its own, or with the hands'.
#[derive(Default)]
pub(super) struct Eye {
    /// The screens and how they looked last.
    kept: Vec<(Rect, Option<Picture>)>,
    /// All windows, notices first, the topmost first.
    windows: Vec<Window>,
    own: Vec<u32>,
    listed: Option<Instant>,
    /// What listing them cost, and whether they are to be listed again.
    price: Duration,
    again: bool,
    /// When it looked last and what that cost.
    looked: Option<Instant>,
    cost: Duration,
    /// When anything was last different.
    stirred: Option<Instant>,
    /// Places that are to be looked at.
    due: Vec<Rect>,
    /// Covered windows: how they looked, when, and how long until next time.
    behind: HashMap<u64, (Option<Picture>, Instant, Duration)>,
    spared: Option<Instant>,
    /// Whose words are still to be read, and how often that was tried.
    unread: Vec<(Window, u64, u32, Instant)>,
    /// No picture could be taken.
    dark: bool,
    /// An answer waits for this look.
    now: bool,
}

impl Eye {
    /// Look once. The hands may read and write what was seen meanwhile.
    pub(super) fn look(&mut self, desk: &mut dyn Desk, seen: &Mutex<Seen>, news: Stirred) {
        let now = Instant::now();
        self.again |= news.windows;
        let age = self.listed.map_or(Duration::MAX, |l| now.duration_since(l));
        if age >= LISTED[!news.told as usize] || self.again && age >= self.price * BUSY {
            self.again = false;
            self.list(desk, seen);
            self.price = now.elapsed();
        }
        self.read(desk, seen);
        self.due.extend(news.places);
        let since = self.looked.map_or(Duration::MAX, |l| now.duration_since(l));
        let calm = self.stirred.is_none_or(|s| now.duration_since(s) > PAUSE);
        let wants = if news.told { !self.due.is_empty() && since >= self.cost * BUSY } else { since >= OFTEN.max(self.cost * if calm { CALM } else { BUSY }).min(SELDOM) };
        // For an answer it looks once more, where that takes no time.
        let asked = std::mem::take(&mut self.now) && !news.told && since > BEAT && self.cost < Duration::from_millis(60);
        if wants || asked || since >= OFTEN && self.kept.iter().any(|k| k.1.is_none()) {
            let places = std::mem::take(&mut self.due);
            self.compare(desk, seen, if news.told { Some(places) } else { None });
        }
        self.behind(desk, seen);
        lock(seen).sweep(Instant::now());
    }

    fn list(&mut self, desk: &mut dyn Desk, seen: &Mutex<Seen>) {
        let at = Instant::now();
        self.listed = Some(at);
        self.own = desk.own();
        if let Ok(screens) = desk.screens() {
            let now: Vec<Rect> = screens.iter().map(|s| s.rect).collect();
            if now.iter().ne(self.kept.iter().map(|k| &k.0)) {
                self.kept = now.iter().map(|r| (*r, None)).collect();
                lock(seen).screens = now;
            }
        }
        let Ok(all) = desk.windows() else { return };
        let notices = desk.notices().unwrap_or_default();
        let mut s = lock(seen);
        let had = s.count;
        s.list(&all, false, at, &self.own);
        s.list(&notices, true, at, &self.own);
        // The hands may have listed a window first: its words are missing all
        // the same.
        let small = |r: &Rect| self.kept.first().is_some_and(|k| r.area() * 6 < k.0.area());
        for t in s.things.iter().rev().take(60).filter(|t| t.what == What::Came && t.words.is_empty() && (t.no > had || at.saturating_duration_since(t.at) < PAUSE)) {
            let Some(w) = &t.window else { continue };
            if (t.notice || w.popup || !w.front && small(&w.rect)) && guard::persons(w).is_none() && !self.unread.iter().any(|u| u.1 == t.no) {
                self.unread.push((w.clone(), t.no, 0, at));
            }
        }
        drop(s);
        self.windows = notices.into_iter().chain(all).collect();
    }

    /// What a menu or a notice says. It may be drawn before it can be read.
    fn read(&mut self, desk: &mut dyn Desk, seen: &Mutex<Seen>) {
        let now = Instant::now();
        let Some(i) = self.unread.iter().position(|u| u.3 <= now) else { return };
        let (w, no, tries, _) = self.unread.swap_remove(i);
        let mut words: Vec<String> = Vec::new();
        for n in desk.tree(w.id, 80).map(|t| t.nodes).unwrap_or_default() {
            let said = squash(&n.name);
            if !n.secret && n.role != "window" && !said.is_empty() && !words.iter().any(|o| o.contains(&said)) {
                words.push(said);
            }
        }
        if !words.is_empty() {
            if let Some(t) = lock(seen).things.iter_mut().rev().find(|t| t.no == no) {
                t.words = cap(&words.join(" · "), 300);
            }
        } else if tries < 6 && self.windows.iter().any(|o| o.id == w.id) {
            self.unread.push((w, no, tries + 1, now + Duration::from_millis(60) * (tries + 1)));
        }
    }

    /// Whose place that is: the topmost window there.
    fn owner(&self, r: &Rect) -> Option<&Window> {
        let (x, y) = r.center();
        self.windows.iter().find(|w| !w.minimised && w.rect.holds(x, y))
    }

    /// Compare the places, or all there is, with how they looked.
    fn compare(&mut self, desk: &mut dyn Desk, seen: &Mutex<Seen>, places: Option<Vec<Rect>>) {
        let began = Instant::now();
        let from = self.looked.unwrap_or(began);
        let mut found: Vec<(Rect, Picture, Picture)> = Vec::new();
        let (mut any, mut failed) = (false, false);
        for i in 0..self.kept.len() {
            let screen = self.kept[i].0;
            let parts: Vec<Rect> = match &places {
                Some(p) if self.kept[i].1.is_some() => {
                    let mut parts: Vec<Rect> = p.iter().map(|r| r.meet(&screen)).filter(|r| !r.empty()).collect();
                    // Many small ones cost more than the one that holds them.
                    if parts.len() > 8 || parts.iter().map(Rect::area).sum::<i64>() * 2 > screen.area() {
                        parts = vec![parts.iter().fold(Rect::default(), |a, r| a.join(r))];
                    }
                    parts
                }
                _ => vec![screen],
            };
            for r in parts {
                let Ok(p) = desk.capture(r) else {
                    failed = true;
                    continue;
                };
                any = true;
                let now = p.sized(r.w as u32, r.h as u32);
                if self.kept[i].1.is_none() {
                    self.kept[i].1 = Some(now);
                    continue;
                }
                let Some(kept) = &mut self.kept[i].1 else { continue };
                let was = kept.cut(Rect::new(r.x - screen.x, r.y - screen.y, r.w, r.h));
                let mut changed = now.changes(&was);
                if changed.is_empty() {
                    continue;
                }
                kept.lay(&now, r.x - screen.x, r.y - screen.y);
                if changed.len() > 60 {
                    changed = vec![changed.iter().fold(Rect::default(), |a, c| a.join(c))];
                }
                for c in changed {
                    let cut = around(&c, 12);
                    found.push((Rect::new(c.x + r.x, c.y + r.y, c.w, c.h), was.cut(cut).within(KEPT), now.cut(cut).within(KEPT)));
                }
            }
        }
        let at = Instant::now();
        let mut s = lock(seen);
        if failed && !any && !self.dark {
            self.dark = true;
            s.rest(at, "no picture of the screen could be taken: it is locked, off or not allowed");
        } else if any && std::mem::take(&mut self.dark) {
            s.wake(at);
        }
        for (area, was, now) in found {
            let w = self.owner(&area).cloned();
            let w = w.as_ref();
            if w.is_some_and(|w| mine(w, &self.own)) {
                continue;
            }
            self.stirred = Some(at);
            let no = s.put(What::Changed, w, w.is_some_and(|w| w.popup), area, from, at, Duration::ZERO);
            if w.is_some_and(|w| guard::persons(w).is_some()) {
                continue;
            }
            if !s.frames.iter().any(|f| f.0 == no) {
                s.keep(no, from, was);
            }
            s.keep(no, at, now);
        }
        drop(s);
        self.looked = Some(began);
        self.cost = began.elapsed();
    }

    /// One of the windows that others cover, whichever waits longest.
    fn behind(&mut self, desk: &mut dyn Desk, seen: &Mutex<Seen>) {
        let now = Instant::now();
        let all = &self.windows;
        let covered: Vec<Window> = all.iter().filter(|w| !w.shell && !w.popup && !w.minimised && !w.rect.empty() && !mine(w, &self.own) && guard::persons(w).is_none() && Hands::covered(w, all)).cloned().collect();
        self.behind.retain(|id, _| covered.iter().any(|w| w.id == *id));
        if self.spared.is_none_or(|s| now >= s) {
            // None: not yet due.
            let wait = |w: &Window| self.behind.get(&w.id).map_or(Some(Duration::MAX), |(_, at, every)| now.duration_since(*at).checked_sub(*every));
            let next = covered.iter().filter_map(|w| Some((wait(w)?, w))).max_by_key(|(d, _)| *d).map(|(_, w)| w.clone());
            if let Some(w) = &next {
                let p = desk.portrait(w.id).ok().flatten().filter(|p| !p.plain()).map(|p| p.within(KEPT * 2));
                let at = Instant::now();
                self.spared = Some(at + (at - now) * CALM);
                let had = self.behind.remove(&w.id);
                let mut every = had.as_ref().map_or(COVERED[0], |h| (h.2 * 3 / 2).min(COVERED[1]));
                if let (Some(p), Some((Some(was), from, _))) = (&p, &had) {
                    let changed = p.changes(was);
                    if !changed.is_empty() {
                        every = COVERED[0];
                        let k = w.rect.w as f64 / p.w.max(1) as f64;
                        let mut s = lock(seen);
                        for c in changed.iter().take(60) {
                            let big = |n: i32| (n as f64 * k) as i32;
                            let area = Rect::new(w.rect.x + big(c.x), w.rect.y + big(c.y), big(c.w), big(c.h));
                            let no = s.put(What::Changed, Some(w), false, area, *from, at, every);
                            if !s.frames.iter().any(|f| f.0 == no) {
                                s.keep(no, *from, was.cut(around(c, 12)));
                            }
                            s.keep(no, at, p.cut(around(c, 12)));
                        }
                    }
                }
                self.behind.insert(w.id, (p, at, every));
            }
        }
        let ages = covered.into_iter().filter_map(|w| self.behind.get(&w.id).map(|b| (b.0.is_some().then_some(b.1), w)).map(|(at, w)| (w, at))).collect();
        lock(seen).covered = ages;
    }
}

/// Opens the desktop once more, for the eye alone.
pub type Opener = Box<dyn Fn() -> Result<Box<dyn Desk>> + Send>;

enum Order {
    Watch,
    Rest,
}

enum Way {
    /// Nobody watches between the calls; `Some`: and why.
    Off(Option<String>),
    /// With the hands' own connection, between what they do.
    Here(Box<Eye>),
    Apart(Sender<Order>),
}

/// The eye as the hands have it.
pub(super) struct Sight {
    pub(super) seen: Arc<Mutex<Seen>>,
    way: Way,
    on: bool,
    /// On the person's own desktop: they are shown that it is watched.
    theirs: bool,
}

/// How many desktops are being watched.
static WATCHED: Mutex<usize> = Mutex::new(0);
/// Whoever shows the person that the desktop is watched sets this: told each
/// time it begins and ends.
pub static WATCHING: std::sync::OnceLock<fn(bool)> = std::sync::OnceLock::new();

fn show(on: bool) {
    let now = {
        let mut n = WATCHED.lock().unwrap_or_else(|p| p.into_inner());
        *n = if on { *n + 1 } else { n.saturating_sub(1) };
        *n
    };
    if let Some(told) = WATCHING.get().filter(|_| now == on as usize) {
        told(on);
    }
}

impl Default for Sight {
    fn default() -> Sight {
        Sight::by(Way::Off(None))
    }
}

impl Drop for Sight {
    fn drop(&mut self) {
        self.rest("Meccha ended");
    }
}

impl Sight {
    fn by(way: Way) -> Sight {
        Sight { seen: Arc::default(), way, on: false, theirs: true }
    }

    fn off(why: &str) -> Sight {
        Sight::by(Way::Off(Some(why.into())))
    }

    fn here() -> Sight {
        Sight::by(Way::Here(Box::default()))
    }

    fn apart(open: Opener) -> Sight {
        let (tx, rx) = channel();
        let sight = Sight::by(Way::Apart(tx));
        let seen = sight.seen.clone();
        match std::thread::Builder::new().name("desk eye".into()).spawn(move || watch(&open, &seen, &rx)) {
            Ok(_) => sight,
            Err(_) => Sight::here(),
        }
    }

    pub(super) fn on(&self) -> bool {
        self.on
    }

    /// Whether the hands have to look for it between the calls.
    pub(super) fn by_hand(&self) -> bool {
        self.on && matches!(self.way, Way::Here(_))
    }

    fn why_off(&self) -> Option<&str> {
        match &self.way {
            Way::Off(why) => why.as_deref(),
            _ => None,
        }
    }

    /// The computer is used: from now on it watches.
    pub(super) fn wake(&mut self) {
        if self.on || matches!(self.way, Way::Off(_)) {
            return;
        }
        if let Way::Apart(tx) = &self.way {
            if tx.send(Order::Watch).is_err() {
                self.way = Way::Off(Some("the eye could not be opened".into()));
                return;
            }
        }
        self.on = true;
        lock(&self.seen).wake(Instant::now());
        if self.theirs {
            show(true);
        }
    }

    pub(super) fn rest(&mut self, why: &str) {
        if !std::mem::take(&mut self.on) {
            return;
        }
        match &mut self.way {
            Way::Apart(tx) => drop(tx.send(Order::Rest)),
            // What it knew of the screens is old when it wakes.
            Way::Here(eye) => **eye = Eye::default(),
            Way::Off(_) => {}
        }
        let mut s = lock(&self.seen);
        s.rest(Instant::now(), why);
        s.frames.clear();
        s.bytes = 0;
        drop(s);
        if self.theirs {
            show(false);
        }
    }

    /// Look, where the hands' own connection is used for it; `now`: for an
    /// answer.
    pub(super) fn step(&mut self, desk: &mut dyn Desk, now: bool) {
        if let Way::Here(eye) = &mut self.way {
            if self.on {
                eye.now = now;
                let news = desk.stirred(Duration::ZERO);
                eye.look(desk, &self.seen, news);
            }
        }
    }
}

/// The eye's own thread.
fn watch(open: &Opener, seen: &Mutex<Seen>, rx: &Receiver<Order>) {
    while let Ok(order) = rx.recv() {
        if matches!(order, Order::Rest) {
            continue;
        }
        let mut desk = match open() {
            Ok(d) => d,
            Err(e) => {
                lock(seen).rest(Instant::now(), &e);
                continue;
            }
        };
        let mut eye = Eye::default();
        loop {
            match rx.try_recv() {
                Ok(Order::Rest) | Err(TryRecvError::Disconnected) => break,
                Ok(Order::Watch) | Err(TryRecvError::Empty) => {}
            }
            let news = desk.stirred(BEAT);
            // What goes wrong in one look is no reason to see nothing more.
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| eye.look(desk.as_mut(), seen, news))).is_err() {
                eye = Eye::default();
                std::thread::sleep(OFTEN);
            }
        }
        desk.rest();
    }
}

/// "bottom right", for whoever has no picture to look at.
fn whereabouts(r: &Rect, screens: &[Rect]) -> String {
    let (x, y) = r.center();
    let Some((i, s)) = screens.iter().enumerate().find(|(_, s)| s.holds(x, y)) else { return String::new() };
    let of = if screens.len() > 1 { format!(" of screen {}", i + 1) } else { String::new() };
    if r.area() * 10 > s.area() * 6 {
        return if of.is_empty() { "nearly everywhere".into() } else { format!("nearly all{of}") };
    }
    let third = |at: i32, from: i32, len: i32| ((at - from) * 3 / len.max(1)).clamp(0, 2) as usize;
    let up = ["top", "", "bottom"][third(y, s.y, s.h)];
    let across = ["left", "", "right"][third(x, s.x, s.w)];
    let words = format!("{up} {across}");
    format!("{}{of}", if words.trim().is_empty() { "in the middle" } else { words.trim() })
}

/// "(12 s ago)", where that is worth saying.
fn ago(at: Instant, now: Instant) -> String {
    let d = now.saturating_duration_since(at);
    match d.as_secs() {
        _ if d < PAUSE => String::new(),
        s if s < 120 => format!(" ({:.0} s ago)", d.as_secs_f64()),
        s => format!(" ({} min ago)", s / 60),
    }
}

fn long(d: Duration) -> String {
    if d.as_secs() < 120 { format!("{:.0} s", d.as_secs_f64().max(1.0)) } else { format!("{} min", d.as_secs() / 60) }
}

impl Hands {
    /// The same, with an eye on the whole desktop between the calls: `open`
    /// opens the desktop for it once more; without it the hands' own
    /// connection is used, which is slower.
    pub fn watching(mut self, open: Option<Opener>) -> Hands {
        self.sight = open.map_or_else(Sight::here, Sight::apart);
        self.sight.theirs = self.desk.sole().is_none();
        self
    }

    /// Nobody can watch this desktop between the calls, for this reason.
    pub fn unwatched(mut self, why: &str) -> Hands {
        self.sight = Sight::off(why);
        self
    }

    /// The person broke off what this session does: it rests until the
    /// computer is used again.
    pub fn close_eye(&mut self, session: &str) {
        if self.sessions.contains_key(session) {
            self.sight.rest("the person stopped you");
        }
    }

    /// Whether a window or a notice came up that this session was not told
    /// of. Quick: asked with every beat.
    pub(super) fn stirs(&self, session: &str, but: Option<(u64, Instant)>) -> bool {
        let Some(s) = self.sessions.get(session) else { return false };
        let told = &s.told;
        let seen = lock(&self.sight.seen);
        let work = Work { pid: seen.pid(but.map(|b| b.0).or(s.window)), acts: self.did.filter(|d| *d >= self.began).map(|_| self.began) };
        told.begun && seen.things.iter().rev().take_while(|t| t.no > told.upto).any(|t| t.what == What::Came && !t.menu_of(&work, told.acted))
    }

    /// Put a picture beside the one that places are said in, which stays the
    /// last. Its number.
    fn aside(&mut self, session: &str, p: Picture, area: Rect) -> (u32, Frame, Picture) {
        let small = p.clone().within(WHOLE);
        let frame = Frame { area, w: small.w, h: small.h, window: None };
        // It is of a while ago: a window that was only the person's may be
        // closed by now.
        let was = lock(&self.sight.seen).things.iter().any(|t| t.window.as_ref().is_some_and(|w| guard::persons(w).is_some()));
        let private = was || self.private(&area);
        let s: &mut Session = self.session(session);
        s.count = super::next_number(session, s.count);
        if !private {
            s.kept.push(super::Kept { number: s.count, picture: p, seen: (small.w, small.h), of: "the desktop, a while before".into(), words: Vec::new(), aside: true });
        }
        let at = s.frames.len().saturating_sub(1);
        s.frames.insert(at, (s.count, frame.clone()));
        let at = s.shots.len().saturating_sub(1);
        s.shots.insert(at, Shot { number: s.count, picture: small.clone(), whole: None, frame: frame.clone(), at: Instant::now(), names: Default::default() });
        (s.count, frame, small)
    }

    fn named_so(&mut self, session: &str, t: &Thing) -> String {
        match &t.window {
            None => "the desktop".into(),
            Some(w) if t.notice || w.popup => format!("a menu, hint or notice of {}", if w.program.is_empty() { &w.file } else { &w.program }),
            Some(w) if w.shell => if w.title.is_empty() { w.program.clone() } else { w.title.clone() },
            // Its title may be a secret too.
            Some(w) if guard::persons(w).is_some() => format!("{} (the person's own: only they work in it)", w.program),
            Some(w) => self.label(session, w),
        }
    }

    /// The things as lines, those of one window together, with so many places
    /// each. `clock`: how a moment is said.
    fn lines(&mut self, session: &str, things: &[Thing], most: usize, frame: Option<&Frame>, screens: &[Rect], clock: &dyn Fn(&Thing) -> String) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut done: Vec<u64> = Vec::new();
        for t in things {
            if done.contains(&t.no) {
                continue;
            }
            let who = self.named_so(session, t);
            let front = t.window.as_ref().is_some_and(|w| w.front);
            let place = |t: &Thing| {
                let at = frame.map(|f| (f.back(t.area.x, t.area.y), f.back(t.area.x + t.area.w, t.area.y + t.area.h)));
                let at = at.map(|(a, b)| format!(" [{},{},{},{}]", a.0, a.1, (b.0 - a.0).max(1), (b.1 - a.1).max(1))).unwrap_or_default();
                format!("{}{at}", whereabouts(&t.area, screens))
            };
            let line = match t.what {
                What::Came => {
                    let says = if t.words.is_empty() { String::new() } else { format!(": \"{}\"", t.words) };
                    let mute = if t.words.is_empty() && t.notice { ", its words cannot be read here: look at the picture" } else { "" };
                    let gone = if t.over { ", gone again" } else { "" };
                    let at = if t.notice || t.window.as_ref().is_some_and(|w| w.popup) { format!(", {}", place(t)) } else { String::new() };
                    format!("{who}: came up{}{at}{says}{mute}{gone}{}", if front { ", in front" } else { "" }, clock(t))
                }
                What::Closed => format!("{who}: closed{}", clock(t)),
                What::Title => format!("{who}: this is its title now{}{}", if t.goes { ", it keeps changing (goes on)" } else { "" }, clock(t)),
                What::State => format!("{who}: {}{}", if t.window.as_ref().is_some_and(|w| w.minimised) { "minimised" } else { "brought back" }, clock(t)),
                What::Unseen => format!("not watched for {}: {}", long(t.until.saturating_duration_since(t.at)), t.words),
                What::Changed => {
                    // How things stand with it: all alike of this window.
                    let same: Vec<&Thing> = things.iter().filter(|o| o.what == What::Changed && o.id() == t.id() && (o.goes, o.over) == (t.goes, t.over) && !done.contains(&o.no)).collect();
                    done.extend(same.iter().map(|o| o.no));
                    let mut places: Vec<String> = Vec::new();
                    for &o in &same {
                        let p = place(o);
                        if !places.contains(&p) {
                            places.push(p);
                        }
                    }
                    let more = places.len().saturating_sub(most);
                    places.truncate(most);
                    let more = if more > 0 { format!(" and {more} more places (watch with \"since\" lists them)") } else { String::new() };
                    let last = same.iter().max_by_key(|o| o.until).map_or_else(String::new, |&o| clock(o));
                    let how = match (t.goes, t.over) {
                        (true, true) => "has stopped changing",
                        (true, false) => "changes all the time (goes on)",
                        _ => "changed",
                    };
                    format!("{who}: {how}, {}{more}{last}", places.join("; "))
                }
            };
            done.push(t.no);
            out.push(line);
        }
        out
    }

    /// What happened anywhere on the desktop that this session has not been
    /// told, and from now on it has. `but`: the window that is worked in and
    /// since when: what changes inside it from then on is left out, what
    /// comes up over it is not.
    pub(super) fn happened(&mut self, session: &str, but: Option<(u64, Instant)>) -> Happened {
        let seen = self.sight.seen.clone();
        // What is listed only just now is not listed again.
        if lock(&seen).listed[0].0.is_none_or(|t| t.elapsed() > Duration::from_millis(50)) {
            let _ = self.windows(session);
        }
        self.sight.step(self.desk.as_mut(), true);
        let all = lock(&seen).listed[0].1.clone();
        let s = self.session(session);
        s.met = all.iter().map(|w| w.id).collect();
        for w in all.iter().filter(|w| !w.popup) {
            if !s.order.contains(&w.id) {
                s.order.push(w.id);
            }
        }
        let now = Instant::now();
        let began = self.began;
        let acts = self.did.filter(|d| *d >= began).map(|_| began);
        let (things, lost, screens, work, acted) = {
            let mut s = lock(&seen);
            s.sweep(now);
            let of = self.sessions.entry(session.to_string()).or_default();
            let work = Work { pid: s.pid(but.map(|b| b.0).or(of.window)), acts };
            let told = &mut of.told;
            // What was before its first call is no news.
            let begun = std::mem::replace(&mut told.begun, true);
            let things = if begun { s.fresh(told, but, &work) } else { s.things.iter().filter(|t| t.at >= began && t.what != What::Changed && !t.menu_of(&work, None)).cloned().collect() };
            let lost = if begun { s.things.front().map_or(0, |t| t.no.saturating_sub(told.upto + 1)) } else { 0 };
            s.mark(told);
            (things, lost, s.screens.clone(), work, told.acted)
        };
        if things.is_empty() {
            return Happened::default();
        }
        let urgent = things.iter().any(|t| t.what == What::Came);
        let inside = |t: &Thing| but.is_some_and(|b| b.0 == t.id());
        // A hint on what it just did is said in words; that is enough.
        let elsewhere = things.iter().any(|t| !inside(t) && !t.over && matches!(t.what, What::Changed | What::Came) && !(t.notice && t.follows(&work, acted)));
        let whole = screens.iter().fold(Rect::default(), |a, s| a.join(s));
        let mut given = None;
        if elsewhere && self.session(session).sees && self.sight.on() && !whole.empty() && self.desk.closed().is_none() {
            if let Some(p) = self.desk.capture(whole).ok().filter(|p| !p.plain()) {
                given = Some(self.aside(session, p, whole));
            }
        }
        let frame = given.as_ref().map(|g| g.1.clone());
        let (mut earlier, mut later): (Vec<Thing>, Vec<Thing>) = things.into_iter().partition(|t| t.at < began);
        // Windows first: they matter more than what moves.
        for all in [&mut earlier, &mut later] {
            all.sort_by_key(|t| (t.what == What::Changed, t.at));
        }
        let mut out = Happened { urgent, ..Happened::default() };
        // What comes of the call itself is said as short as ever.
        for t in later.iter().filter(|t| !t.notice && matches!(t.what, What::Came | What::Closed | What::Title) && !t.window.as_ref().is_some_and(|w| w.popup)) {
            let who = self.named_so(session, t);
            out.now.push_str(&match t.what {
                What::Came => format!("New window: {who}{}\n", if t.window.as_ref().is_some_and(|w| w.front) { ", in front" } else { "" }),
                What::Title => format!("Window title now: {who}\n"),
                _ => format!("Closed: {who}\n"),
            });
        }
        later.retain(|t| t.notice || !matches!(t.what, What::Came | What::Closed | What::Title) || t.window.as_ref().is_some_and(|w| w.popup));
        let seconds = |all: &[Thing]| all.iter().map(|t| now.saturating_duration_since(t.at).as_secs() + 1).max().unwrap_or(1).min(WHILE.as_secs());
        for (all, head, to) in [(earlier, "Since the last answer:", &mut out.before), (later, "Meanwhile:", &mut out.now)] {
            let lines = self.lines(session, &all, 6, frame.as_ref(), &screens, &|t: &Thing| ago(t.until, now));
            if lines.is_empty() {
                continue;
            }
            to.push_str(head);
            to.push('\n');
            for l in lines.iter().take(LINES) {
                to.push_str(&format!("- {l}\n"));
            }
            if lines.len() > LINES {
                to.push_str(&format!("- … {} more ({{\"action\":\"watch\",\"since\":{}}} shows them)\n", lines.len() - LINES, seconds(&all)));
            }
        }
        if lost > 0 {
            out.before.push_str(&format!("- {lost} older things are no longer known\n"));
        }
        if let Some((n, f, p)) = given {
            out.before.push_str(&format!("Picture {n}, the small one, is the whole desktop ({}x{}): places above are its pixels, and a step means them with \"picture\":{n}.\n", f.w, f.h));
            out.picture = Some(p);
        }
        out
    }

    /// The same for an answer: a picture goes along, and where nothing
    /// happened, or nobody could see, that is said. Before the call, and since.
    pub(super) fn heard(&mut self, run: &mut Run, but: Option<(u64, Instant)>) -> (String, String) {
        let session = run.ask.session.clone();
        let again = self.session(&session).told.begun;
        let h = self.happened(&session, but);
        run.beside.extend(h.picture);
        let mut before = h.before;
        if again && lock(&self.sight.seen).since.is_some() && before.is_empty() && h.now.is_empty() {
            before.push_str("Nothing else happened on the desktop.\n");
        }
        before.push_str(&self.unseen(&session));
        (before, h.now)
    }

    /// What cannot be seen, as a fact, and how old the rest is.
    fn unseen(&mut self, session: &str) -> String {
        if let Some(why) = self.sight.why_off().map(str::to_string) {
            let told = &mut self.session(session).told;
            return if std::mem::replace(&mut told.unseen, true) { String::new() } else { format!("Between your calls nobody watches this desktop: {why}.\n") };
        }
        if !self.sight.on() {
            return String::new();
        }
        let now = Instant::now();
        let (covered, resting) = {
            let s = lock(&self.sight.seen);
            (s.covered.clone(), s.resting.clone())
        };
        if let Some((since, why)) = resting {
            return format!("The desktop has not been watched for {}: {why}.\n", long(now.saturating_duration_since(since)));
        }
        let (mut old, mut blind) = (Vec::new(), Vec::new());
        let current = self.session(session).window;
        for (w, at) in covered.iter().filter(|(w, _)| Some(w.id) != current) {
            let name = |h: &mut Hands| h.label(session, w).split(' ').next().unwrap_or_default().to_string();
            match at {
                Some(at) if now.saturating_duration_since(*at) >= Duration::from_secs(5) => old.push(format!("{} {} ago", name(self), long(now.saturating_duration_since(*at)))),
                None if !self.session(session).told.blind.contains(&w.id) => {
                    self.session(session).told.blind.push(w.id);
                    blind.push(self.label(session, w));
                }
                _ => {}
            }
        }
        let mut out = String::new();
        if !old.is_empty() {
            out.push_str(&format!("Covered windows were last looked at: {}.\n", old.join(", ")));
        }
        for b in blind {
            out.push_str(&format!("Could not look into {b}: others cover it and it gives no picture of itself.\n"));
        }
        out
    }

    /// `watch` with `since`: what happened in the last seconds, from what the
    /// eye kept.
    pub(super) fn past(&mut self, run: &mut Run, seconds: f64, window: Option<Window>, from: usize) -> Result<(String, Option<Picture>)> {
        let session = run.ask.session.clone();
        if let Some(why) = self.sight.why_off() {
            return Err(format!("nobody watches this desktop between your calls: {why}. watch without \"since\" looks from now on"));
        }
        self.sight.step(self.desk.as_mut(), true);
        let now = Instant::now();
        let start = now.checked_sub(Duration::from_secs_f64(seconds.clamp(0.5, 86_400.0))).unwrap_or(now);
        let meant = |t: &Thing| t.until >= start && window.as_ref().is_none_or(|w| w.id == t.id());
        let seen = self.sight.seen.clone();
        let (things, picked, since, screens) = {
            let s = lock(&seen);
            let things: Vec<Thing> = s.things.iter().filter(|t| meant(t)).cloned().collect();
            let mut frames: Vec<&(u64, Instant, Picture)> = s.frames.iter().filter(|f| f.1 >= start && things.iter().any(|t| t.no == f.0)).collect();
            frames.sort_by_key(|f| f.1);
            let most = 16.min(frames.len());
            let picked: Vec<(Instant, Picture)> = (0..most).map(|i| frames[i * (frames.len() - 1) / (most - 1).max(1)]).map(|f| (f.1, f.2.clone())).collect();
            (things, picked, s.since, s.screens.clone())
        };
        let clock = |at: Instant| at.saturating_duration_since(start).as_secs_f64();
        let mut out = format!("The last {} on the desktop. Times count from its beginning; places are pixels of the whole desktop.\n", long(now.saturating_duration_since(start)));
        if since.is_none_or(|s| s > start) {
            out.push_str(&format!("It was watched without a break only from {:.1} s on.\n", since.map_or(clock(now), clock)));
        }
        // In the pixels of the desktop itself: there may be no picture yet.
        let whole = screens.iter().fold(Rect::default(), |a, s| a.join(s));
        let frame = Frame { area: whole, w: whole.w.max(1) as u32, h: whole.h.max(1) as u32, window: None };
        let lines = self.lines(&session, &things, usize::MAX, Some(&frame), &screens, &|t: &Thing| format!(" ({:.1} to {:.1} s)", clock(t.at), clock(t.until)));
        if lines.is_empty() {
            out.push_str("Nothing happened that could be seen.\n");
        }
        for l in lines.iter().skip(from).take(PAGE) {
            out.push_str(&format!("- {l}\n"));
        }
        let left = lines.len().saturating_sub(from + PAGE);
        if left > 0 {
            out.push_str(&format!("- … {left} more ({{\"action\":\"watch\",\"since\":{seconds},\"from\":{}}} shows them)\n", from + PAGE));
        }
        let picked: Vec<(f64, image::RgbImage)> = picked.into_iter().filter_map(|(at, p)| Some((clock(at), image::RgbImage::from_raw(p.w, p.h, p.rgb)?))).collect();
        if !run.ask.sees || picked.is_empty() {
            return Ok((out, None));
        }
        let sheet = Picture::read(&meccha_watch::film(picked)?)?;
        Ok((and(out, "The sheet shows the places that changed, each with its time.\n"), Some(sheet)))
    }

    /// Whether something happened anywhere since then, and whether it says
    /// these words. For `wait`.
    pub(super) fn anywhere(&mut self, since: Instant, words: Option<&str>) -> bool {
        self.sight.step(self.desk.as_mut(), false);
        let low = words.map(str::to_lowercase);
        let new: Vec<Thing> = lock(&self.sight.seen).things.iter().filter(|t| t.until >= since && !(t.goes && t.at < since)).cloned().collect();
        let Some(low) = low else { return new.iter().any(|t| t.what != What::Unseen) };
        let says = |s: &str| s.to_lowercase().contains(&low);
        new.iter().any(|t| {
            says(&t.words) || t.window.as_ref().is_some_and(|w| {
                // Read where something changed only.
                says(&w.title) || t.what != What::Closed && !t.over && self.read(w).is_ok_and(|t| t.nodes.iter().any(|n| says(&n.name) || n.value.as_deref().is_some_and(says)))
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(ms: u64, from: Instant) -> Instant {
        from + Duration::from_millis(ms)
    }

    fn window(id: u64) -> Window {
        Window { id, pid: id as u32, program: "Clock".into(), rect: Rect::new(0, 0, 400, 400), ..Window::default() }
    }

    #[test]
    fn what_goes_on_is_told_once_and_again_when_it_stops() {
        let (mut s, w, t0) = (Seen::default(), window(1), Instant::now());
        let mut told = Told { begun: true, ..Told::default() };
        let area = Rect::new(10, 10, 30, 12);
        for i in 0..3u64 {
            s.put(What::Changed, Some(&w), false, area, at(i * 500, t0), at(i * 500 + 20, t0), Duration::ZERO);
        }
        let new = s.fresh(&told, None, &Work::default());
        assert_eq!((new.len(), new[0].goes, new[0].times), (1, false, 3));
        s.mark(&mut told);
        assert!(s.fresh(&told, None, &Work::default()).is_empty());
        for i in 3..9u64 {
            s.put(What::Changed, Some(&w), false, area, at(i * 500, t0), at(i * 500 + 20, t0), Duration::ZERO);
        }
        assert!(s.fresh(&told, None, &Work::default())[0].goes, "it goes on");
        s.mark(&mut told);
        for i in 9..20u64 {
            s.put(What::Changed, Some(&w), false, area, at(i * 500, t0), at(i * 500 + 20, t0), Duration::ZERO);
        }
        assert!(s.fresh(&told, None, &Work::default()).is_empty(), "that is known");
        // Something large comes up in the same place: that is news.
        s.put(What::Changed, Some(&w), false, Rect::new(0, 0, 300, 300), at(9_700, t0), at(9_720, t0), Duration::ZERO);
        let new = s.fresh(&told, None, &Work::default());
        assert_eq!((new.len(), new[0].goes, new[0].area.w), (1, false, 300));
        s.mark(&mut told);
        s.sweep(at(12_000, t0));
        let new = s.fresh(&told, None, &Work::default());
        assert_eq!((new.len(), new[0].goes, new[0].over), (1, true, true), "and that it has stopped");
        s.mark(&mut told);
        s.sweep(at(20_000, t0));
        assert!(s.fresh(&told, None, &Work::default()).is_empty());
    }

    #[test]
    fn a_clock_that_goes_by_the_minute_is_a_clock_and_messages_are_not() {
        let (mut s, w, t0) = (Seen::default(), window(1), Instant::now());
        let mut told = Told { begun: true, ..Told::default() };
        let mut news = Vec::new();
        for i in 0..8u64 {
            s.put(What::Changed, Some(&w), false, Rect::new(10, 10, 30, 12), at(i * 60_000, t0), at(i * 60_000 + 20, t0), Duration::ZERO);
            s.sweep(at(i * 60_000 + 30, t0));
            news.push(s.fresh(&told, None, &Work::default()).len());
            s.mark(&mut told);
        }
        assert_eq!(news, [1, 1, 1, 1, 0, 0, 0, 0]);
        let mut news = Vec::new();
        for (i, ms) in [0u64, 9_000, 14_000, 60_000, 62_000, 90_000, 170_000].into_iter().enumerate() {
            s.put(What::Changed, Some(&window(2)), false, Rect::new(10, 10, 300, 40), at(600_000 + ms, t0), at(600_020 + ms, t0), Duration::ZERO);
            news.push(s.fresh(&told, None, &Work::default()).iter().filter(|t| t.id() == 2).count());
            assert_eq!(news[i], 1, "message {i}");
            s.mark(&mut told);
        }
    }

    #[test]
    fn what_is_done_in_the_window_worked_in_is_told_by_the_answer_itself() {
        let (mut s, w, t0) = (Seen::default(), window(1), Instant::now());
        let mut told = Told { begun: true, ..Told::default() };
        let area = Rect::new(10, 10, 30, 12);
        s.put(What::Changed, Some(&w), false, area, at(100, t0), at(120, t0), Duration::ZERO);
        s.put(What::Came, Some(&window(3)), false, area, at(100, t0), at(120, t0), Duration::ZERO);
        s.put(What::Came, Some(&Window { popup: true, ..w.clone() }), false, area, at(100, t0), at(120, t0), Duration::ZERO);
        let new = s.fresh(&told, Some((1, t0)), &Work { pid: Some(1), acts: Some(t0) });
        assert_eq!(new.iter().map(|t| (t.what, t.id())).collect::<Vec<_>>(), [(What::Came, 3)]);
        // A hint of that program that comes by itself is news.
        let new = s.fresh(&told, Some((1, t0)), &Work { pid: Some(1), acts: None });
        assert_eq!(new.iter().map(|t| (t.what, t.id())).collect::<Vec<_>>(), [(What::Came, 3), (What::Came, 1)]);
        s.mark(&mut told);
        told.done = Some((1, at(200, t0)));
        // A notice right after a look, with its words; and a menu, too: the
        // agent did nothing to bring it up.
        let popup = Window { popup: true, ..window(1) };
        let work = || Work { pid: Some(1), acts: None };
        let toast = Window { id: 7, ..popup.clone() };
        s.put(What::Came, Some(&toast), true, area, at(300, t0), at(320, t0), Duration::ZERO);
        s.put(What::Came, Some(&popup), false, area, at(300, t0), at(320, t0), Duration::ZERO);
        assert_eq!(s.fresh(&told, None, &work()).iter().map(Thing::id).collect::<Vec<_>>(), [7, 1]);
        // Right after an act the menu is the agent's own, the notice is not.
        told.acted = Some(at(200, t0));
        assert_eq!(s.fresh(&told, None, &work()).iter().map(Thing::id).collect::<Vec<_>>(), [7]);
        s.mark(&mut told);
        // Seen only after the answer, but it may have been there before.
        s.put(What::Changed, Some(&w), false, area, at(190, t0), at(220, t0), Duration::ZERO);
        assert!(s.fresh(&told, None, &Work::default()).is_empty());
        s.mark(&mut told);
        s.put(What::Changed, Some(&w), false, area, at(5_000, t0), at(5_020, t0), Duration::ZERO);
        assert_eq!(s.fresh(&told, None, &Work::default()).len(), 1, "that came later");
    }

    #[test]
    fn pictures_take_no_more_room_than_they_may() {
        let (mut s, t0) = (Seen::default(), Instant::now());
        for i in 0..400u64 {
            s.put(What::Changed, Some(&window(i)), false, Rect::new(0, 0, 9, 9), t0, at(i, t0), Duration::ZERO);
            s.keep(i + 1, at(i, t0), Picture::new(KEPT, KEPT));
        }
        assert!(s.bytes <= ROOM && s.bytes == s.frames.iter().map(|f| f.2.rgb.len()).sum::<usize>());
        s.sweep(at(400_000, t0));
        assert_eq!((s.frames.len(), s.bytes, s.things.len()), (0, 0, 400));
    }

    #[test]
    fn a_place_is_said_in_words() {
        let screens = [Rect::new(0, 0, 900, 900), Rect::new(900, 0, 900, 900)];
        assert_eq!(whereabouts(&Rect::new(850, 850, 20, 20), &screens[..1]), "bottom right");
        assert_eq!(whereabouts(&Rect::new(440, 440, 20, 20), &screens[..1]), "in the middle");
        assert_eq!(whereabouts(&Rect::new(910, 440, 20, 20), &screens), "left of screen 2");
        assert_eq!(whereabouts(&Rect::new(0, 0, 900, 800), &screens), "nearly all of screen 1");
    }
}
