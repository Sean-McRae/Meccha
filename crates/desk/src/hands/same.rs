//! Which of several alike is meant. A list may get a row between the look and
//! the press: then another button of the same name lies at the same place, or
//! has the same control, as some programs hand theirs from row to row. So a
//! control is known by itself and by what it stands with, and it is looked at
//! once more right before anything is done to it.

use super::press::Seen;
use super::*;
use crate::view::{says, ROWS};

fn words(s: &str) -> Vec<String> {
    s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect()
}

/// What tells it from the others: a row's own name, else what stands with it.
fn tells(l: &Line) -> &str {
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
    pub(super) fn of_one_moment(&mut self, nodes: &mut [Node]) -> Result<bool> {
        let seen: Vec<usize> = (0..nodes.len()).filter(|i| !nodes[*i].away && !nodes[*i].rect.empty()).collect();
        let mut went = false;
        for _ in 0..3 {
            let mut other = false;
            for i in seen.iter().step_by((seen.len() / 12).max(1)) {
                other |= self.desk.node(&nodes[*i].id)?.is_some_and(|n| n.rect != nodes[*i].rect);
            }
            if !other {
                break;
            }
            went = true;
            for i in &seen {
                if let Some(n) = self.desk.node(&nodes[*i].id)? {
                    nodes[*i] = Node { depth: nodes[*i].depth, ..n };
                }
            }
        }
        Ok(went)
    }

    /// The control at a place right now. A window that moves is read until
    /// it is certain what lies there: a button that is just on its way must
    /// not pass for a place where nothing is.
    pub(super) fn lies_now(&mut self, run: &mut Run, w: &Window, x: i32, y: i32) -> Result<(Option<Line>, Option<Seen>)> {
        let session = run.ask.session.clone();
        for _ in 0..4 {
            let (line, seen) = self.lies_at(&session, w, x, y);
            let near = |l: &Line| l.alike && Rect::new(l.rect.x, l.rect.y - l.rect.h, l.rect.w, l.rect.h * 3).holds(x, y);
            let sure = match &line {
                Some(l) if l.alike => self.desk.node(&l.node)?.is_none_or(|n| n.lies(x, y)),
                _ => !self.went || !seen.as_ref().is_some_and(|s| s.view.lines.iter().any(near)),
            };
            if sure {
                return Ok((line, seen));
            }
            self.pause(run, 15)?;
        }
        Err(RESTLESS.into())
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

    /// The control that was seen as `l`, wherever it is now.
    pub(super) fn as_now(&mut self, run: &mut Run, w: &Window, l: &Line) -> Result<Line> {
        if let Some(n) = self.stands(l)? {
            return Ok(Line { rect: n.rect, disabled: n.disabled, away: n.away, ..l.clone() });
        }
        let session = run.ask.session.clone();
        let view = self.look(&session, w)?;
        let was = l.index.unwrap_or(0);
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

    /// The last look before something is done to a control: how it is now.
    /// [`MOVED`]: it is another by now, and has to be found again.
    pub(super) fn yet(&mut self, run: &mut Run, w: &Window, l: &Line) -> Result<Node> {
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
        for _ in 0..5 {
            let now = self.yet(run, &place.window.clone(), line)?;
            let Some(l) = place.line.as_mut().filter(|l| now.rect != l.rect && !now.rect.empty()) else { break };
            (l.rect, l.away) = (now.rect, now.away);
            (x, y) = self.reach(run, place)?;
            self.glide(run, x, y, 3, 1)?;
        }
        self.click_at(run, x, y, button, times, with)?;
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
            let there = match self.stands(line)? {
                Some(n) if at.is_none_or(|(x, y)| n.lies(x, y)) => continue,
                Some(_) => String::new(),
                None if line.head.is_empty() => String::new(),
                None => self.desk.node(&line.head)?.map(|h| says(&h)).filter(|h| !h.is_empty()).map(|h| format!(", and beside it stands \"{}\" now", cap(&h, 60))).unwrap_or_default(),
            };
            run.notes.push(format!("the window went on in the moment of this act{there}: another row may have got it. Check that it was {}", self.brief(line)));
            break;
        }
        Ok(())
    }

    /// Whether what stands beside a control at a place of a picture has
    /// changed since the model saw that picture: it may mean another one.
    pub(super) fn gone_on(&mut self, session: &str, step: &Value, w: &Window, l: &Line) -> Result<bool> {
        if !l.alike || l.head.is_empty() {
            return Ok(false);
        }
        let Some(number) = self.base(session, step)?.map(|b| b.0) else { return Ok(false) };
        let Some(shot) = self.session(session).shots.iter().find(|s| s.number == number).map(|s| (s.picture.clone(), s.frame.clone())) else { return Ok(false) };
        let Some(head) = self.desk.node(&l.head)?.map(|n| n.rect).filter(|r| !r.empty()) else { return Ok(false) };
        let all = self.desk.windows()?;
        let (now, area) = match shot.1.window {
            Some(_) => self.window_picture(w, &all)?,
            None => (self.desk.capture(shot.1.area)?, shot.1.area),
        };
        let now = now.within(SIDE);
        // Another cut of it: the two cannot be laid side by side.
        if (area.w, area.h) != (shot.1.area.w, shot.1.area.h) || (now.w, now.h) != (shot.0.w, shot.0.h) {
            return Ok(false);
        }
        let k = now.w as f64 / area.w.max(1) as f64;
        let at = |n: i32| (n as f64 * k) as i32;
        let strip = Rect::new(at(head.x - area.x), at(head.y - area.y), at(head.w).max(1), at(head.h).max(1));
        Ok(now.changes(&shot.0).iter().any(|r| !r.meet(&strip).empty()))
    }
}
