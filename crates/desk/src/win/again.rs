//! A window as it is now, without going through all of it again. In programs
//! made of many small windows, as those of the old kinds are, UI Automation
//! goes from one to the next by asking the program each time: ninety rows took
//! 1.6 s, whatever was wanted to know of them. Windows itself tells where all
//! of them are, what they are called and whether they work in some
//! milliseconds, and asking a single control takes half of one. So after a
//! whole reading only that is asked which Windows does not tell: what a field
//! holds, a tick, and what is new.

use super::*;

windows::core::link!("user32.dll" "system" fn InternalGetWindowText(hwnd: HWND, text: *mut u16, most: i32) -> i32);

/// A window that is read faster than this is simply read.
const SLOW: Duration = Duration::from_millis(100);

/// These hold nothing that is no window itself. A list that was empty may
/// have entries by now, so it is read.
const SIMPLE: &[&str] = &["button", "toggle button", "text", "text box", "password box", "checkbox", "radio button", "link", "image", "progress bar", "slider", "spinner"];

/// What Windows says of a small window, without asking its program.
#[derive(Clone)]
pub(super) struct Stand {
    parent: isize,
    rect: Rect,
    enabled: bool,
    /// Some of it lies within all that it is in.
    shown: bool,
    title: String,
}

struct Part {
    node: Node,
    stand: Stand,
    /// Windows tells all there is to know of it.
    told: bool,
    /// It holds what is no window: it is read with all that is in it.
    whole: bool,
}

/// How a window was at the last reading.
pub(super) struct Kept {
    root: Node,
    /// What is no window in the window itself, before those that are, and
    /// after them: its title bar.
    before: Vec<Node>,
    after: Vec<Node>,
    parts: HashMap<isize, Part>,
}

/// All small windows in one that can be seen, each after the one it is in.
pub(super) fn stands(top: HWND) -> Vec<(isize, Stand)> {
    unsafe extern "system" fn each(w: HWND, out: LPARAM) -> BOOL {
        // SAFETY: it is the list below, which outlives this.
        unsafe { &mut *(out.0 as *mut Vec<HWND>) }.push(w);
        BOOL(1)
    }
    let place = |w: HWND| {
        let mut r = RECT::default();
        unsafe { GetWindowRect(w, &mut r) }.map(|()| rect(r)).unwrap_or_default()
    };
    let mut all: Vec<HWND> = Vec::new();
    let _ = unsafe { EnumChildWindows(Some(top), Some(each), LPARAM(&mut all as *mut _ as isize)) };
    // What of each can be seen at most, and whether it works.
    let mut within: HashMap<isize, (Rect, bool)> = HashMap::from([(top.0 as isize, (place(top), unsafe { IsWindowEnabled(top) }.as_bool()))]);
    let mut out = Vec::with_capacity(all.len());
    for w in all.into_iter().filter(|w| unsafe { IsWindowVisible(*w) }.as_bool()) {
        let parent = unsafe { GetAncestor(w, GA_PARENT) }.0 as isize;
        let Some((clip, works)) = within.get(&parent).copied() else { continue };
        let rect = place(w);
        let seen = rect.meet(&clip);
        let enabled = works && unsafe { IsWindowEnabled(w) }.as_bool();
        let mut buf = [0u16; 512];
        let n = unsafe { InternalGetWindowText(w, buf.as_mut_ptr(), buf.len() as i32) };
        within.insert(w.0 as isize, (seen, enabled));
        out.push((w.0 as isize, Stand { parent, rect, enabled, shown: !seen.empty(), title: String::from_utf16_lossy(&buf[..n.max(0) as usize]) }));
    }
    out
}

impl Windows {
    /// Note how a window was just read, if that took long and Windows shows
    /// the same in it, one after the other. `first`: how it was before that.
    pub(super) fn note_tree(&mut self, w: HWND, tree: &Tree, first: Vec<(isize, Stand)>, took: Duration) {
        // Only its beginning was wanted: what is known of all of it stays good,
        // as everything Windows does not tell is asked anew anyway.
        if tree.cut {
            return;
        }
        let id = w.0 as usize as u64;
        self.kept.remove(&id);
        if took < SLOW {
            return;
        }
        if let Some(k) = self.keep(w, &tree.nodes, &first.into_iter().collect()) {
            if self.kept.len() > 6 {
                self.kept.clear();
            }
            self.kept.insert(id, k);
        }
    }

