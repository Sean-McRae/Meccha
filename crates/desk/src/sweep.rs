//! A window read in stages, the same way on every system. What can be seen
//! comes first, and an answer waits for that alone. What is there besides is
//! known by its number at once and read afterwards, a little at a time
//! between the calls; it is remembered, so that the next look asks only for
//! what is in view and takes the rest from memory. A list of thousands is not
//! gone through: the place where it is in view is searched for.
//!
//! What is remembered may be old. Whoever acts asks the control itself before
//! that, as they do anyway ([`crate::Desk::node`]).

use crate::{Desk, Node, Rect, Tree};
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

/// A list longer than this is searched for the part in view.
const MANY: usize = 40;
/// So many are read at a time where that part ends at a place not yet known.
const CHUNK: usize = 16;
/// How long a look at a window may take, and its very first question.
pub(crate) const SOON: Duration = Duration::from_millis(220);
const FIRST: Duration = Duration::from_millis(600);
/// So much longer where the look before did not get to all that is in view.
const LONGER: Duration = Duration::from_millis(180);
/// Whether it stood still is asked after the look, of so many, and so long.
const STILL: usize = 6;
const GLANCE: Duration = Duration::from_millis(40);
/// What was read longer ago than this is read again when there is time.
const OLD: Duration = Duration::from_secs(20);
/// With less time left than this nothing more is asked.
pub(crate) const HASTE: Duration = Duration::from_millis(8);
/// One that does not answer is asked again so often.
const TRIES: u8 = 4;

/// One that lies in another.
pub(crate) struct Kid<E> {
    pub id: String,
    pub el: E,
    pub is: Is,
}

/// What came of it with the question what lies there. Not every system can
/// tell all of this.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) enum Is {
    /// Only that it is there.
    There,
    Told(Node),
    /// Where it is.
    At(Rect),
    /// Nothing but that it cannot be seen.
    Away,
    /// Nothing: it is as it was.
    Same,
}

