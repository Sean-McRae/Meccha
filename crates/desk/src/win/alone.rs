//! On a screen of the agent's own ([`crate::own`]): a desktop of Windows
//! that is never shown. Windows are there, draw themselves and take messages
//! as ever; what belongs to the person is not. No real mouse or keyboard
//! reaches it, no window is "in front", and nothing puts the windows
//! together to one picture: that is done here.
//!
//! The clipboard is the one thing it shares with the person's desktop. What
//! a program here copies is taken over into a clipboard of the agent's own,
//! and what the person had is put back.

use super::joined::{active, Joined};
use super::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};
use windows::Win32::Graphics::Gdi::{PatBlt, WHITENESS};
use windows::Win32::System::DataExchange::{EnumClipboardFormats, GetClipboardOwner, GetClipboardSequenceNumber};

static IS: AtomicBool = AtomicBool::new(false);
static FRONT: AtomicUsize = AtomicUsize::new(0);

/// This process works on a screen of its own, from now on.
pub(crate) fn begin() {
    if !IS.swap(true, Ordering::Relaxed) {
        std::thread::spawn(watch);
    }
}

pub(super) fn is() -> bool {
    IS.load(Ordering::Relaxed)
}

fn shows(w: HWND) -> bool {
    unsafe { IsWindowVisible(w).as_bool() && !IsIconic(w).as_bool() }
}

/// A menu, a list, a hint: it belongs to another window, and that one keeps
/// the keyboard.
fn hangs(w: HWND) -> bool {
    let style = WINDOW_STYLE(unsafe { GetWindowLongW(w, GWL_STYLE) } as u32);
    let more = WINDOW_EX_STYLE(unsafe { GetWindowLongW(w, GWL_EXSTYLE) } as u32);
    let owned = unsafe { GetWindow(w, GW_OWNER) }.is_ok_and(|o| !o.is_invalid());
    more.contains(WS_EX_NOACTIVATE) || matches!(class(w).as_str(), "#32768" | "ComboLBox" | "tooltips_class32" | "IME" | "MSCTFIME UI" | "SysShadow") || !style.contains(WS_CAPTION) && (owned || more.contains(WS_EX_TOOLWINDOW))
}

/// The one that came up last, or its dialog.
pub(super) fn front() -> HWND {
    let w = HWND(FRONT.load(Ordering::Relaxed) as *mut c_void);
    let over = unsafe { GetLastActivePopup(w) };
    if shows(over) {
        return over;
    }
    if shows(w) {
        return w;
    }
    every().into_iter().find(|w| shows(*w) && !hangs(*w)).unwrap_or_default()
}

/// All windows, the topmost first.
fn every() -> Vec<HWND> {
    unsafe extern "system" fn each(w: HWND, out: LPARAM) -> BOOL {
        unsafe { &mut *(out.0 as *mut Vec<HWND>) }.push(w);
        BOOL(1)
    }
    let mut all: Vec<HWND> = Vec::new();
    let _ = unsafe { EnumWindows(Some(each), LPARAM(&mut all as *mut _ as isize)) };
    all
}

fn comes_up(w: HWND) {
    FRONT.store(w.0 as usize, Ordering::Relaxed);
    let _ = unsafe { SetWindowPos(w, Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS) };
}

impl Windows {
    /// A new window comes up over the others, as on every desktop.
    pub(super) fn new_ones(&mut self, all: &[HWND]) {
        let fresh: Vec<HWND> = all.iter().copied().filter(|w| shows(*w) && !hangs(*w) && !self.met.contains(&(w.0 as usize))).collect();
        self.met.retain(|m| all.iter().any(|w| w.0 as usize == *m));
        for w in fresh.into_iter().rev() {
            self.met.insert(w.0 as usize);
            comes_up(w);
        }
    }

    /// Up, and the one its program works in: that is what a click there would
    /// have done first.
    pub(super) fn enters(&mut self, w: HWND) {
        if hangs(w) || !shows(w) {
            return;
        }
        if front() != w {
            comes_up(w);
        }
        let thread = unsafe { GetWindowThreadProcessId(w, None) };
        if active(thread) == w || unsafe { IsHungAppWindow(w) }.as_bool() {
            return;
        }
        Joined::activates(w, thread);
    }