    fn keep(&self, w: HWND, nodes: &[Node], first: &HashMap<isize, Stand>) -> Option<Kept> {
        let top = w.0 as isize;
        let own: Vec<isize> = nodes.iter().map(|n| self.els.get(&n.id).and_then(|e| unsafe { e.CachedNativeWindowHandle() }.ok()).map_or(0, |h| h.0 as isize)).collect();
        if own.first() != Some(&top) {
            return None;
        }
        // Which of them hold something that is no window.
        let mut whole: HashSet<isize> = HashSet::new();
        let mut path = vec![0usize];
        let mut parents = vec![0isize; nodes.len()];
        for (i, n) in nodes.iter().enumerate().skip(1) {
            while path.len() > 1 && path.last().is_some_and(|p| nodes[*p].depth >= n.depth) {
                path.pop();
            }
            let within = path.iter().rev().map(|p| own[*p]).find(|h| *h != 0)?;
            parents[i] = within;
            let leaf = nodes.get(i + 1).is_none_or(|o| o.depth <= n.depth);
            if own[i] == 0 {
                if within != top {
                    whole.insert(within);
                } else if path.len() > 1 || !leaf || !matches!(n.role.as_str(), "title bar" | "scroll bar") {
                    return None;
                }
            } else if leaf && !SIMPLE.contains(&n.role.as_str()) {
                whole.insert(own[i]);
            }
            path.push(i);
        }
        // How it is now that all is read: what came meanwhile is asked for
        // the next time, and what went is left out.
        let mut skip: HashSet<isize> = HashSet::new();
        let mut there: HashMap<isize, (usize, Stand)> = HashMap::new();
        for (at, (h, s)) in stands(w).into_iter().enumerate() {
            if whole.contains(&s.parent) || skip.contains(&s.parent) {
                skip.insert(h);
            } else {
                there.insert(h, (at, s));
            }
        }
        let mut out = Kept { root: nodes[0].clone(), before: Vec::new(), after: Vec::new(), parts: HashMap::new() };
        // How deep the one lies whose inside is passed over.
        let mut inside: Option<usize> = None;
        let mut last = None;
        for (i, n) in nodes.iter().enumerate().skip(1) {
            if inside.is_some_and(|d| n.depth > d) {
                continue;
            }
            inside = None;
            let h = own[i];
            if h == 0 {
                let list = if out.parts.is_empty() { &mut out.before } else { &mut out.after };
                list.push(n.clone());
                continue;
            }
            if out.parts.contains_key(&h) {
                return None;
            }
            let Some((at, stand)) = there.remove(&h) else {
                inside = Some(n.depth);
                continue;
            };
            // Windows has to show them in the same order, or it could not be
            // told where a new one belongs.
            if stand.parent != parents[i] || last.is_some_and(|l| at < l) || !out.after.is_empty() {
                return None;
            }
            last = Some(at);
            let whole = whole.contains(&h);
            if whole {
                inside = Some(n.depth);
            }
            let plain = n.value.is_none() && n.checked.is_none() && n.selected.is_none() && n.open.is_none() && n.number.is_none() && !n.mixed && !n.focused && !n.away && !n.secret;
            // It was read some time between the two.
            let fits = |s: &Stand| n.name == s.title && n.rect == s.rect && n.disabled != s.enabled;
            let told = plain && (fits(&stand) || first.get(&h).is_some_and(fits));
            out.parts.insert(h, Part { node: n.clone(), stand, told, whole });
        }
        // One that was there all the time, and that UI Automation leaves out.
        there.keys().all(|h| !first.contains_key(h)).then_some(out)
    }

    /// The window as it is now. None: it has to be read as a whole.
    pub(super) fn read_again(&mut self, w: HWND, most: usize) -> Option<Tree> {
        let mut kept = self.kept.remove(&(w.0 as usize as u64))?;
        if unsafe { IsHungAppWindow(w) }.as_bool() || dropped(w) {
            return None;
        }
        let top = w.0 as isize;
        let focus = beside::focused(w).0 as isize;
        let mut out = Tree::default();
        out.nodes.push(Node { depth: 0, ..self.node(&kept.root.id).ok().flatten()? });
        for n in &kept.before {
            out.nodes.push(Node { depth: n.depth, ..self.node(&n.id).ok().flatten()? });
        }
        let mut deep: HashMap<isize, usize> = HashMap::from([(top, 0)]);
        let mut skip: HashSet<isize> = HashSet::new();
        let now = stands(w);
        for (h, s) in now.iter().cloned() {
            if skip.contains(&s.parent) {
                skip.insert(h);
                continue;
            }
            if out.nodes.len() >= most {
                return None;
            }
            let depth = deep.get(&s.parent)? + 1;
            match kept.parts.remove(&h).filter(|p| !p.whole && p.stand.parent == s.parent) {
                Some(p) => {
                    let n = if p.told && p.stand.shown == s.shown && h != focus { Node { name: s.title, rect: s.rect, disabled: !s.enabled, ..p.node } } else { self.node(&p.node.id).ok().flatten()? };
                    deep.insert(h, depth);
                    out.nodes.push(Node { depth, ..n });
                }
                None => {
                    let el = unsafe { self.uia.ElementFromHandleBuildCache(HWND(h as *mut c_void), &self.whole) }.ok()?;
                    skip.insert(h);
                    self.collect(&el, w, depth, most, &mut out);
                }
            }
        }
        for n in &kept.after {
            out.nodes.push(Node { depth: n.depth, ..self.node(&n.id).ok().flatten()? });
        }
        self.note_tree(w, &out, now, SLOW);
        self.menus(w, &mut out);
        Some(out)
    }
}
