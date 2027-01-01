//! What is asked of a Windows program while one of its windows is read. In
//! programs made of many small windows, as those of the old kinds are, UI
//! Automation goes from one to the next by asking the program each time, some
//! milliseconds for each. Windows itself tells all of them and where they are
//! in a moment, without the program. So nothing is asked of those that cannot
//! be seen.
//!
//! Programs without such windows take a millisecond and more for every
//! control in a long list when all of it is asked for at once, and cannot be
//! interrupted. There one is found that lies in view, and from it one goes to
//! its neighbours; the others follow one by one when there is time.
//!
//! What a question costs the program it is put to, and with it the person who
//! works there, as `tests/hold.rs` measured it: each alone, in a window of a
//! thousand rows (a text, a field, a button) opened for it. How long until the
//! answer, and how long the program stood still, in ms:
//!
//! | question                          | WinForms       | WPF         | Edge      |
//! |-----------------------------------|----------------|-------------|-----------|
//! | a window, a control by its number | 16, 6          | 8, 3        | 2, 0      |
//! | a control asked again             | 1, 0           | 1, 0        | 0, 0      |
//! | what lies at a place              | 8, 0           | 154, 149    | 11, 11    |
//! | what it is in                     | 2, 0           | 2, 0        | 1, 0      |
//! | the first in it                   | 2, 0           | 3, 0        | 1, 0      |
//! | the next one                      | 2, 0           | 9, 5        | 1, 0      |
//! | the one before                    | 4, 0           | 9, 2        | 16, 0     |
//! | the words of a page               | -              | -           | 49, 44    |
//! | **the last in it**                | none, 100,001+ | 2, 0        | 1, 1      |
//! | all directly in it                | 1343, 275      | 5821, 101   | 1114, 64  |
//! | the window with all in it         | 1914, 8        | 3135+, 103  | 236, 136  |
//! | a search through the window       | 1686, 14       | 3149+, 102  | 69, 44    |
//!
//! So nobody asks for the last one: WinForms stood still for as long as was
//! measured, and a time limit of ours ends only our waiting. The three under
//! it take too long for a look; "+" is where the answer was given up. A new
//! question gets in with its numbers only.

use super::*;
use crate::sweep::{lies, Ask, Is, Kid, Lies, HASTE};

/// These hold nothing when they are a window of their own.
const SIMPLE: &[&str] = &["button", "toggle button", "text", "text box", "password box", "checkbox", "radio button", "link", "image", "progress bar", "slider", "spinner"];
/// More small windows in one than this, and only Windows is asked for them.
const FEW: usize = 24;

/// More controls in one than this, and it is gone through one by one.
const LONG: usize = 40;
/// So many neighbours in a row out of view, and the part in view is over.
const PAST: usize = 4;
/// What lies between small windows is looked for again after so long.
const AGAIN: Duration = Duration::from_secs(5);
/// Such a list is gone through again after so long.
const OLD: Duration = Duration::from_secs(30);

/// A control, or a small window that was not asked for its control yet.
#[derive(Clone)]
pub enum At {
    Window(isize),
    Is(IUIAutomationElement),
}

/// A control in a list, how it is called and how it is.
type Seen = (String, IUIAutomationElement, Option<Node>);

/// The small windows in one that can be seen, by what they are in, each list
/// in the order UI Automation has them; and where each is. All of it is of
/// one moment, while what the program says of them comes one after the other.
#[derive(Default)]
pub(super) struct Stands {
    within: HashMap<isize, Vec<(isize, Rect)>>,
    places: HashMap<isize, Rect>,
}

impl Stands {
    /// Where a control is, if it is a small window.
    pub fn place(&self, id: &str) -> Option<Rect> {
        self.places.get(&window_of(id)?).copied()
    }
}

/// Besides small windows a window holds this: what is no window, before them
/// and after them.
#[derive(Clone, Default)]
pub(super) struct Loose {
    before: Vec<(String, IUIAutomationElement)>,
    after: Vec<(String, IUIAutomationElement)>,
}

/// A long list, as far as it is known, in its order.
#[derive(Default)]
pub(super) struct Chain {
    all: Vec<(String, IUIAutomationElement)>,
    /// So far it was gone through from the beginning.
    at: Option<String>,
    /// When its end was reached, and nothing new was seen since.
    whole: Option<Instant>,
    /// It was reached once.
    known: bool,
    /// The first that was in view.
    seen: Option<IUIAutomationElement>,
}

