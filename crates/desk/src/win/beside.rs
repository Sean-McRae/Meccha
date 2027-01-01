//! Mouse and keys for one window alone: the messages that the real ones
//! would have caused there, sent to the very control. Nothing else on the
//! desktop hears of it, and the window may lie behind others.

use super::joined::{with_theirs, Joined, BUSY, ONLY, OVER, PATIENT};
use super::*;
use crate::{Person, Sent};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::UI::Controls::{EM_GETSEL, EM_SETSEL};

windows::core::link!("kernel32.dll" "system" fn GetTickCount() -> u32);

/// Classes of controls that act on these messages by themselves, and of
/// surfaces that listen only to the real mouse and keyboard.
const PLAIN: &[&str] = &[
    "button", "edit", "listbox", "combobox", "combolbox", "richedit", "systreeview32", "syslistview32", "sysheader32", "systabcontrol32", "toolbarwindow32", "msctls_", "sysdatetimepick32", "sysmonthcal32", "scintilla", "windowsforms10.",
];
const REAL: &[&str] = &["windows.ui.", "applicationframe", "microsoft.ui.", "winuidesktop", "xaml", "consolewindowclass", "cascadia_", "#32768"];

/// What is held down in the window worked in.
pub(super) struct Handed {
    at: (i32, i32),
    /// The control the button went down in: it has the mouse until it is up.
    grip: Option<HWND>,
    buttons: Vec<Button>,
    /// The press of a button, kept until it is let go or moved: between the
    /// two the system tells a control where the real mouse is, and one that
    /// is not under it forgets the press.
    late: Option<(HWND, u32, usize, isize)>,
    /// The control a click was last handed to, and where.
    clicked: Option<(HWND, i32, i32)>,
    /// Keys held, with the control they went to; Shift, Ctrl and Alt among
    /// them make the program's thread think they are down.
    keys: Vec<(HWND, u16, bool, String)>,
    joined: Option<Joined>,
    /// Where the button went down that was moved since.
    dragged: Option<(i32, i32)>,
    /// Whether a window has a password field, and when that was looked up.
    secrets: HashMap<u64, (Instant, bool)>,
}

impl Handed {
    pub(super) fn new() -> Handed {
        Handed { at: (0, 0), grip: None, buttons: Vec::new(), late: None, clicked: None, keys: Vec::new(), joined: None, dragged: None, secrets: HashMap::new() }
    }
}

fn kind(w: HWND) -> Sent {
    let class = class(w).to_lowercase();
    if PLAIN.iter().any(|p| class.starts_with(p)) {
        Sent::Yes
    } else if !alone::is() && REAL.iter().any(|r| class.starts_with(r)) {
        Sent::No
    } else {
        Sent::Perhaps
    }
}

fn ask(w: HWND, msg: u32, wp: usize, lp: isize) -> Option<isize> {
    let mut out = 0usize;
    let done = unsafe { SendMessageTimeoutW(w, msg, WPARAM(wp), LPARAM(lp), SMTO_ABORTIFHUNG, 400, Some(&mut out)) };
    (done.0 != 0).then_some(out as isize)
}

fn post(w: HWND, msg: u32, wp: usize, lp: isize) -> Result<()> {
    unsafe { PostMessageW(Some(w), msg, WPARAM(wp), LPARAM(lp)) }.map_err(bad("the window does not let the input through (it may run as administrator)"))
}

fn letters(w: HWND, text: &str) -> Result<()> {
    text.encode_utf16().try_for_each(|unit| post(w, WM_CHAR, if unit == 10 { 13 } else { unit as usize }, 1))
}

fn pair(x: i32, y: i32) -> isize {
    ((y as u16 as u32) << 16 | x as u16 as u32) as i32 as isize
}

fn inner(w: HWND, x: i32, y: i32) -> isize {
    let mut p = POINT { x, y };
    let _ = unsafe { ScreenToClient(w, &mut p) };
    pair(p.x, p.y)
}