    /// What has the keyboard there: the system tells it only of the desktop
    /// that is shown.
    pub(super) fn has_keyboard(&mut self) -> Focus {
        let window = front().0 as usize as u64;
        let node = if window == 0 { None } else { crate::sweep::focused(self, window) };
        Focus { window, secret: false, node }
    }

}

/// What the windows show of a part of this screen.
pub(super) fn picture(area: Rect) -> Result<Picture> {
    let whole = |w: HWND| {
        let mut r = RECT::default();
        let _ = unsafe { GetWindowRect(w, &mut r) };
        rect(r)
    };
    let mut over = Vec::new();
    for w in every() {
        let more = WINDOW_EX_STYLE(unsafe { GetWindowLongW(w, GWL_EXSTYLE) } as u32);
        if !shows(w) || more.contains(WS_EX_TRANSPARENT) && more.contains(WS_EX_LAYERED) || matches!(class(w).as_str(), "IME" | "MSCTFIME UI" | "SysShadow") {
            continue;
        }
        let inner = Windows::frame(w);
        let part = inner.meet(&area);
        if part.empty() {
            continue;
        }
        over.push((w, whole(w), inner));
        // Nothing under it shows.
        if part == area && !more.contains(WS_EX_LAYERED) {
            break;
        }
    }
    unsafe {
        let screen = GetDC(None);
        let made = (|| {
            let sheet = Canvas::new(screen, area.w, area.h)?;
            // Where no window is.
            std::ptr::write_bytes(sheet.bits as *mut u8, 0x38, area.w as usize * area.h as usize * 4);
            for (w, outer, inner) in over.iter().rev() {
                let (x, y) = (inner.x - area.x, inner.y - area.y);
                // One that hangs would hold us too: its place stays white.
                let drawn = if IsHungAppWindow(*w).as_bool() { None } else { Canvas::new(screen, outer.w, outer.h).ok().filter(|c| PrintWindow(*w, c.dc, PW_RENDERFULLCONTENT).as_bool()) };
                if let Some(c) = drawn {
                    let _ = BitBlt(sheet.dc, x, y, inner.w, inner.h, Some(c.dc), inner.x - outer.x, inner.y - outer.y, SRCCOPY);
                } else {
                    let _ = PatBlt(sheet.dc, x, y, inner.w, inner.h, WHITENESS);
                }
            }
            Ok(sheet.picture())
        })();
        ReleaseDC(None, screen);
        made
    }
}

// ── A menu that is open: its program looks at the real mouse, but the menu
//    itself can be told which entry ─────────────────────────────────────

const MENU_OF: u32 = 0x1e1;
const MENU_MARK: u32 = 0x1e5;
const MENU_DOWN: u32 = 0x1ed;
const MENU_UP: u32 = 0x1ef;

pub(super) fn is_menu(w: HWND) -> bool {
    is() && class(w) == "#32768"
}

/// What the window of an open menu shows.
pub(super) fn shown_in(w: HWND) -> Option<HMENU> {
    let mut menu = 0usize;
    let _ = unsafe { SendMessageTimeoutW(w, MENU_OF, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG, 400, Some(&mut menu)) };
    (menu != 0).then_some(HMENU(menu as *mut c_void))
}

/// Choose an entry of an open menu, by its number in it.
pub(super) fn chooses(w: HWND, menu: HMENU, at: i32) -> Result<()> {
    let state = if at < 0 { u32::MAX } else { unsafe { GetMenuState(menu, at as u32, MF_BYPOSITION) } };
    // A line between two entries is none.
    if state == u32::MAX || state & 0x10 == 0 && state & 0x800 != 0 {
        return Err("there is no entry of the menu at that place".into());
    }
    if state & 3 != 0 {
        return Err("that menu entry is disabled just now: nothing was done".into());
    }
    for msg in [MENU_MARK, MENU_DOWN, MENU_UP] {
        unsafe { PostMessageW(Some(w), msg, WPARAM(at as usize), LPARAM(0)) }.map_err(bad("the menu does not let the choice through"))?;
    }
    Ok(())
}

pub(super) fn chooses_at(w: HWND, x: i32, y: i32) -> Result<()> {
    let menu = shown_in(w).ok_or("that menu is closed")?;
    chooses(w, menu, unsafe { MenuItemFromPoint(None, menu, POINT { x, y }) })
}

// ── The clipboard ───────────────────────────────────────────────────────