impl Chain {
    /// Put neighbours that were just seen in their place.
    fn lay(&mut self, block: &[(String, IUIAutomationElement)], begins: bool) {
        let (Some(first), Some(last)) = (block.first(), block.last()) else { return };
        let names: HashSet<&String> = block.iter().map(|b| &b.0).collect();
        let had = self.all.iter().filter(|a| names.contains(&a.0)).count();
        let place = |id: &String| self.all.iter().position(|a| a.0 == *id);
        let from = if begins { Some(0) } else { place(&first.0) };
        let to = place(&last.0);
        let (from, to) = match (from, to) {
            (Some(a), Some(b)) if a <= b => (a, b + 1),
            (Some(a), _) => (a, if begins { 0 } else { a + 1 }),
            (None, Some(b)) => (b, b + 1),
            (None, None) => (self.all.len(), self.all.len()),
        };
        let after = self.all.split_off(to);
        self.all.truncate(from);
        self.all.retain(|a| !names.contains(&a.0));
        self.all.extend(block.iter().cloned());
        self.all.extend(after.into_iter().filter(|a| !names.contains(&a.0)));
        if had < block.len() {
            (self.whole, self.at) = (None, None);
        }
    }
}

/// What Windows itself knows of a small window, without its program: enough
/// to see and to press what is there while the program is busy.
fn plain(w: HWND) -> Option<Node> {
    if !unsafe { IsWindow(Some(w)) }.as_bool() {
        return None;
    }
    let mut r = RECT::default();
    let _ = unsafe { GetWindowRect(w, &mut r) };
    let mut n = Node { id: name_of(w.0 as isize), rect: rect(r), disabled: !unsafe { IsWindowEnabled(w) }.as_bool(), ..Node::default() };
    let style = unsafe { GetWindowLongW(w, GWL_STYLE) };
    let kind = class(w).to_lowercase();
    let role = if unsafe { GetAncestor(w, GA_ROOT) } == w {
        "window"
    } else if kind.contains("button") {
        match style & 0xf {
            2 | 3 | 5 | 6 => "checkbox",
            4 | 9 => "radio button",
            7 => "group",
            _ => "button",
        }
    } else if kind.contains("combobox") {
        "combo box"
    } else if kind.contains("edit") {
        "text box"
    } else if kind.contains("static") {
        "text"
    } else if kind.contains("listbox") || kind.contains("listview") {
        "list"
    } else if kind.contains("treeview") {
        "tree"
    } else {
        "pane"
    };
    n.role = role.into();
    if role == "text box" {
        // What is written there only the program can say.
        n.secret = style & 0x20 != 0;
        n.fixed = style & 0x800 != 0;
        if !n.fixed {
            n.can.push(Can::Set);
        }
    } else {
        let mut buf = [0u16; 512];
        let len = unsafe { InternalGetWindowText(w, &mut buf) };
        n.name = String::from_utf16_lossy(&buf[..len.max(0) as usize]).replace('&', "");
        match role {
            "button" => n.can.push(Can::Press),
            "checkbox" => n.can.push(Can::Toggle),
            "radio button" => n.can.push(Can::Select),
            _ => {}
        }
    }
    Some(n)
}

/// Whether the program takes what comes to this window now, within so many
/// milliseconds. One that does not is busy, and every question to it would
/// wait.
pub(super) fn answers(w: HWND, most: u32) -> bool {
    unsafe { SendMessageTimeoutW(w, WM_NULL, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG, most, None) }.0 != 0
}

pub(super) fn stands(top: HWND) -> Stands {
    unsafe extern "system" fn each(w: HWND, out: LPARAM) -> BOOL {
        // SAFETY: it is the list below, which outlives this.
        unsafe { &mut *(out.0 as *mut Vec<HWND>) }.push(w);
        BOOL(1)
    }
    let mut all: Vec<HWND> = Vec::new();
    let _ = unsafe { EnumChildWindows(Some(top), Some(each), LPARAM(&mut all as *mut _ as isize)) };
    let mut out = Stands::default();
    for w in all.into_iter().filter(|w| unsafe { IsWindowVisible(*w) }.as_bool()) {
        let mut r = RECT::default();
        let place = unsafe { GetWindowRect(w, &mut r) }.map(|()| rect(r)).unwrap_or_default();
        out.within.entry(unsafe { GetAncestor(w, GA_PARENT) }.0 as isize).or_default().push((w.0 as isize, place));
        out.places.insert(w.0 as isize, place);
    }
    out
}