/// The innermost control of a window at a place of the screen, whatever lies
/// over the window.
fn aim(top: HWND, x: i32, y: i32) -> HWND {
    let mut w = top;
    for _ in 0..40 {
        let mut p = POINT { x, y };
        let _ = unsafe { ScreenToClient(w, &mut p) };
        let c = unsafe { RealChildWindowFromPoint(w, p) };
        // A picture drawn by another process: the window under it listens.
        if c.is_invalid() || c == w || class(c).starts_with("Intermediate D3D") {
            break;
        }
        w = c;
    }
    w
}

/// The window the person is in. The system at times names a control of it.
pub(super) fn front() -> HWND {
    if alone::is() {
        return alone::front();
    }
    unsafe {
        let w = GetForegroundWindow();
        let root = GetAncestor(w, GA_ROOT);
        if root.is_invalid() { w } else { root }
    }
}

/// The control that has the keyboard as far as the window's own program knows.
pub(super) fn focused(top: HWND) -> HWND {
    let mut info = GUITHREADINFO { cbSize: std::mem::size_of::<GUITHREADINFO>() as u32, ..Default::default() };
    let thread = unsafe { GetWindowThreadProcessId(top, None) };
    let known = unsafe { GetGUIThreadInfo(thread, &mut info) }.is_ok();
    let f = info.hwndFocus;
    if known && !f.is_invalid() && unsafe { GetAncestor(f, GA_ROOT) } == top { f } else { top }
}

fn general(vk: u16) -> Option<u16> {
    Some(match vk {
        0xa0 | 0xa1 => 0x10,
        0xa2 | 0xa3 => 0x11,
        0xa4 | 0xa5 => 0x12,
        _ => return None,
    })
}

impl Windows {
    /// Where the window is covered, only controls that are windows themselves
    /// can be told.
    pub(super) fn lies_under(&mut self, top: HWND, x: i32, y: i32, until: &str) -> Option<Vec<Node>> {
        let place = POINT { x, y };
        let open = unsafe { GetAncestor(WindowFromPoint(place), GA_ROOT) } == top;
        let mut el = if open {
            unsafe { self.uia.ElementFromPointBuildCache(place, &self.one) }.ok()?
        } else {
            let h = aim(top, x, y);
            unsafe { self.uia.ElementFromHandleBuildCache(h, &self.one) }.ok().filter(|_| h != top)?
        };
        let up = unsafe { self.uia.ControlViewWalker() }.ok()?;
        let mut out = Vec::new();
        for _ in 0..24 {
            let id = runtime_id(&el)?;
            let n = node(&el, id.clone(), 0);
            if out.is_empty() && !open && (n.role == "document" || !crate::view::WORKS.contains(&n.role.as_str())) {
                return None;
            }
            self.els.insert(id.clone(), el.clone());
            out.push(n);
            if id == until || unsafe { el.CachedNativeWindowHandle() }.is_ok_and(|h| h == top) {
                break;
            }
            let Ok(next) = (unsafe { up.GetParentElementBuildCache(&el, &self.one) }) else { break };
            el = next;
        }
        Some(out)
    }

    pub(super) fn now(&self) -> Person {
        let down = |vk: i32| unsafe { GetAsyncKeyState(vk) } < 0;
        let mut last = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
        let known = unsafe { GetLastInputInfo(&mut last) }.as_bool();
        let front = front();
        // Not the mouse, the locks, what stands for a key on the left or the
        // right, and what an input method or a program only reports.
        let real = |vk: &u16| !matches!(vk, 0x10..=0x12 | 0x14..=0x1a | 0x1c..=0x1f | 0x90 | 0x91 | 0xe5 | 0xe7);
        let key = self.mine.borrow_mut().other((0x08..0xff).filter(real), Duration::from_millis(100), |vk| down(vk as i32));
        Person { window: front.0 as usize as u64, idle: known.then(|| unsafe { GetTickCount() }.wrapping_sub(last.dwTime) as u64), pressed: None, stop: down(0x1b) && down(0x11) && down(0x12) && down(0x10), key: Some(key), theirs: heard::theirs() }
    }