/// `text`: what the agent has. `theirs`: what the person has, in all its
/// kinds, as it was when it had this number.
struct Kept {
    text: String,
    theirs: Vec<(u32, Vec<u8>)>,
    number: u32,
    acted: Option<Instant>,
    /// The number it has by now, and since when.
    seen: Option<(u32, Instant)>,
}

/// So long it may still be changing hands: another agent puts back at once
/// what it found.
const SETTLES: Duration = Duration::from_millis(30);
/// For a moment after a program has copied, nothing may be found in it.
const FILLS: Duration = Duration::from_millis(100);

static BOARD: Mutex<Kept> = Mutex::new(Kept { text: String::new(), theirs: Vec::new(), number: 0, acted: None, seen: None });

fn board() -> MutexGuard<'static, Kept> {
    BOARD.lock().unwrap_or_else(|p| p.into_inner())
}

pub(super) fn copied() -> String {
    board().text.clone()
}

pub(super) fn copy(text: &str) {
    board().text = text.replace("\r\n", "\n");
}

/// Something is done here now, and it may copy: what the person has is
/// known before.
pub(super) fn acts() {
    let began = Instant::now();
    while !board().is_known() && began.elapsed() < Duration::from_millis(200) {
        std::thread::sleep(Duration::from_millis(4));
    }
    board().acted = Some(Instant::now());
}

fn watch() {
    loop {
        let mut b = board();
        let busy = b.acted.is_some_and(|a| a.elapsed() < Duration::from_secs(3));
        if busy {
            b.is_known();
        }
        drop(b);
        std::thread::sleep(Duration::from_millis(if busy { 4 } else { 50 }));
    }
}

/// Everything that is on the open clipboard, but for what only its maker can
/// draw or hand out.
fn all_kinds() -> Vec<(u32, Vec<u8>)> {
    let mut out = Vec::new();
    let mut kind = 0;
    unsafe {
        let live = ["DataObject", "Ole Private Data"].map(|n| RegisterClipboardFormatW(&HSTRING::from(n)));
        loop {
            kind = EnumClipboardFormats(kind);
            if kind == 0 {
                return out;
            }
            if matches!(kind, 2 | 3 | 9 | 14 | 0x80..=0x8e | 0x300..=0x3ff) || live.contains(&kind) {
                continue;
            }
            let Ok(h) = GetClipboardData(kind) else { continue };
            let h = HGLOBAL(h.0);
            let (p, n) = (GlobalLock(h) as *const u8, GlobalSize(h));
            if !p.is_null() && n > 0 {
                out.push((kind, std::slice::from_raw_parts(p, n).to_vec()));
            }
            let _ = GlobalUnlock(h);
        }
    }
}

impl Kept {
    /// Whether what is on the clipboard is known. What a program here put
    /// there is taken from it.
    fn is_known(&mut self) -> bool {
        let number = unsafe { GetClipboardSequenceNumber() };
        if number == self.number {
            return true;
        }
        let since = self.seen.filter(|s| s.0 == number).map_or_else(Instant::now, |s| s.1);
        self.seen = Some((number, since));
        let ours = || unsafe { GetClipboardOwner() }.map(pid).is_ok_and(|p| p != 0 && crate::own::runs(p));
        if !ours() && since.elapsed() < SETTLES {
            return false;
        }
        // One that is still being filled is looked at the next time.
        let Ok(open) = Board::open() else { return false };
        let (all, ours) = (all_kinds(), ours());
        if number != unsafe { GetClipboardSequenceNumber() } || all.is_empty() && since.elapsed() < FILLS {
            return false;
        }
        if !ours {
            (self.theirs, self.number) = (all, number);
            return true;
        }
        let text = all.iter().find(|k| k.0 == 13).map(|(_, b)| wide(&b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>()));
        self.text = text.unwrap_or_default().replace("\r\n", "\n");
        unsafe {
            if EmptyClipboard().is_ok() {
                for (kind, bytes) in &self.theirs {
                    let Ok(h) = GlobalAlloc(GMEM_MOVEABLE, bytes.len()) else { continue };
                    let p = GlobalLock(h) as *mut u8;
                    if !p.is_null() {
                        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
                        let _ = GlobalUnlock(h);
                        let _ = SetClipboardData(*kind, Some(HANDLE(h.0)));
                    }
                }
            }
            drop(open);
            self.number = GetClipboardSequenceNumber();
        }
        true
    }
}