/// How a small window's control is called; the same UI Automation says.
pub(super) fn name_of(w: isize) -> String {
    format!("42.{}", w as i32)
}

/// The small window a control is.
pub(super) fn window_of(id: &str) -> Option<isize> {
    id.strip_prefix("42.")?.parse::<i32>().ok().map(|n| n as isize)
}

fn holds(el: &IUIAutomationElement, p: POINT) -> bool {
    unsafe { el.CachedBoundingRectangle() }.is_ok_and(|r| p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom)
}

/// The next one; false: whether there is one was not said, as against that
/// there is none.
fn next(told: windows::core::Result<IUIAutomationElement>) -> (Option<IUIAutomationElement>, bool) {
    match told {
        Ok(e) => (Some(e), true),
        Err(e) => (None, e.code().is_ok()),
    }
}

impl Windows {
    pub(super) fn from_window(&self, id: &str) -> Option<IUIAutomationElement> {
        unsafe { self.uia.ElementFromHandleBuildCache(HWND(window_of(id)? as *mut c_void), &self.one) }.ok()
    }

    /// The control as the cache of `el` has it, kept for whoever acts on it.
    fn made(&mut self, el: IUIAutomationElement, id: String) -> Option<Node> {
        let mut n = node(&el, id.clone(), 0);
        // What is left of a control that is gone answers with nothing.
        if n.rect.empty() && n.name.is_empty() && n.role == "custom" {
            return None;
        }
        if n.value.is_none() && n.role == "document" && !n.secret && !n.away && flag(&el, UIA_IsTextPatternAvailablePropertyId) == Some(true) {
            n.value = words(&el);
        }
        // In view is what the ones around it leave of it.
        if let Some(r) = self.stands.place(&id) {
            (n.rect, n.away) = (r, false);
        }
        self.els.insert(id, el);
        Some(n)
    }

    /// Wait for one answer as long as there is time.
    fn at_most(&self, until: Instant) -> bool {
        let left = until.saturating_duration_since(Instant::now()).as_millis() as u32;
        // Less than this it does not take. In steps: to set it takes time, too.
        self.patient([50, 100, 200].into_iter().find(|t| *t >= left).unwrap_or(QUICK));
        left > 0
    }

    /// The next one in a list, or the one before.
    fn beyond(&mut self, walk: &IUIAutomationTreeWalker, el: &IUIAutomationElement, back: bool) -> Option<Seen> {
        let mut at = el.clone();
        loop {
            let (one, said) = next(unsafe { if back { walk.GetPreviousSiblingElementBuildCache(&at, &self.one) } else { walk.GetNextSiblingElementBuildCache(&at, &self.one) } });
            self.short |= !said;
            at = one?;
            if !foreign(&at, self.reading) {
                let id = runtime_id(&at)?;
                let node = self.made(at.clone(), id.clone());
                return Some((id, at, node));
            }
        }
    }

    /// One of a list that lies here on the screen, by looking what does.
    fn hit(&self, walk: &IUIAutomationTreeWalker, id: &str, clip: &Rect, until: Instant) -> Option<IUIAutomationElement> {
        for (x, y) in [(3, 1), (1, 1), (5, 1), (3, 3), (1, 3), (5, 3), (3, 5)] {
            let p = POINT { x: clip.x + clip.w * x / 6, y: clip.y + clip.h * y / 6 };
            if unsafe { GetAncestor(WindowFromPoint(p), GA_ROOT) } != self.reading {
                continue;
            }
            if !self.at_most(until) {
                return None;
            }
            let Ok(mut el) = (unsafe { self.uia.ElementFromPointBuildCache(p, &self.one) }) else { continue };
            for _ in 0..24 {
                let Ok(up) = (unsafe { walk.GetParentElementBuildCache(&el, &self.one) }) else { break };
                match runtime_id(&up) {
                    Some(u) if u == id => return Some(el),
                    Some(_) => el = up,
                    None => break,
                }
            }
        }
        None
    }