    /// The control keys go to, and what it makes of them.
    fn keys_go(&mut self, top: HWND, node: Option<&str>) -> Result<(HWND, Sent)> {
        // One that is a window itself is known without asking its program.
        let small = node.and_then(reads::window_of).map(|w| HWND(w as *mut c_void));
        if let Some(h) = small.filter(|h| *h != top && unsafe { GetAncestor(*h, GA_ROOT) } == top) {
            return Ok((h, kind(h)));
        }
        if let Some(el) = node.and_then(|id| self.els.get(id)) {
            // The two questions would wait for seconds each.
            if !reads::answers(top, PATIENT) {
                return Err(BUSY.into());
            }
            let own = unsafe { el.CurrentNativeWindowHandle() }.ok().filter(|h| !h.is_invalid() && *h != top);
            if let Some(h) = own {
                return Ok((h, kind(h)));
            }
            // Only drawn: it has them after a click was handed to it.
            let r = unsafe { el.CurrentBoundingRectangle() }.map(rect).unwrap_or_default();
            return Ok(match self.handed.clicked {
                Some((h, x, y)) if r.holds(x, y) => (h, kind(h).min(Sent::Perhaps)),
                _ => (top, Sent::No),
            });
        }
        let h = focused(top);
        Ok((h, kind(h)))
    }

    /// Give a control the keyboard within its own window. Not where the
    /// person is in another window of that program: it would take it from there.
    pub(super) fn settle(&mut self, top: HWND, node: &str) {
        let Ok((w, takes)) = self.keys_go(top, Some(node)) else { return };
        let thread = unsafe { GetWindowThreadProcessId(w, None) };
        if takes == Sent::No || w == top || w == focused(top) || thread == 0 || with_theirs(thread) && front() != top || self.handed.joined.is_some() {
            return;
        }
        // Nobody joins a program that does not answer.
        if unsafe { IsHungAppWindow(top) }.as_bool() || !reads::answers(w, PATIENT) {
            return;
        }
        // A field that gets the keyboard may mark all it holds, and the next
        // letter would write over it.
        let (mut from, mut to) = (0u32, 0u32);
        let marks = class(w).to_lowercase().contains("edit") && ask(w, EM_GETSEL, &mut from as *mut u32 as usize, &mut to as *mut u32 as isize).is_some();
        // Leaving a field may bring up a question, and that would hold us.
        let (done, heard) = std::sync::mpsc::channel();
        let (says, who) = std::sync::mpsc::channel();
        let to_it = w.0 as usize;
        std::thread::spawn(move || unsafe {
            let me = GetCurrentThreadId();
            let _ = says.send(me);
            if AttachThreadInput(me, thread, true).as_bool() {
                let _ = SetFocus(Some(HWND(to_it as *mut c_void)));
                let _ = AttachThreadInput(me, thread, false);
            }
            let _ = done.send(());
        });
        if heard.recv_timeout(Duration::from_millis(400)).is_err() {
            // It may wait as long as it likes, but not in that queue.
            if let Ok(it) = who.try_recv() {
                let _ = unsafe { AttachThreadInput(it, thread, false) };
            }
        } else if marks {
            ask(w, EM_SETSEL, from as usize, to as i32 as isize);
        }
    }

    /// Whether a password field is in this window, by what was read of it: its
    /// program is not told to search all of itself, which would hold it up.
    /// One that is not read to its end may have one.
    fn has_secrets(&mut self, top: HWND) -> bool {
        let id = top.0 as usize as u64;
        if let Some((_, is)) = self.handed.secrets.get(&id).filter(|s| s.0.elapsed() < Duration::from_secs(5)) {
            return *is;
        }
        // Letters come one after the other: it is not read for each of them.
        let read = |s: &Self| s.sweeps.get(&id).is_some_and(|s| s.fresh(Duration::from_secs(1)));
        if !read(self) && self.tree(id, usize::MAX).is_err() {
            return true;
        }
        let end = Instant::now() + Duration::from_millis(300);
        while self.more(id, Duration::from_millis(100)).is_ok_and(|left| left > 0) && Instant::now() < end {}
        let is = self.sweeps.get(&id).is_none_or(|s| s.left() > 0 || s.any(|n| n.secret));
        self.handed.secrets.insert(id, (Instant::now(), is));
        is
    }