/// What a system is asked while a window is read.
pub(crate) trait Ask {
    type El: Clone;
    /// How each of these is now; none: it is gone, or did not answer.
    fn each(&mut self, els: &[Self::El], until: Instant) -> Vec<Option<Node>>;
    /// What lies directly in each of these; none: it did not answer in time.
    fn below(&mut self, of: &[(Self::El, Node)], until: Instant) -> Vec<Option<Vec<Kid<Self::El>>>>;
    /// Since this was asked last there was no time for all that was asked of
    /// what is in view.
    fn short(&mut self) -> bool {
        false
    }
    /// Where one is at this moment.
    fn place(&mut self, el: &Self::El, until: Instant) -> Option<Rect> {
        self.each(std::slice::from_ref(el), until).pop().flatten().map(|n| n.rect)
    }
    /// What the system knows of one without its program.
    fn plain(&mut self, el: &Self::El) -> Option<Node> {
        let _ = el;
        None
    }
    /// Of a list that can only be gone through one by one `below` tells the
    /// part in view: whether there may be more in it, or (false) all was seen
    /// once and is looked at again.
    fn goes_on(&self, id: &str) -> Option<bool> {
        let _ = id;
        None
    }
    /// Go on in such a list; all that is known to be in it.
    fn on(&mut self, of: &(Self::El, Node), until: Instant) -> Option<Vec<Kid<Self::El>>> {
        let _ = (of, until);
        None
    }
    /// Nothing in it is worth reading. `hidden`: what it is in is not shown,
    /// and not because it is scrolled away.
    fn shut(&self, n: &Node, hidden: bool) -> bool {
        let _ = hidden;
        n.role == "scroll bar" || n.role == "title bar"
    }
    /// What only the ones around it tell of it: the one it is in, and the
    /// part of the screen all of those it scrolls in leave of it.
    fn fit(&self, n: &mut Node, parent: Option<&Node>, pane: Option<Rect>) {
        let _ = (n, parent, pane);
    }
    /// Some programs of this system name what they hold from the last to the
    /// first.
    fn turned(&self) -> bool {
        false
    }
    /// What lies in it can only be seen within it.
    fn clips(&self, n: &Node) -> bool {
        matches!(n.role.as_str(), "scroll area" | "list" | "table" | "tree" | "pane" | "document")
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Below {
    Unread,
    Read(Instant),
}

struct Part<E> {
    el: E,
    /// None: it is there, and was not read yet.
    node: Option<Node>,
    kids: Vec<String>,
    below: Below,
    read: Instant,
    /// Its program did not say yet how it is, only the system.
    plain: bool,
    /// So often it was asked between the looks without an answer.
    tries: u8,
    /// What can be seen of the one it is in, and the part of that which is
    /// due to panes that scroll.
    clip: Rect,
    pane: Option<Rect>,
    up: String,
    /// The turn in which it was seen to be there.
    turn: u32,
}

/// One window, as far as it was read.
pub(crate) struct Sweep<E> {
    root: String,
    parts: HashMap<String, Part<E>>,
    turn: u32,
    /// In view, and what lies in them could not be read in time.
    late: Vec<String>,
    /// There was no time left to find out what else is in view.
    short: bool,
    /// The last look got to all that is in view.
    whole: bool,
    /// What is in view moved during the last look.
    went: bool,
    /// When the last look began.
    began: Instant,
    /// To be read when there is time.
    later: VecDeque<String>,
    /// Lists that are gone through one by one, and whether more is to come.
    ends: HashMap<String, bool>,
}

/// They lie over the window, wherever they open.
fn over(n: &Node) -> bool {
    matches!(n.role.as_str(), "menu" | "menu item" | "menu bar")
}

/// Out of view, which a browser on macOS tells of only like this: a line of
/// one pixel at the edge past which it lies. Not said of what may hold others:
/// those may stand beyond it.
pub(crate) fn past(n: &Node, clip: &Rect) -> bool {
    n.rect.meet(clip).empty() || !matches!(n.role.as_str(), "pane" | "group" | "window" | "document") && lies(&n.rect, clip) != Lies::In
}

fn seen(n: &Node, clip: &Rect) -> bool {
    !n.away && (over(n) || n.rect.empty() || !past(n, clip))
}

fn seen_in<E>(n: &Node, p: &Part<E>) -> bool {
    p.up.is_empty() || seen(n, &p.clip)
}

/// Whether people read `a` before `b`: further left in one row, or above.
pub(crate) fn before(a: &Rect, b: &Rect) -> bool {
    let shared = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
    if shared * 2 > a.h.min(b.h) { a.x < b.x } else { a.y < b.y }
}

/// The control that has the keyboard in a window, where only the controls
/// themselves say so. One that is not in view may be read late, and one that
/// had it before may be remembered so: it is asked.
#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
pub(crate) fn focused(desk: &mut impl Desk, window: u64) -> Option<Node> {
    let end = Instant::now() + Duration::from_millis(2_500);
    loop {
        let tree = desk.tree(window, usize::MAX).ok()?;
        let all = tree.nodes.iter().rev().filter(|n| n.focused && n.role != "window");
        let (away, seen): (Vec<&Node>, Vec<&Node>) = all.partition(|n| n.away);
        if let Some(n) = seen.first() {
            return Some((*n).clone());
        }
        for n in away {
            if let Some(n) = desk.node(&n.id).ok().flatten().filter(|n| n.focused) {
                return Some(n);
            }
        }
        if tree.rest == 0 && !tree.cut || Instant::now() > end {
            return None;
        }
        desk.more(window, Duration::from_millis(100)).ok()?;
    }
}

/// Which way a list goes on from here, seen from the part in view.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Lies {
    Before,
    In,
    After,
}

pub(crate) fn lies(r: &Rect, clip: &Rect) -> Lies {
    let (flat, thin) = (r.h == 1 && clip.h > 1, r.w == 1 && clip.w > 1);
    if r.y + r.h <= clip.y || r.y < clip.y + clip.h && r.x + r.w <= clip.x || flat && r.y == clip.y || thin && r.x == clip.x {
        Lies::Before
    } else if r.y >= clip.y + clip.h || r.x >= clip.x + clip.w || flat && r.y + 1 == clip.y + clip.h || thin && r.x + 1 == clip.x + clip.w {
        Lies::After
    } else {
        Lies::In
    }
}

impl<E: Clone> Sweep<E> {
    pub fn new(root: String, el: E) -> Sweep<E> {
        let part = Part { el, node: None, kids: Vec::new(), below: Below::Unread, read: Instant::now(), plain: false, tries: 0, clip: Rect::default(), pane: None, up: String::new(), turn: 0 };
        Sweep { parts: HashMap::from([(root.clone(), part)]), root, turn: 0, late: Vec::new(), short: false, whole: false, went: false, began: Instant::now(), later: VecDeque::new(), ends: HashMap::new() }
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub fn root(&self) -> &str {
        &self.root
    }

    pub fn el(&self, id: &str) -> Option<&E> {
        self.parts.get(id).map(|p| &p.el)
    }

    /// Look at the window anew: what is in view of it, until then at the
    /// latest. `place`: where the window is. False: it says nothing.
    pub fn look(&mut self, ask: &mut impl Ask<El = E>, place: Rect, until: Instant) -> bool {
        // One that does not even say this much gets a moment longer, unless
        // it is not to be asked at all.
        let now = Instant::now();
        let first = if until > now { until.max(now + FIRST) } else { until };
        let until = if until > now && !self.whole { until + LONGER } else { until };
        self.turn += 1;
        self.late.clear();
        (self.short, self.began) = (false, Instant::now());
        let (root, turn) = (self.root.clone(), self.turn);
        let Some(p) = self.parts.get_mut(&root) else { return false };
        // What was left undone before this look does not count.
        ask.short();
        p.plain = false;
        let node = match ask.each(std::slice::from_ref(&p.el), first).pop().flatten() {
            Some(n) => n,
            None => {
                let Some(n) = ask.plain(&p.el) else { return false };
                p.plain = true;
                n
            }
        };
        let clip = if place.empty() { node.rect } else { place };
        (p.node, p.clip, p.turn, p.read) = (Some(node), clip, turn, Instant::now());
        self.down(ask, vec![root], until);
        self.short |= ask.short();
        self.whole = !self.short && self.late.is_empty();
        // One that did not get to all of it says so already.
        self.went = until > now && self.whole && self.moved(ask, until.max(Instant::now()) + GLANCE);
        ask.short();
        self.forget(ask);
        true
    }

    /// Whether some of those in view, from the first to the last, are by now
    /// elsewhere than they were read: then one may have come between them that
    /// was not read. A row that comes in moves all those below it.
    fn moved(&self, ask: &mut impl Ask<El = E>, until: Instant) -> bool {
        let (mut seen, mut stack) = (Vec::new(), vec![&self.root]);
        while let Some(p) = stack.pop().and_then(|id| self.parts.get(id)) {
            let Some(n) = p.node.as_ref().filter(|n| p.turn == self.turn && seen_in(n, p)) else { continue };
            if p.read >= self.began && !p.plain && !n.rect.empty() && !p.up.is_empty() {
                seen.push((&p.el, n.rect));
            }
            stack.extend(p.kids.iter().rev());
        }
        let step = (seen.len().saturating_sub(1) as f64 / (STILL - 1) as f64).max(1.0);
        (0..STILL).map(|i| (i as f64 * step).round() as usize).filter_map(|i| seen.get(i)).any(|(el, was)| ask.place(el, until).is_some_and(|r| r != *was))
    }

    /// Read what lies in these, and in what is in view of that, level by level.
    fn down(&mut self, ask: &mut impl Ask<El = E>, mut level: Vec<String>, until: Instant) {
        while !level.is_empty() {
            let of: Vec<(E, Node)> = level.iter().filter_map(|id| self.parts.get(id)).filter_map(|p| Some((p.el.clone(), p.node.clone()?))).collect();
            let told = ask.below(&of, until);
            // Few, and nothing known of them: asked all together.
            let mut few: Vec<String> = Vec::new();
            let mut long: Vec<(String, Vec<String>, Rect)> = Vec::new();
            let mut next = Vec::new();
            for (id, kids) in level.iter().zip(told) {
                let Some(kids) = kids else {
                    self.late.push(id.clone());
                    continue;
                };
                let (blank, clip, seen) = self.take(ask, id, kids);
                if blank.len() > MANY && !seen {
                    long.push((id.clone(), blank, clip));
                } else {
                    few.extend(blank);
                }
            }
            self.read(ask, &few, until);
            for (_, list, clip) in &long {
                self.search(ask, list, clip, until);
            }
            if ask.turned() {
                level.iter().for_each(|id| self.turn_round(id));
            }
            for id in &level {
                let Some(p) = self.parts.get(id) else { continue };
                for k in &p.kids {
                    let Some(kid) = self.parts.get(k) else { continue };
                    let Some(n) = &kid.node else { continue };
                    if (kid.read >= p.read || kid.plain || Instant::now() >= until) && seen(n, &kid.clip) && !ask.shut(n, false) {
                        next.push(k.clone());
                    }
                }
            }
            level = next;
        }
    }

    /// Put what lies in one into the order in which people read it, where it
    /// was named the other way round.
    fn turn_round(&mut self, id: &str) {
        let Some(p) = self.parts.get(id) else { return };
        let places: Vec<Rect> = p.kids.iter().filter_map(|k| self.parts.get(k)?.node.as_ref()).map(|n| n.rect).filter(|r| !r.empty()).collect();
        if places.len() > 1 && places.windows(2).all(|w| before(&w[1], &w[0])) {
            if let Some(p) = self.parts.get_mut(id) {
                p.kids.reverse();
            }
        }
    }

    /// Take over what lies in one. What is left to be asked: those of which
    /// nothing was told, or (true) only that they are in view.
    fn take(&mut self, ask: &impl Ask<El = E>, id: &str, kids: Vec<Kid<E>>) -> (Vec<String>, Rect, bool) {
        let now = Instant::now();
        let turn = self.turn;
        let mut placed = false;
        let Some(p) = self.parts.get_mut(id) else { return (Vec::new(), Rect::default(), false) };
        let within = p.node.as_ref().map(|n| (ask.clips(n) && !n.rect.empty(), over(n), n.rect));
        let (clip, pane) = match within {
            Some((true, false, r)) => (r.meet(&p.clip), Some(p.pane.map_or(r, |o| o.meet(&r)))),
            _ => (p.clip, p.pane),
        };
        (p.below, p.read) = (Below::Read(now), now);
        let mut blank = Vec::new();
        let mut names = Vec::with_capacity(kids.len());
        let mut had = HashSet::with_capacity(kids.len());
        for k in kids {
            // A program may name one twice, or one within itself. What was
            // already found in this same one is in it still: it may be opened
            // twice in a turn, where its program was slow to say what it is.
            if k.id == id || !had.insert(k.id.clone()) || self.parts.get(&k.id).is_some_and(|o| o.turn == turn && o.up != id) {
                continue;
            }
            names.push(k.id.clone());
            let part = self.parts.entry(k.id.clone()).or_insert_with(|| Part { el: k.el.clone(), node: None, kids: Vec::new(), below: Below::Unread, read: now, plain: false, tries: 0, clip, pane, up: id.to_string(), turn });
            (part.el, part.clip, part.pane, part.turn) = (k.el, clip, pane, turn);
            if part.up != id {
                part.up = id.to_string();
            }
            match (k.is, &mut part.node) {
                (Is::Told(n), was) => {
                    *was = Some(n);
                    (part.read, part.plain) = (now, false);
                }
                (Is::At(r), was) => {
                    let away = r.empty() || r.meet(&clip).empty();
                    if let Some(n) = was {
                        (n.rect, n.away) = (r, away);
                    }
                    if !away {
                        placed = true;
                        blank.push(k.id);
                    }
                }
                (Is::Away, Some(n)) => n.away = true,
                (Is::Away | Is::Same, _) => {}
                (Is::There, _) => blank.push(k.id),
            }
        }
        if let Some(p) = self.parts.get_mut(id) {
            p.kids = names;
        }
        (blank, clip, placed)
    }

    /// Those that were never asked first, then those asked longest ago: so all
    /// get their turn where there is not time for all.
    fn read(&mut self, ask: &mut impl Ask<El = E>, ids: &[String], until: Instant) {
        if ids.is_empty() {
            return;
        }
        let mut of: Vec<&String> = ids.iter().filter(|id| self.parts.contains_key(*id)).collect();
        of.sort_by_key(|id| self.parts.get(*id).filter(|p| p.node.is_some() && !p.plain).map(|p| p.read));
        let els: Vec<E> = of.iter().filter_map(|id| self.el(id).cloned()).collect();
        let told = ask.each(&els, until);
        let now = Instant::now();
        for (id, n) in of.into_iter().zip(told) {
            let Some(p) = self.parts.get_mut(id) else { continue };
            match n {
                Some(n) => (p.node, p.read, p.plain, p.tries) = (Some(n), now, false, 0),
                // Its program did not say it: then what the system knows of it,
                // so that what lies in it is not lost with it.
                None if p.node.is_none() || p.plain => match ask.plain(&p.el) {
                    Some(n) => (p.node, p.plain) = (Some(n), true),
                    None => self.short |= now >= until,
                },
                None => {}
            }
        }
    }

    /// Find the part of a long list that is in view, and read that.
    fn search(&mut self, ask: &mut impl Ask<El = E>, list: &[String], clip: &Rect, until: Instant) {
        // Those that were in view at the last look.
        let had: Vec<String> = list.iter().filter(|id| self.parts.get(*id).and_then(|p| p.node.as_ref()).is_some_and(|n| !n.away && !past(n, clip))).cloned().collect();
        // Until it is known better none of them is in view.
        for id in list {
            if let Some(n) = self.parts.get_mut(id).and_then(|p| p.node.as_mut()) {
                n.away = true;
            }
        }
        // At its ends may be what is no part of the list and does not scroll
        // with it: a header, a scroll bar. Those are always read.
        let n = list.len();
        let (one, other) = (list[n / 4].clone(), list[n * 3 / 4].clone());
        let ends: Vec<String> = list[..2].iter().chain(&list[n - 3..]).chain([&one, &other]).cloned().collect();
        self.read(ask, &ends, until);
        let place = |s: &Self, id: &String| s.parts.get(id).and_then(|p| p.node.as_ref()).map(|n| n.rect).filter(|r| !r.empty());
        // Some programs name what they hold from the last to the first.
        let back = place(self, &one).zip(place(self, &other)).is_some_and(|(a, b)| (b.y, b.x) < (a.y, a.x));
        let order: Vec<&String> = if back { list.iter().rev().collect() } else { list.iter().collect() };
        // The first that does not lie before it: the very first, where the
        // list is not scrolled, or the one it was; else it is searched for.
        let (mut low, mut high) = (0, order.len());
        let mut lie = |s: &mut Self, i: usize| {
            s.read(ask, std::slice::from_ref(order[i]), until);
            place(s, order[i]).map(|r| lies(&r, clip))
        };
        if order[..2].iter().all(|o| place(self, o).is_some_and(|r| lies(&r, clip) != Lies::Before)) {
            high = 0;
        } else if let Some(i) = order.iter().position(|o| had.contains(o)).filter(|i| *i > 0) {
            match (lie(self, i - 1), lie(self, i)) {
                (Some(Lies::Before), Some(Lies::In)) => (low, high) = (i, i),
                (Some(Lies::Before), Some(Lies::Before)) => low = i + 1,
                (Some(Lies::In | Lies::After), _) => high = i - 1,
                _ => {}
            }
        }
        while low < high && Instant::now() < until {
            let mid = (low + high) / 2;
            match lie(self, mid) {
                Some(Lies::Before) => low = mid + 1,
                Some(_) => high = mid,
                // It does not say where it is: from the beginning on.
                None => {
                    low = 0;
                    break;
                }
            }
        }
        let mut at = low;
        // As many as there were, and those right after them.
        let some = CHUNK.max(had.len() + 4);
        while at < order.len() && Instant::now() < until {
            let some: Vec<String> = order[at..(at + some).min(order.len())].iter().map(|s| (*s).clone()).collect();
            self.read(ask, &some, until);
            at += some.len();
            if place(self, &some[some.len() - 1]).is_some_and(|r| lies(&r, clip) == Lies::After) {
                break;
            }
        }
        // Those that were in view lie before the part that was just read, or
        // after it. Where one is still in view this is no list in order.
        let unread: Vec<String> = had.iter().filter(|id| self.parts.get(*id).is_some_and(|p| p.read < self.began)).cloned().collect();
        if let (Some(a), Some(b)) = (unread.first(), unread.last()) {
            self.read(ask, &[a.clone(), b.clone()], until);
            if [a, b].iter().any(|id| place(self, id).is_some_and(|r| lies(&r, clip) == Lies::In)) {
                self.read(ask, &unread, until);
            }
        }
        if Instant::now() >= until {
            self.short = true;
            // Better told as they were than not at all; they count as old.
            for id in &had {
                if let Some(p) = self.parts.get_mut(id).filter(|p| p.read < self.began) {
                    if let Some(n) = p.node.as_mut() {
                        n.away = false;
                    }
                }
            }
        }
        for id in list {
            if let Some(p) = self.parts.get_mut(id) {
                if let Some(n) = p.node.as_mut() {
                    n.away |= !over(n) && !n.rect.empty() && past(n, clip);
                }
            }
        }
    }

    /// Let go of what is no longer there, and note what is still to be read.
    fn forget(&mut self, ask: &impl Ask<El = E>) {
        let mut there: HashSet<String> = HashSet::new();
        let mut stack = vec![self.root.clone()];
        let mut later = Vec::new();
        while let Some(id) = stack.pop() {
            let Some(p) = self.parts.get(&id) else { continue };
            if p.below == Below::Unread || p.plain {
                later.push(id.clone());
            }
            stack.extend(p.kids.iter().rev().filter(|k| !there.contains(*k)).cloned());
            there.insert(id);
        }
        self.parts.retain(|id, _| there.contains(id));
        self.ends = there.iter().filter_map(|id| Some((id.clone(), ask.goes_on(id)?))).collect();
        self.later = self.late.iter().cloned().chain(later.into_iter().filter(|id| !self.late.contains(id))).chain(self.ends.keys().cloned()).collect();
    }

    /// Read on, for about so long. How much is left that is known of.
    pub fn more(&mut self, ask: &mut impl Ask<El = E>, until: Instant) -> usize {
        self.turn += 1;
        if self.later.is_empty() {
            // All was read once: what is oldest may be different by now.
            let old = |p: &Part<E>| p.read.elapsed() > OLD || matches!(p.below, Below::Read(at) if at.elapsed() > OLD);
            self.later = self.parts.iter().filter(|(_, p)| p.node.as_ref().is_some_and(|n| n.away) && old(p)).map(|(id, _)| id.clone()).take(CHUNK).collect();
        }
        while Instant::now() < until {
            let some: Vec<String> = (0..CHUNK).map_while(|_| self.later.pop_front()).filter(|id| self.parts.contains_key(id)).collect();
            if some.is_empty() {
                break;
            }
            let (lists, some): (Vec<String>, Vec<String>) = some.into_iter().partition(|id| self.ends.contains_key(id));
            // The names of all in a list come before what is within each.
            let mut going = Vec::new();
            for id in lists {
                let Some(of) = self.parts.get(&id).and_then(|p| Some((p.el.clone(), p.node.clone()?))) else { continue };
                if let Some(kids) = ask.on(&of, until) {
                    self.turn += 1;
                    self.take(ask, &id, kids);
                    let new = self.parts.get(&id).map(|p| p.kids.clone()).unwrap_or_default();
                    let due: HashSet<String> = self.later.iter().chain(&some).cloned().collect();
                    self.later.extend(new.into_iter().filter(|k| !due.contains(k) && self.parts.get(k).is_some_and(|p| p.below == Below::Unread)));
                }
                match ask.goes_on(&id) {
                    Some(more) => {
                        self.ends.insert(id.clone(), more);
                        if more {
                            going.push(id);
                        } else {
                            self.later.push_back(id);
                        }
                    }
                    None => {
                        self.ends.remove(&id);
                    }
                }
            }
            let blank: Vec<String> = some.iter().filter(|id| self.parts.get(*id).is_some_and(|p| p.node.is_none() || p.plain || p.read.elapsed() > OLD)).cloned().collect();
            let time = Instant::now() < until;
            self.read(ask, &blank, until);
            // Only the first was surely asked, where the time ran out.
            let asked = if Instant::now() + HASTE < until { blank.len() } else { usize::from(time) };
            for (i, id) in blank.iter().enumerate() {
                let Some(p) = self.parts.get_mut(id).filter(|p| p.plain && p.tries < TRIES) else { continue };
                p.tries += u8::from(i < asked);
                self.later.push_back(id.clone());
            }
            // Not shown though its place is in view, as the page of another tab
            // is; what is only scrolled away has its place outside.
            let hidden = |p: &Part<E>| self.parts.get(&p.up).is_some_and(|u| u.node.as_ref().is_some_and(|n| n.away && (n.rect.empty() || !n.rect.meet(&u.clip).empty())));
            let open: Vec<String> = some.iter().filter(|id| self.parts.get(*id).is_some_and(|p| p.node.as_ref().is_some_and(|n| !ask.shut(n, hidden(p))))).cloned().collect();
            for id in &some {
                if open.contains(id) {
                    continue;
                }
                match self.parts.get_mut(id) {
                    // There was no time left to ask it.
                    Some(p) if p.node.is_none() && Instant::now() >= until && p.tries < TRIES => {
                        p.tries += u8::from(time && blank.first() == Some(id));
                        self.later.push_front(id.clone());
                    }
                    // No answer is not yet that there is nothing.
                    Some(p) if p.node.is_none() && p.tries < TRIES => {
                        p.tries += 1;
                        self.later.push_back(id.clone());
                    }
                    // Nothing in it, or it does not say what it is.
                    Some(p) => p.below = Below::Read(Instant::now()),
                    None => {}
                }
            }
            let of: Vec<(E, Node)> = open.iter().filter_map(|id| self.parts.get(id)).filter_map(|p| Some((p.el.clone(), p.node.clone()?))).collect();
            let told = ask.below(&of, until);
            for (id, kids) in open.iter().zip(told) {
                let Some(kids) = kids else {
                    match self.parts.get_mut(id) {
                        Some(p) if p.plain && p.tries >= TRIES => p.below = Below::Read(Instant::now()),
                        // Once more, after all the others.
                        _ => self.later.push_back(id.clone()),
                    }
                    continue;
                };
                self.take(ask, id, kids);
                if let Some(more) = ask.goes_on(id) {
                    self.ends.insert(id.clone(), more);
                    self.later.push_back(id.clone());
                }
                let new: Vec<String> = self.parts.get(id).map(|p| p.kids.clone()).unwrap_or_default();
                // What lies in it right after it, as it is read.
                for k in new.into_iter().rev().filter(|k| self.parts.get(k).is_some_and(|p| p.below == Below::Unread)) {
                    self.later.push_front(k);
                }
            }
            going.into_iter().rev().for_each(|id| self.later.push_front(id));
        }
        self.left()
    }

    /// Whether it was looked at no longer ago than this.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn fresh(&self, ago: Duration) -> bool {
        self.turn > 0 && self.began.elapsed() < ago
    }