    /// The part of a long list that is in view, and what is known of the
    /// rest. `block`: its beginning, where that was just read.
    fn long(&mut self, walk: &IUIAutomationTreeWalker, of: &Node, el: &IUIAutomationElement, mut block: Vec<Seen>, until: Instant) -> Option<Vec<Kid<At>>> {
        let id = of.id.clone();
        let mut chain = self.chains.remove(&id).unwrap_or_default();
        let clip = of.rect.meet(&Self::frame(self.reading));
        let where_is = |n: &Option<Node>| n.as_ref().map(|n| n.rect).filter(|r| !r.empty()).map(|r| lies(&r, &clip));
        let after = |b: &[Seen]| b.iter().rev().take_while(|b| where_is(&b.2) == Some(Lies::After)).count();
        let mut begins = !block.is_empty();
        if block.first().is_some_and(|b| where_is(&b.2) != Some(Lies::Before)) {
            self.forward(walk, &mut block, &after, until);
        } else if !of.away && !clip.empty() && self.at_most(until) {
            block.clear();
            let first = unsafe { walk.GetFirstChildElementBuildCache(el, &self.one) }.ok().and_then(|e| {
                let id = runtime_id(&e)?;
                let node = self.made(e.clone(), id.clone());
                Some((id, e, node))
            });
            let Some(first) = first else {
                // Empty by now, or it did not answer.
                if self.at_most(until) {
                    return Some(Vec::new());
                }
                self.chains.insert(id, chain);
                return None;
            };
            begins = where_is(&first.2) != Some(Lies::Before);
            let from = if begins {
                Some(first)
            } else {
                let again = chain.seen.take().and_then(|e| {
                    let new = unsafe { e.BuildUpdatedCache(&self.one) }.ok()?;
                    let id = runtime_id(&new)?;
                    let node = self.made(new.clone(), id.clone());
                    (where_is(&node) == Some(Lies::In)).then_some((id, new, node))
                });
                again.or_else(|| {
                    // Something may lie over it; then among those known, as
                    // they are in order. The program itself is not told to
                    // search: that would hold it up for as long as it is.
                    let e = self.hit(walk, &id, &clip, until).or_else(|| {
                        let (mut low, mut high) = (0, chain.all.len());
                        while low < high && self.at_most(until) {
                            let mid = (low + high) / 2;
                            let new = unsafe { chain.all[mid].1.BuildUpdatedCache(&self.one) }.ok()?;
                            let r = unsafe { new.CachedBoundingRectangle() }.map(rect).ok().filter(|r| !r.empty())?;
                            match lies(&r, &clip) {
                                Lies::Before => low = mid + 1,
                                Lies::After => high = mid,
                                Lies::In => return Some(new),
                            }
                        }
                        None
                    })?;
                    let id = runtime_id(&e)?;
                    let node = self.made(e.clone(), id.clone());
                    Some((id, e, node))
                })
            };
            if let Some(from) = from {
                let mut past = 0;
                let mut at = from.1.clone();
                while !begins && past < PAST && self.at_most(until) {
                    let Some(one) = self.beyond(walk, &at, true) else { break };
                    past = if where_is(&one.2) == Some(Lies::Before) { past + 1 } else { 0 };
                    at = one.1.clone();
                    block.push(one);
                }
                block.reverse();
                block.push(from);
                self.forward(walk, &mut block, &after, until);
            } else {
                self.short = true;
            }
        }
        // Whether something above it is in view was not found out.
        let over = !self.at_most(until);
        self.short |= !of.away && over;
        chain.seen = block.iter().find(|b| where_is(&b.2) == Some(Lies::In)).map(|b| b.1.clone());
        chain.lay(&block.iter().map(|b| (b.0.clone(), b.1.clone())).collect::<Vec<_>>(), begins);
        let mut new: HashMap<String, Option<Node>> = block.into_iter().map(|b| (b.0, b.2)).collect();
        let kids = chain.all.iter().map(|(id, el)| Kid { id: id.clone(), el: At::Is(el.clone()), is: new.remove(id).flatten().map_or_else(|| if over { Is::Same } else { Is::Away }, Is::Told) }).collect();
        self.chains.insert(id, chain);
        Some(kids)
    }

    /// From the last of these on, as far as they are in view.
    fn forward(&mut self, walk: &IUIAutomationTreeWalker, block: &mut Vec<Seen>, after: &dyn Fn(&[Seen]) -> usize, until: Instant) {
        while after(block) < PAST {
            let one = if self.at_most(until) { block.last().cloned().and_then(|last| self.beyond(walk, &last.1, false)) } else { None };
            let Some(one) = one else {
                self.short |= !self.at_most(until);
                break;
            };
            block.push(one);
        }
    }