    pub(super) fn would_take(&mut self, window: u64, node: Option<&str>, step: &Step) -> Result<Sent> {
        let top = hwnd(window);
        if !unsafe { IsWindow(Some(top)) }.as_bool() {
            return Err("that window is closed".into());
        }
        Ok(match step {
            Step::MoveBy { .. } => Sent::No,
            Step::Move { .. } | Step::Down { .. } | Step::Up { .. } | Step::Wheel { .. } => {
                let (x, y) = if let Step::Move { x, y } = step { (*x, *y) } else { self.handed.at };
                let w = self.handed.grip.unwrap_or_else(|| aim(top, x, y));
                if alone::is_menu(top) {
                    return Ok(Sent::Yes);
                }
                // On a frame or a title bar the system itself takes the mouse.
                match ask(w, WM_NCHITTEST, 0, pair(x, y)) {
                    Some(1 | -1) if kind(top) != Sent::No => kind(w),
                    _ => Sent::No,
                }
            }
            Step::Press { key } | Step::Let { key } => {
                let (w, takes) = self.keys_go(top, node)?;
                let letter = key.chars().count() == 1 && self.handed.joined.is_none();
                if key == "win" || letter && node.is_none() && self.unsafe_for_letters(top, w)? { Sent::No } else { takes }
            }
            Step::Text { .. } => {
                let (w, takes) = self.keys_go(top, node)?;
                if node.is_none() && self.unsafe_for_letters(top, w)? { Sent::No } else { takes }
            }
        })
    }

    /// Whether letters without a named field might land in a password.
    fn unsafe_for_letters(&mut self, top: HWND, w: HWND) -> Result<bool> {
        if class(w).to_lowercase().contains("edit") {
            // ES_PASSWORD
            return if unsafe { GetWindowLongW(w, GWL_STYLE) } & 0x20 != 0 { Err("the keyboard is in a password field, and only the person types there. Ask them to fill it in, then go on".into()) } else { Ok(false) };
        }
        if kind(w) == Sent::Yes || !self.has_secrets(top) {
            return Ok(false);
        }
        if alone::is() {
            // Nobody else may have taken the keyboard elsewhere meanwhile.
            return match self.has_keyboard().node {
                Some(n) if n.secret => Err(crate::hands::SECRET.into()),
                Some(_) => Ok(false),
                None => Err("there is a password field in this window, and it does not say whether the keyboard is in it: name the field that is meant".into()),
            };
        }
        Ok(true)
    }

    fn mask(&self) -> usize {
        let button = |b: Button| self.handed.buttons.contains(&b);
        let key = |vk: u16| self.handed.keys.iter().any(|k| general(k.1) == Some(vk));
        button(Button::Left) as usize | (button(Button::Right) as usize) << 1 | (key(0x10) as usize) << 2 | (key(0x11) as usize) << 3 | (button(Button::Middle) as usize) << 4
    }