    /// Whether one of those that were read is like this.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn any(&self, is: impl Fn(&Node) -> bool) -> bool {
        self.parts.values().filter_map(|p| p.node.as_ref()).any(is)
    }

    /// How many are known to be there and were not read yet.
    pub fn left(&self) -> usize {
        let ends = self.ends.values().filter(|more| **more).count();
        ends + self.parts.values().filter(|p| p.plain && p.tries < TRIES || p.node.is_none() && p.below == Below::Unread).count().max(self.later.iter().filter(|id| self.parts.get(*id).is_some_and(|p| p.below == Below::Unread)).count())
    }

    /// How many were asked in vain so often that they are let be.
    fn mute(&self) -> usize {
        let says = |p: &Part<E>, n: &Node| !n.name.is_empty() || !p.kids.is_empty() || n.role == "text";
        self.parts.values().filter(|p| p.tries >= TRIES && p.node.as_ref().is_none_or(|n| p.plain && !says(p, n))).count()
    }

    /// The window as it is known, parents before children.
    pub fn tree(&self, ask: &impl Ask<El = E>, most: usize) -> Tree {
        let mut out = Tree { cut: self.short || !self.late.is_empty(), went: self.went, rest: self.left(), mute: self.mute(), ..Tree::default() };
        let mut stack = vec![(&self.root, 0usize, false, None)];
        let mut had: HashSet<&String> = HashSet::new();
        while let Some((id, depth, away, up)) = stack.pop() {
            let Some(p) = self.parts.get(id).filter(|_| had.insert(id)) else { continue };
            let Some(n) = &p.node else { continue };
            if out.nodes.len() >= most {
                out.rest += 1 + stack.len();
                break;
            }
            let mut n = Node { depth, ..n.clone() };
            ask.fit(&mut n, up, p.pane);
            n.away |= !over(&n) && away || !seen(&n, &p.clip);
            let away = n.away;
            // Nothing in view goes by as new that was not asked at this look.
            out.old += usize::from(!away && (p.plain || p.read < self.began));
            out.nodes.push(n);
            stack.extend(p.kids.iter().rev().map(|k| (k, depth + 1, away, p.node.as_ref())));
        }
        // Only one has the keyboard: the others had it when they were read.
        if out.nodes.iter().any(|n| n.focused && !n.away && n.role != "window") {
            out.nodes.iter_mut().filter(|n| n.away).for_each(|n| n.focused = false);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A window of 200 by 300 with a list of rows of 30, each with a field
    /// and a button, scrolled by so much.
    struct List {
        rows: Vec<u32>,
        down: i32,
        asked: usize,
        /// So many questions are answered, then none.
        patience: usize,
        back: bool,
        /// A header and a scroll bar stand still at its ends.
        fixed: bool,
        /// This row does not say so often what it is; only the system does.
        deaf: (u32, usize),
    }

    impl List {
        fn new(rows: u32, down: i32) -> List {
            List { rows: (0..rows).collect(), down, asked: 0, patience: usize::MAX, back: false, fixed: false, deaf: (u32::MAX, 0) }
        }

        fn node(&self, id: &str) -> Option<Node> {
            let (kind, n) = id.split_at(1);
            let n: u32 = n.parse().unwrap_or(0);
            let y = || self.rows.iter().position(|r| *r == n).map(|i| i as i32 * 30 - self.down);
            let (role, name, rect) = match kind {
                "w" => ("window", "Many".to_string(), Rect::new(0, 0, 200, 300)),
                "l" => ("list", "Rows".to_string(), Rect::new(0, 0, 200, 300)),
                "h" => ("text", "Head".to_string(), Rect::new(0, 0, 190, 10)),
                "s" => ("scroll bar", String::new(), Rect::new(190, 0, 10, 300)),
                "r" => ("list item", format!("Row {n}"), Rect::new(0, y()?, 200, 30)),
                "f" => ("text box", "Note".to_string(), Rect::new(0, y()?, 90, 30)),
                _ => ("button", "Accept".to_string(), Rect::new(100, y()?, 90, 30)),
            };
            Some(Node { id: id.into(), role: role.into(), name, rect, ..Node::default() })
        }
    }

    impl Ask for List {
        type El = String;
        fn each(&mut self, els: &[String], _: Instant) -> Vec<Option<Node>> {
            self.asked += els.len();
            let mut each = |e: &String| {
                if self.deaf.1 > 0 && *e == format!("r{}", self.deaf.0) {
                    self.deaf.1 -= 1;
                    return None;
                }
                if self.asked > self.patience { None } else { self.node(e) }
            };
            els.iter().map(&mut each).collect()
        }
        fn plain(&mut self, el: &String) -> Option<Node> {
            if *el != format!("r{}", self.deaf.0) {
                return None;
            }
            self.node(el).map(|n| Node { name: String::new(), role: "pane".into(), ..n })
        }
        fn below(&mut self, of: &[(String, Node)], _: Instant) -> Vec<Option<Vec<Kid<String>>>> {
            self.asked += of.len();
            of.iter()
                .map(|(e, _)| {
                    if self.asked > self.patience {
                        return None;
                    }
                    let n = &e[1..];
                    let mut kids: Vec<String> = match &e[..1] {
                        "w" => vec!["l0".into()],
                        "l" => self.rows.iter().map(|r| format!("r{r}")).collect(),
                        "r" => vec![format!("f{n}"), format!("b{n}")],
                        _ => Vec::new(),
                    };
                    if self.back && e.starts_with('l') {
                        kids.reverse();
                    }
                    if self.fixed && e.starts_with('l') {
                        kids.insert(0, "h0".into());
                        kids.push("s0".into());
                    }
                    Some(kids.into_iter().map(|id| Kid { el: id.clone(), id, is: Is::There }).collect())
                })
                .collect()
        }
    }

    fn soon() -> Instant {
        Instant::now() + Duration::from_secs(5)
    }

    fn shown(t: &Tree) -> Vec<&str> {
        t.nodes.iter().filter(|n| !n.away && n.role == "list item").map(|n| n.name.as_str()).collect()
    }

    /// Asked again between the looks, it keeps what was found in it.
    #[test]
    fn a_row_that_is_slow_to_say_what_it_is_loses_nothing() {
        let mut list = List { deaf: (5, 2), ..List::new(10, 0) };
        let mut s = Sweep::new("w0".into(), "w0".into());
        assert!(s.look(&mut list, Rect::default(), soon()));
        while s.more(&mut list, soon()) > 0 {}
        let t = s.tree(&list, 4_000);
        let many = |kind: &str| t.nodes.iter().filter(|n| n.id.starts_with(kind)).count();
        assert_eq!((many("r"), many("f"), many("b"), t.rest), (10, 10, 10, 0));
        assert!(t.nodes.iter().any(|n| n.name == "Row 5"));
    }

    #[test]
    fn what_is_in_view_comes_first_whatever_the_length() {
        for (rows, back, fixed, down) in [(1_000, false, false, 15_000), (30_000, false, false, 15_000), (1_000, true, false, 15_000), (1_000, false, true, 15_000), (1_000, true, true, 15_000), (1_000, false, true, 0), (1_000, true, true, 0)] {
            let mut list = List { back, fixed, ..List::new(rows, down) };
            let mut s = Sweep::new("w0".into(), "w0".into());
            assert!(s.look(&mut list, Rect::new(0, 0, 200, 300), soon()));
            let t = s.tree(&list, 4_000);
            let mut seen = shown(&t);
            seen.sort();
            let from = down / 30;
            assert_eq!(seen, (from..from + 10).map(|n| format!("Row {n}")).collect::<Vec<_>>(), "{rows} {back} {fixed} {down}");
            assert_eq!(t.nodes.iter().filter(|n| !n.away && matches!(n.role.as_str(), "scroll bar" | "text")).count(), if fixed { 2 } else { 0 });
            assert_eq!(t.nodes.iter().filter(|n| n.role == "button" && !n.away).count(), 10);
            assert!(list.asked < 120, "{} questions for {rows} rows", list.asked);
            assert!(t.rest > rows as usize - 60, "{} are left", t.rest);
        }
    }

    #[test]
    fn the_rest_is_read_afterwards_and_remembered() {
        let mut list = List::new(1_000, 0);
        let mut s = Sweep::new("w0".into(), "w0".into());
        s.look(&mut list, Rect::default(), soon());
        while s.more(&mut list, soon()) > 0 {}
        let t = s.tree(&list, 4_000);
        assert_eq!((t.nodes.len(), t.rest, t.cut, t.old), (3_002, 0, false, 0));
        assert!(t.nodes.iter().any(|n| n.name == "Row 999" && n.away));
        // In the order of the window, parents before what lies in them.
        let at = t.nodes.iter().position(|n| n.id == "r700").unwrap();
        assert_eq!([&t.nodes[at + 1].id, &t.nodes[at + 2].id], ["f700", "b700"]);
        // Scrolled, with one more on top: only what is in view is asked for.
        list.rows.insert(0, 5_000);
        list.rows.retain(|r| *r != 400);
        list.down = 9_000;
        list.asked = 0;
        s.look(&mut list, Rect::default(), soon());
        assert!(list.asked < 120, "{} questions", list.asked);
        let t = s.tree(&list, 4_000);
        assert_eq!(shown(&t).len(), 10);
        assert_eq!(shown(&t)[0], "Row 299");
        assert!(!t.nodes.iter().any(|n| n.id == "r400" || n.id == "b400"), "it is gone");
        assert!(t.nodes.iter().any(|n| n.id == "b999" && n.away));
        // The new one was not read yet, and is said to be there.
        assert_eq!(t.rest, 1);
        assert_eq!(s.more(&mut list, soon()), 0);
        assert!(s.tree(&list, 4_000).nodes.iter().any(|n| n.id == "b5000"));
    }

    #[test]
    fn one_that_stops_answering_leaves_what_is_known() {
        let mut list = List { patience: 3, ..List::new(1_000, 0) };
        let mut s = Sweep::new("w0".into(), "w0".into());
        assert!(s.look(&mut list, Rect::default(), soon()));
        let t = s.tree(&list, 4_000);
        assert!(!t.nodes.is_empty());
        assert!(t.rest > 0 || t.cut);
        list.patience = 0;
        assert!(!s.look(&mut list, Rect::default(), soon()), "it says nothing any more");
        // It comes back.
        list.patience = usize::MAX;
        assert!(s.look(&mut list, Rect::default(), soon()));
        assert_eq!(shown(&s.tree(&list, 4_000)).len(), 10);
    }

    #[test]
    fn where_a_list_lies() {
        let clip = Rect::new(0, 100, 200, 300);
        assert_eq!(lies(&Rect::new(0, 70, 200, 30), &clip), Lies::Before);
        assert_eq!(lies(&Rect::new(0, 71, 200, 30), &clip), Lies::In);
        assert_eq!(lies(&Rect::new(0, 400, 200, 30), &clip), Lies::After);
        // Side by side.
        assert_eq!(lies(&Rect::new(-50, 100, 50, 300), &clip), Lies::Before);
        assert_eq!(lies(&Rect::new(200, 100, 50, 300), &clip), Lies::After);
        // What a browser says of rows that are scrolled out of view.
        assert_eq!(lies(&Rect::new(20, 399, 80, 1), &clip), Lies::After);
        assert_eq!(lies(&Rect::new(20, 100, 80, 1), &clip), Lies::Before);
        assert_eq!(lies(&Rect::new(20, 250, 80, 1), &clip), Lies::In);
        let at = |role: &str| Node { role: role.into(), rect: Rect::new(20, 399, 80, 1), ..Node::default() };
        assert!(!seen(&at("button"), &clip) && seen(&at("pane"), &clip));
    }
}