    /// What lies in a control, and whether that is all: more than a few are
    /// not asked for.
    fn few(&mut self, walk: &IUIAutomationTreeWalker, el: &IUIAutomationElement, until: Instant) -> (Vec<Seen>, bool) {
        let mut out = Vec::new();
        let (mut at, mut said) = next(unsafe { walk.GetFirstChildElementBuildCache(el, &self.one) });
        while let Some(e) = at.take() {
            if !foreign(&e, self.reading) {
                if out.len() == LONG || !self.at_most(until) {
                    return (out, false);
                }
                if let Some(id) = runtime_id(&e) {
                    let node = self.made(e.clone(), id.clone());
                    out.push((id, e.clone(), node));
                }
            }
            (at, said) = next(unsafe { walk.GetNextSiblingElementBuildCache(&e, &self.one) });
        }
        self.short |= !said;
        (out, true)
    }

    /// What is no window in one that holds many: what comes before the first of
    /// them, and what lies at places that none of them covers. The program is
    /// never asked for its last one, nor for what comes after it: with a
    /// hundred small windows it stands still for most of a second over that,
    /// with a thousand for more than a minute, and no time limit of ours ends
    /// that for the person who works with it.
    fn loose(&mut self, w: isize, el: &IUIAutomationElement, clip: &Rect, until: Instant) -> Option<Loose> {
        if let Some((_, l)) = self.loose.get(&w).filter(|(at, _)| at.elapsed() < AGAIN) {
            return Some(l.clone());
        }
        let walk = unsafe { self.uia.ControlViewWalker() }.ok()?;
        let is_window = |e: &IUIAutomationElement| unsafe { e.CachedNativeWindowHandle() }.is_ok_and(|h| !h.is_invalid());
        let mut out = Loose::default();
        let (mut at, mut said) = next(unsafe { walk.GetFirstChildElementBuildCache(el, &self.one) });
        while let Some(e) = at.take().filter(|e| out.before.len() < 40 && !is_window(e)) {
            (at, said) = next(unsafe { walk.GetNextSiblingElementBuildCache(&e, &self.one) });
            if let Some(id) = runtime_id(&e) {
                out.before.push((id, e));
            }
        }
        if !said {
            return None;
        }
        let own = name_of(w);
        let mut ours = false;
        for i in 0..40 {
            let p = POINT { x: clip.x + clip.w * (i % 5 * 2 + 1) / 10, y: clip.y + clip.h * (i / 5 * 2 + 1) / 16 };
            let there = unsafe { WindowFromPoint(p) };
            ours |= unsafe { GetAncestor(there, GA_ROOT) } == self.reading;
            if there.0 as isize != w || out.before.iter().chain(&out.after).any(|(_, e)| holds(e, p)) {
                continue;
            }
            if !self.at_most(until) {
                return None;
            }
            let Ok(mut el) = (unsafe { self.uia.ElementFromPointBuildCache(p, &self.one) }) else { continue };
            for _ in 0..24 {
                let Some(id) = runtime_id(&el).filter(|id| *id != own) else { break };
                let Ok(up) = (unsafe { walk.GetParentElementBuildCache(&el, &self.one) }) else { break };
                if runtime_id(&up).as_ref() == Some(&own) {
                    if !out.before.iter().chain(&out.after).any(|b| b.0 == id) {
                        out.after.push((id, el));
                    }
                    break;
                }
                el = up;
            }
        }
        // Where other windows lie over it nothing was found out.
        if ours {
            self.loose.insert(w, (Instant::now(), out.clone()));
        }
        Some(out)
    }

    /// Whether these are nothing but the inside of a field or a button: its
    /// own words, and what they scroll in.
    fn inside(&mut self, walk: &IUIAutomationTreeWalker, n: &Node, kids: &[Seen], until: Instant, deep: u8) -> bool {
        let own = |c: &Node| c.name.is_empty() || n.name.contains(&c.name) || n.value.as_ref().is_some_and(|v| v.contains(&c.name));
        kids.iter().all(|(_, el, c)| {
            let Some(c) = c else { return false };
            match c.role.as_str() {
                "scroll bar" => true,
                "text" => own(c),
                "pane" | "custom" | "group" => deep > 0 && own(c) && c.can.is_empty() && matches!(self.few(walk, el, until), (more, true) if self.inside(walk, n, &more, until, deep - 1)),
                _ => false,
            }
        })
    }