    pub(super) fn hand(&mut self, window: u64, node: Option<&str>, steps: &[Step]) -> Result<()> {
        let top = hwnd(window);
        if alone::is() {
            alone::acts();
            if self.handed.keys.is_empty() && self.handed.buttons.is_empty() && steps.iter().any(|s| matches!(s, Step::Down { .. } | Step::Press { .. } | Step::Text { .. })) {
                self.enters(top);
            }
        }
        for step in steps {
            if let Some((w, msg, wp, lp)) = self.handed.late.take() {
                post(w, msg, wp, lp)?;
            }
            let (x, y) = self.handed.at;
            let from = (x, y);
            match step {
                Step::Move { x, y } => {
                    self.handed.at = (*x, *y);
                    if self.handed.dragged.is_none() && !self.handed.buttons.is_empty() {
                        self.handed.dragged = Some(from);
                        self.owe();
                    }
                    let w = self.handed.grip.unwrap_or_else(|| aim(top, *x, *y));
                    post(w, WM_MOUSEMOVE, self.mask(), inner(w, *x, *y))?;
                }
                Step::MoveBy { .. } => return Err("a turn of the view needs the real mouse".into()),
                Step::Down { .. } if alone::is_menu(top) => {
                    alone::chooses_at(top, x, y)?;
                }
                // It chose, and is gone with that.
                Step::Up { .. } if alone::is() && self.handed.buttons.is_empty() => {}
                Step::Down { button, count } => {
                    let w = aim(top, x, y);
                    self.handed.grip = Some(w);
                    self.handed.clicked = Some((w, x, y));
                    self.handed.buttons.push(*button);
                    let first = match button {
                        Button::Left => WM_LBUTTONDOWN,
                        Button::Right => WM_RBUTTONDOWN,
                        Button::Middle => WM_MBUTTONDOWN,
                    };
                    // The second press of a double click has a message of its own.
                    let press = (w, if *count == 2 { first + 2 } else { first }, self.mask(), inner(w, x, y));
                    if kind(w) == Sent::Yes {
                        self.handed.late = Some(press);
                    } else {
                        post(press.0, press.1, press.2, press.3)?;
                    }
                }
                Step::Up { button, .. } => {
                    self.handed.buttons.retain(|b| b != button);
                    let w = self.handed.grip.unwrap_or_else(|| aim(top, x, y));
                    if self.handed.buttons.is_empty() {
                        self.handed.grip = None;
                        if self.handed.dragged.take().is_some() {
                            self.owe();
                        }
                    }
                    let msg = match button {
                        Button::Left => WM_LBUTTONUP,
                        Button::Right => WM_RBUTTONUP,
                        Button::Middle => WM_MBUTTONUP,
                    };
                    post(w, msg, self.mask(), inner(w, x, y))?;
                }
                Step::Wheel { down, right } => {
                    let w = aim(top, x, y);
                    for (n, msg, sign) in [(*down, WM_MOUSEWHEEL, -1), (*right, WM_MOUSEHWHEEL, 1)] {
                        for _ in 0..n.unsigned_abs() {
                            let turn = (sign * n.signum() * 120) as i16 as u16 as usize;
                            post(w, msg, turn << 16 | self.mask(), pair(x, y))?;
                        }
                    }
                }
                Step::Text { text } => {
                    let (w, _) = self.keys_go(top, node)?;
                    letters(w, text)?;
                }
                Step::Press { key } => {
                    let (w, _) = self.keys_go(top, node)?;
                    let held = |vk: u16| self.handed.keys.iter().any(|k| general(k.1) == Some(vk));
                    if key == "a" && held(0x11) && !held(0x10) && !held(0x12) && class(w).to_lowercase().contains("edit") {
                        // Some of them know "select all" only as this.
                        post(w, EM_SETSEL, 0, -1)?;
                        continue;
                    }
                    if alone::is() && key == "v" && held(0x11) && !held(0x12) {
                        // It would take what the person copied. With Ctrl
                        // down the words would be commands.
                        for vk in self.handed.keys.iter().filter(|k| general(k.1).is_some()).map(|k| k.1).collect::<Vec<_>>() {
                            self.key_up(vk)?;
                        }
                        letters(w, &alone::copied())?;
                        continue;
                    }
                    self.key_down(w, key)?;
                }
                Step::Let { key } => {
                    if let Some((vk, _)) = self.code(key) {
                        self.key_up(vk)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// The code of a key in the layout in use, and what else it needs held.
    fn code(&self, key: &str) -> Option<(u16, bool)> {
        if let Some((vk, extended)) = virtual_key(key) {
            return Some((vk, extended));
        }
        let c = key.chars().next().filter(|c| key.chars().count() == 1 && c.len_utf16() == 1)?;
        let layout = unsafe { GetKeyboardLayout(GetWindowThreadProcessId(GetForegroundWindow(), None)) };
        let found = unsafe { VkKeyScanExW(c as u16, layout) };
        (found != -1 && (found >> 8 == 0 || self.handed.joined.is_some())).then_some((found as u16 & 0xff, false))
    }

    fn key_down(&mut self, w: HWND, key: &str) -> Result<()> {
        let Some((vk, extended)) = self.code(key) else {
            // A letter that needs Shift, or that no key writes.
            for unit in key.encode_utf16() {
                post(w, WM_CHAR, unit as usize, 1)?;
            }
            return Ok(());
        };
        if let Some(general) = general(vk) {
            self.pretend(w, vk, general, true)?;
        } else if self.handed.joined.as_ref().is_some_and(Joined::over) {
            // Without them it would be a letter.
            return Err(OVER.into());
        }
        self.handed.keys.push((w, vk, extended, key.to_string()));
        // Known before it is down.
        self.owe();
        let (msg, lp) = self.key_message(vk, extended, true);
        post(w, msg, general(vk).unwrap_or(vk) as usize, lp)
    }

    fn key_up(&mut self, vk: u16) -> Result<()> {
        let Some(i) = self.handed.keys.iter().position(|k| k.1 == vk) else { return Ok(()) };
        let (w, vk, extended) = (self.handed.keys[i].0, self.handed.keys[i].1, self.handed.keys[i].2);
        let (msg, lp) = self.key_message(vk, extended, false);
        let done = post(w, msg, general(vk).unwrap_or(vk) as usize, lp);
        self.handed.keys.remove(i);
        self.owe();
        if let Some(general) = general(vk) {
            // It looks at its keys only when it gets to the messages.
            std::thread::sleep(Duration::from_millis(30));
            self.pretend(w, vk, general, false)?;
        }
        done
    }

    fn key_message(&self, vk: u16, extended: bool, down: bool) -> (u32, isize) {
        let scan = unsafe { MapVirtualKeyExW(vk as u32, MAPVK_VK_TO_VSC, None) };
        let held = |v: u16| self.handed.keys.iter().any(|k| general(k.1) == Some(v));
        let alt = held(0x12) && !held(0x11);
        let lp = 1 | scan << 16 | (extended as u32) << 24 | (alt as u32) << 29 | if down { 0 } else { 3 << 30 };
        let msg = match (alt, down) {
            (false, true) => WM_KEYDOWN,
            (false, false) => WM_KEYUP,
            (true, true) => WM_SYSKEYDOWN,
            (true, false) => WM_SYSKEYUP,
        };
        (msg, lp as i32 as isize)
    }

    /// Have the thread of a window behind the front one see Shift, Ctrl or Alt
    /// as held. The person's own keys are those of another thread; where they
    /// are not, theirs would become other keys by it.
    fn pretend(&mut self, w: HWND, vk: u16, general: u16, down: bool) -> Result<()> {
        if self.handed.joined.is_none() {
            let (thread, top) = unsafe { (GetWindowThreadProcessId(w, None), GetAncestor(w, GA_ROOT)) };
            if down && with_theirs(thread) && top != front() {
                return Err(ONLY.into());
            }
            self.handed.joined = Some(Joined::to(w, !down)?);
        }
        let done = self.handed.joined.as_ref().is_some_and(|j| j.set(vk, general, down));
        if (!down || !done) && !self.handed.keys.iter().any(|k| self::general(k.1).is_some()) {
            self.handed.joined = None;
        }
        if down && !done { Err(OVER.into()) } else { Ok(()) }
    }

    /// What is held in one control: which, where the button went down, and
    /// the steps that did it. A click is over sooner than anybody could step
    /// in, so a button counts once it is moved.
    pub(super) fn owes(&self) -> (u64, (i32, i32), Vec<Step>) {
        let h = &self.handed;
        let mut all: Vec<Step> = h.keys.iter().map(|k| Step::Press { key: k.3.clone() }).collect();
        if h.dragged.is_some() {
            all.extend(h.buttons.iter().map(|b| Step::Down { button: *b, count: 1 }));
        }
        let w = h.grip.filter(|_| h.dragged.is_some()).or(h.keys.first().map(|k| k.0));
        (w.map_or(0, |w| w.0 as usize as u64), h.dragged.unwrap_or_default(), all)
    }

    /// Take over what another Meccha was holding, so as to let go of it.
    pub(super) fn takes_over(&mut self, w: HWND, at: (i32, i32), steps: &[Step]) {
        self.handed.at = at;
        for s in steps {
            match s {
                Step::Let { key } => {
                    if let Some((vk, extended)) = self.code(key) {
                        self.handed.keys.push((w, vk, extended, key.clone()));
                    }
                }
                Step::Up { button, .. } => {
                    self.handed.grip = Some(w);
                    self.handed.buttons.push(*button);
                }
                _ => {}
            }
        }
    }

    /// Let go of all that is held in the window worked in.
    pub(super) fn let_go(&mut self) {
        if let Some((w, msg, wp, lp)) = self.handed.late.take() {
            let _ = post(w, msg, wp, lp);
        }
        for (_, vk, ..) in self.handed.keys.clone().into_iter().rev() {
            let _ = self.key_up(vk);
        }
        self.handed.keys.clear();
        if let Some(w) = self.handed.grip.take() {
            let (x, y) = self.handed.at;
            for b in std::mem::take(&mut self.handed.buttons) {
                let msg = match b {
                    Button::Left => WM_LBUTTONUP,
                    Button::Right => WM_RBUTTONUP,
                    Button::Middle => WM_MBUTTONUP,
                };
                let _ = post(w, msg, 0, inner(w, x, y));
            }
        }
        if self.handed.dragged.take().is_some() {
            self.owe();
        }
        self.handed.joined = None;
    }

    // ── What a control does that UI Automation leaves half done ─────────

    /// The old list this entry is in, and whether it hangs from a combo box.
    fn list_of(&self, el: &IUIAutomationElement) -> Option<HWND> {
        unsafe {
            let up = self.uia.ControlViewWalker().ok()?;
            let mut at = el.clone();
            for _ in 0..4 {
                at = up.GetParentElement(&at).ok()?;
                let w = at.CurrentNativeWindowHandle().unwrap_or_default();
                if !w.is_invalid() {
                    let class = class(w).to_lowercase();
                    return (class.contains("listbox") || class.contains("lbox") || class.contains("combobox")).then_some(w);
                }
            }
            None
        }
    }

    /// The system's old lists take a choice without telling their program:
    /// it is told here, as a click would have done.
    pub(super) fn chosen(&self, el: &IUIAutomationElement) {
        let Some(list) = self.list_of(el) else { return };
        let class = class(list).to_lowercase();
        if class.contains("listbox") {
            tell_parent(list, LBN_SELCHANGE);
        }
    }

    /// Choose an entry of an old combo box by its words, without opening it.
    pub(super) fn choose(&self, el: &IUIAutomationElement, text: &str) -> bool {
        let Some(w) = unsafe { el.CurrentNativeWindowHandle() }.ok().filter(|w| !w.is_invalid() && class(*w).to_lowercase().contains("combobox")) else { return false };
        let words: Vec<u16> = text.encode_utf16().chain([0]).collect();
        let Some(at) = ask(w, CB_FINDSTRINGEXACT, usize::MAX, words.as_ptr() as isize).filter(|i| *i as i32 >= 0) else { return false };
        if ask(w, CB_SETCURSEL, at as usize, 0).is_none_or(|i| i as i32 != at as i32) {
            return false;
        }
        tell_parent(w, CBN_SELCHANGE);
        true
    }

    /// Choose the entry of this name that a list knows of itself. What it shows
    /// in a window of its own may be a mere picture of it (WPF).
    pub(super) fn pick(&self, el: &IUIAutomationElement, text: &str) -> bool {
        unsafe {
            if el.CurrentControlType().ok() != Some(UIA_ComboBoxControlTypeId) {
                return false;
            }
            let Ok(all) = self.uia.CreateTrueCondition().and_then(|any| el.FindAll(TreeScope_Descendants, &any)) else { return false };
            (0..all.Length().unwrap_or(0)).filter_map(|i| all.GetElement(i).ok()).filter(|e| e.CurrentName().is_ok_and(|n| n.to_string().trim() == text.trim())).any(|e| e.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId).is_ok_and(|p| p.Select().is_ok()))
        }
    }

    /// Put words in place of the marked ones, through the field's own value.
    pub(super) fn write_over(&self, el: &IUIAutomationElement, words: &str) -> Option<windows::core::Result<()>> {
        unsafe {
            let p = el.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId).ok()?;
            let value = el.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId).ok()?;
            let marked = p.GetSelection().ok()?.GetElement(0).ok()?;
            if marked.GetText(-1).ok()?.is_empty() {
                return None;
            }
            // What stands before it and after it stays.
            let (before, after) = (p.DocumentRange().ok()?, p.DocumentRange().ok()?);
            before.MoveEndpointByRange(TextPatternRangeEndpoint_End, &marked, TextPatternRangeEndpoint_Start).ok()?;
            after.MoveEndpointByRange(TextPatternRangeEndpoint_Start, &marked, TextPatternRangeEndpoint_End).ok()?;
            let whole = format!("{}{words}{}", before.GetText(-1).ok()?, after.GetText(-1).ok()?);
            Some(value.SetValue(&BSTR::from(whole.as_str())))
        }
    }

    /// Scroll the nearest thing around a control that scrolls.
    pub(super) fn scroll(&self, el: &IUIAutomationElement, down: i32, right: i32) -> bool {
        unsafe {
            let Ok(up) = self.uia.ControlViewWalker() else { return false };
            let mut at = el.clone();
            for _ in 0..30 {
                if let Ok(p) = at.GetCurrentPatternAs::<IUIAutomationScrollPattern>(UIA_ScrollPatternId) {
                    let can = |v: windows::core::Result<BOOL>| v.is_ok_and(|b| b.as_bool());
                    if down != 0 && can(p.CurrentVerticallyScrollable()) || right != 0 && can(p.CurrentHorizontallyScrollable()) {
                        let by = |n: i32| match n.signum() {
                            1 => ScrollAmount_SmallIncrement,
                            -1 => ScrollAmount_SmallDecrement,
                            _ => ScrollAmount_NoAmount,
                        };
                        // To the very end, or three lines a notch.
                        if down.abs() >= 200 || right.abs() >= 200 {
                            let end = |n: i32| if n > 0 { 100.0 } else if n < 0 { 0.0 } else { -1.0 };
                            return p.SetScrollPercent(end(right), end(down)).is_ok();
                        }
                        return (0..3 * down.abs().max(right.abs())).all(|_| p.Scroll(by(right), by(down)).is_ok());
                    }
                }
                match up.GetParentElement(&at) {
                    Ok(p) => at = p,
                    Err(_) => return false,
                }
            }
        }
        false
    }
}

/// Press a button of a dialog that is not in front: by itself it takes a press
/// only in the active one. Its dialog is told, as the press would have done.
pub(super) fn pushed(el: &IUIAutomationElement) -> bool {
    unsafe {
        let Some(w) = el.CurrentNativeWindowHandle().ok().filter(|w| !w.is_invalid() && class(*w) == "Button") else { return false };
        let style = GetWindowLongW(w, GWL_STYLE);
        let Ok(parent) = GetParent(w) else { return false };
        // Push buttons of every look; ticks and choices are no such thing.
        if !matches!(style & 0xf, 0 | 1 | 0xb..=0xf) || WINDOW_STYLE(style as u32).contains(WS_DISABLED) || class(parent) != "#32770" || GetAncestor(w, GA_ROOT) == GetForegroundWindow() {
            return false;
        }
        post(parent, WM_COMMAND, GetDlgCtrlID(w) as u16 as usize, w.0 as isize).is_ok()
    }
}

fn tell_parent(w: HWND, what: u32) {
    unsafe {
        if let Ok(parent) = GetParent(w) {
            ask(parent, WM_COMMAND, (GetDlgCtrlID(w) as u16 as usize) | (what as usize) << 16, w.0 as isize);
        }
    }
}