    fn lies_in(&mut self, walk: &IUIAutomationTreeWalker, n: &Node, until: Instant) -> Option<Vec<Kid<At>>> {
        let own = window_of(&n.id);
        let windows = own.and_then(|w| self.stands.within.get(&w)).cloned().unwrap_or_default();
        if windows.is_empty() && own.is_some() && SIMPLE.contains(&n.role.as_str()) {
            return Some(Vec::new());
        }
        if self.bare.contains(&n.id) {
            return Some(Vec::new());
        }
        let time = self.at_most(until);
        let el = self.els.get(&n.id).cloned();
        let kid = |(id, el): (String, IUIAutomationElement)| Kid { id, el: At::Is(el), is: Is::There };
        if let Some(w) = own.filter(|w| !windows.is_empty() && (!time || el.is_none() || windows.len() > FEW || self.loose.get(w).is_some_and(|(at, _)| at.elapsed() < AGAIN))) {
            let clip = n.rect.meet(&Self::frame(self.reading));
            let l = match &el {
                Some(el) if time => self.loose(w, el, &clip, until),
                _ => self.loose.get(&w).map(|l| l.1.clone()),
            };
            self.short |= l.is_none() && !n.away;
            let l = l.unwrap_or_default();
            let those = windows.into_iter().map(|(w, r)| Kid { id: name_of(w), el: At::Window(w), is: Is::At(r) });
            return Some(l.before.into_iter().map(kid).chain(those).chain(l.after.into_iter().map(kid)).collect());
        }
        let el = el.filter(|_| time)?;
        let mut begun = Vec::new();
        if !self.chains.contains_key(&n.id) {
            let (out, all) = self.few(walk, &el, until);
            if all {
                // A field or a button that held nothing, or only its own
                // words, is not asked for that at every look.
                if SIMPLE.contains(&n.role.as_str()) && self.inside(walk, n, &out, until, 2) && self.at_most(until) {
                    self.bare.insert(n.id.clone());
                }
                // The next time Windows is asked, where only windows are in it.
                if let Some(w) = own.filter(|_| !windows.is_empty() && out.len() == windows.len() && out.iter().all(|k| window_of(&k.0).is_some())) {
                    self.loose.insert(w, (Instant::now(), Loose::default()));
                }
                return Some(out.into_iter().map(|(id, el, node)| Kid { id, el: At::Is(el), is: node.map_or(Is::There, Is::Told) }).collect());
            }
            begun = out;
        }
        self.long(walk, n, &el, begun, until)
    }
}

impl Ask for Windows {
    type El = At;

    fn each(&mut self, els: &[At], until: Instant) -> Vec<Option<Node>> {
        els.iter()
            .map(|e| {
                if !self.at_most(until) || Instant::now() + HASTE > until {
                    return None;
                }
                let (el, id) = match e {
                    At::Window(w) => {
                        // To ask it again takes a quarter of the time.
                        let id = name_of(*w);
                        // Not one without a name: it may have been made while
                        // its program did not answer.
                        let named = |el: &&IUIAutomationElement| unsafe { el.CachedName() }.is_ok_and(|n| !n.is_empty());
                        let again = self.els.get(&id).filter(named).and_then(|el| unsafe { el.BuildUpdatedCache(&self.one) }.ok());
                        let (began, most) = (Instant::now(), until.saturating_duration_since(Instant::now()).min(Duration::from_millis(QUICK as u64)));
                        let el = again.or_else(|| unsafe { self.uia.ElementFromHandleBuildCache(HWND(*w as *mut c_void), &self.one) }.ok())?;
                        // Where the program did not answer in time the system
                        // makes one up that lacks what only the program knows.
                        if began.elapsed() + Duration::from_millis(5) > most {
                            return None;
                        }
                        (el, id)
                    }
                    At::Is(el) => {
                        let new = unsafe { el.BuildUpdatedCache(&self.one) }.ok()?;
                        let id = runtime_id(&new)?;
                        (new, id)
                    }
                };
                self.made(el, id)
            })
            .collect()
    }

    fn below(&mut self, of: &[(At, Node)], until: Instant) -> Vec<Option<Vec<Kid<At>>>> {
        let Ok(walk) = (unsafe { self.uia.ControlViewWalker() }) else { return of.iter().map(|_| None).collect() };
        of.iter().map(|(_, n)| self.lies_in(&walk, n, until)).collect()
    }

    fn short(&mut self) -> bool {
        std::mem::take(&mut self.short)
    }

    /// Of a small window Windows knows it, without its program.
    fn place(&mut self, el: &At, until: Instant) -> Option<Rect> {
        let own = match el {
            At::Window(w) => Some(*w),
            At::Is(el) => runtime_id(el).and_then(|id| window_of(&id)),
        };
        if let Some(w) = own {
            let mut r = RECT::default();
            return unsafe { GetWindowRect(HWND(w as *mut c_void), &mut r) }.ok().map(|()| rect(r));
        }
        let At::Is(el) = el else { return None };
        if !self.at_most(until) {
            return None;
        }
        let new = unsafe { el.BuildUpdatedCache(&self.one) }.ok()?;
        unsafe { new.CachedBoundingRectangle() }.map(rect).ok()
    }

    fn plain(&mut self, el: &At) -> Option<Node> {
        match el {
            At::Window(w) => plain(HWND(*w as *mut c_void)),
            At::Is(_) => None,
        }
    }

    fn goes_on(&self, id: &str) -> Option<bool> {
        let c = self.chains.get(id)?;
        match c.whole {
            None => Some(!c.known),
            Some(at) => (at.elapsed() > OLD).then_some(false),
        }
    }

    fn on(&mut self, (_, n): &(At, Node), until: Instant) -> Option<Vec<Kid<At>>> {
        let walk = unsafe { self.uia.ControlViewWalker() }.ok()?;
        let mut chain = self.chains.remove(&n.id)?;
        if chain.whole.take().is_some() {
            chain.at = None;
        }
        let mut new: HashMap<String, Node> = HashMap::new();
        // The place of the next one.
        let mut at = chain.at.take().and_then(|id| chain.all.iter().position(|a| a.0 == id)).map_or(0, |i| i + 1);
        while self.at_most(until) {
            let one = if at == 0 {
                let first = self.els.get(&n.id).cloned().and_then(|el| unsafe { walk.GetFirstChildElementBuildCache(&el, &self.one) }.ok());
                first.and_then(|e| {
                    let id = runtime_id(&e)?;
                    let node = self.made(e.clone(), id.clone());
                    Some((id, e, node))
                })
            } else {
                let before = chain.all[at - 1].1.clone();
                self.beyond(&walk, &before, false)
            };
            let Some((id, el, node)) = one else {
                if !self.at_most(until) {
                    break;
                }
                // The end of it; or the one before is gone, and it begins
                // anew.
                if at == 0 || unsafe { chain.all[at - 1].1.CurrentControlType() }.is_ok() {
                    chain.all.truncate(at);
                    (chain.whole, chain.known) = (Some(Instant::now()), true);
                } else {
                    chain.all.remove(at - 1);
                    at = 0;
                }
                break;
            };
            match chain.all[at..].iter().position(|a| a.0 == id) {
                Some(j) => {
                    chain.all.drain(at..at + j);
                    chain.all[at].1 = el;
                }
                None => {
                    // It moved to behind its place, or is new.
                    if let Some(j) = chain.all[..at].iter().position(|a| a.0 == id) {
                        chain.all.remove(j);
                        at -= 1;
                    }
                    chain.all.insert(at, (id.clone(), el));
                }
            }
            at += 1;
            if let Some(n) = node {
                new.insert(id, n);
            }
        }
        chain.at = at.checked_sub(1).and_then(|i| chain.all.get(i)).map(|a| a.0.clone());
        let kids = chain.all.iter().map(|(id, el)| Kid { id: id.clone(), el: At::Is(el.clone()), is: new.remove(id).map_or(Is::Same, Is::Told) }).collect();
        self.chains.insert(n.id.clone(), chain);
        Some(kids)
    }

    /// A window cuts off what lies in it, but for the list of a combo box.
    fn clips(&self, n: &Node) -> bool {
        n.role != "combo box" && window_of(&n.id).is_some() || matches!(n.role.as_str(), "list" | "table" | "tree" | "pane")
    }
}

