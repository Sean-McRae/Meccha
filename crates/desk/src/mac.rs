//! macOS, by its own interfaces: CoreGraphics for pictures, mouse and
//! keyboard, the Accessibility API for windows and what is in them.
//!
//! macOS lets a program do this only when the person has allowed it, once
//! for controls and input, once for pictures; what is missing is said with
//! the place where it is turned on.

use crate::{run_in, run_out, Act, Button, Can, Desk, Focus, Node, Person, Picture, Pointer, Rect, Result, Screen, Sent, Step, Tree, Window, WindowDo};
use std::collections::HashMap;
use std::ffi::{c_char, c_void, CString};
use std::process::Command;
use std::time::{Duration, Instant};

type Ptr = *const c_void;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct Point {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct Place {
    at: Point,
    /// Width and height.
    size: Point,
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFBooleanTrue: Ptr;
    static kCFBooleanFalse: Ptr;
    static kCFTypeArrayCallBacks: c_void;
    fn CFRelease(p: Ptr);
    fn CFRetain(p: Ptr) -> Ptr;
    fn CFEqual(a: Ptr, b: Ptr) -> u8;
    fn CFHash(p: Ptr) -> usize;
    fn CFGetTypeID(p: Ptr) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFNumberGetTypeID() -> usize;
    fn CFBooleanGetTypeID() -> usize;
    fn CFArrayGetTypeID() -> usize;
    fn CFBooleanGetValue(p: Ptr) -> u8;
    fn CFNumberGetValue(p: Ptr, kind: isize, out: *mut c_void) -> u8;
    fn CFNumberCreate(a: Ptr, kind: isize, v: Ptr) -> Ptr;
    fn CFStringCreateWithBytes(a: Ptr, b: *const u8, n: isize, encoding: u32, external: u8) -> Ptr;
    fn CFStringGetLength(p: Ptr) -> isize;
    fn CFStringGetCString(p: Ptr, b: *mut c_char, n: isize, encoding: u32) -> u8;
    fn CFArrayGetCount(p: Ptr) -> isize;
    fn CFArrayGetValueAtIndex(p: Ptr, i: isize) -> Ptr;
    fn CFArrayCreate(a: Ptr, v: *const Ptr, n: isize, calls: Ptr) -> Ptr;
    fn CFDictionaryGetValue(d: Ptr, k: Ptr) -> Ptr;
    fn CFDataGetBytePtr(p: Ptr) -> *const u8;
    fn CFDataGetLength(p: Ptr) -> isize;
}

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn CGGetActiveDisplayList(most: u32, out: *mut u32, n: *mut u32) -> i32;
    fn CGMainDisplayID() -> u32;
    fn CGDisplayBounds(id: u32) -> Place;
    fn CGDisplayCopyDisplayMode(id: u32) -> Ptr;
    fn CGDisplayModeGetPixelWidth(m: Ptr) -> usize;
    fn CGEventCreate(source: Ptr) -> Ptr;
    fn CGEventGetLocation(e: Ptr) -> Point;
    fn CGEventCreateMouseEvent(source: Ptr, kind: u32, at: Point, button: u32) -> Ptr;
    fn CGEventCreateScrollWheelEvent2(source: Ptr, units: u32, n: u32, a: i32, b: i32, c: i32) -> Ptr;
    fn CGEventCreateKeyboardEvent(source: Ptr, key: u16, down: bool) -> Ptr;
    fn CGEventKeyboardSetUnicodeString(e: Ptr, n: usize, s: *const u16);
    fn CGEventKeyboardGetUnicodeString(e: Ptr, most: usize, n: *mut usize, s: *mut u16);
    fn CGEventSetIntegerValueField(e: Ptr, field: u32, v: i64);
    fn CGEventSetFlags(e: Ptr, flags: u64);
    fn CGEventPost(tap: u32, e: Ptr);
    fn CGEventPostToPid(pid: i32, e: Ptr);
    fn CGEventSourceSecondsSinceLastEventType(state: i32, kind: u32) -> f64;
    fn CGEventSourceKeyState(state: i32, key: u16) -> bool;
    fn CGWindowListCopyWindowInfo(option: u32, of: u32) -> Ptr;
    fn CGRectMakeWithDictionaryRepresentation(d: Ptr, r: *mut Place) -> bool;
    fn CGImageGetWidth(i: Ptr) -> usize;
    fn CGImageGetHeight(i: Ptr) -> usize;
    fn CGImageGetBytesPerRow(i: Ptr) -> usize;
    fn CGImageGetBitsPerPixel(i: Ptr) -> usize;
    fn CGImageGetDataProvider(i: Ptr) -> Ptr;
    fn CGDataProviderCopyData(p: Ptr) -> Ptr;
    fn CGSessionCopyCurrentDictionary() -> Ptr;
    fn AXIsProcessTrusted() -> u8;
    fn AXUIElementCreateSystemWide() -> Ptr;
    fn AXUIElementCreateApplication(pid: i32) -> Ptr;
    fn AXUIElementCopyAttributeValue(e: Ptr, name: Ptr, out: *mut Ptr) -> i32;
    fn AXUIElementCopyMultipleAttributeValues(e: Ptr, names: Ptr, options: u32, out: *mut Ptr) -> i32;
    fn AXUIElementSetAttributeValue(e: Ptr, name: Ptr, v: Ptr) -> i32;
    fn AXUIElementPerformAction(e: Ptr, name: Ptr) -> i32;
    fn AXUIElementGetPid(e: Ptr, pid: *mut i32) -> i32;
    fn AXUIElementSetMessagingTimeout(e: Ptr, seconds: f32) -> i32;
    fn AXValueGetTypeID() -> usize;
    fn AXValueGetValue(v: Ptr, kind: u32, out: *mut c_void) -> u8;
    fn AXValueCreate(kind: u32, v: Ptr) -> Ptr;
}

#[link(name = "Carbon", kind = "framework")]
extern "C" {
    fn IsSecureEventInputEnabled() -> u8;
}

const UTF8: u32 = 0x0800_0100;
const DOUBLE: isize = 13;
/// The program did not answer in time: it is showing a menu or a dialog that
/// the action itself opened.
const BUSY: i32 = -25_204;

/// Something of CoreFoundation's, counted.
struct Cf(Ptr);

impl Drop for Cf {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) }
    }
}

impl Clone for Cf {
    fn clone(&self) -> Cf {
        Cf(unsafe { CFRetain(self.0) })
    }
}

impl Cf {
    /// What a function gave us to keep.
    fn own(p: Ptr) -> Option<Cf> {
        (!p.is_null()).then_some(Cf(p))
    }

    /// What belongs to somebody else.
    fn share(p: Ptr) -> Option<Cf> {
        (!p.is_null()).then(|| Cf(unsafe { CFRetain(p) }))
    }

    fn string(s: &str) -> Cf {
        Cf(unsafe { CFStringCreateWithBytes(std::ptr::null(), s.as_ptr(), s.len() as isize, UTF8, 0) })
    }

    fn number(n: f64) -> Cf {
        Cf(unsafe { CFNumberCreate(std::ptr::null(), DOUBLE, &n as *const f64 as Ptr) })
    }

    fn array(all: &[Cf]) -> Cf {
        let p: Vec<Ptr> = all.iter().map(|c| c.0).collect();
        Cf(unsafe { CFArrayCreate(std::ptr::null(), p.as_ptr(), p.len() as isize, &raw const kCFTypeArrayCallBacks) })
    }

    fn is(&self, kind: unsafe extern "C" fn() -> usize) -> bool {
        unsafe { CFGetTypeID(self.0) == kind() }
    }

    fn text(&self) -> Option<String> {
        if !self.is(CFStringGetTypeID) {
            return None;
        }
        unsafe {
            let n = CFStringGetLength(self.0) * 4 + 1;
            let mut buf = vec![0u8; n as usize];
            if CFStringGetCString(self.0, buf.as_mut_ptr() as *mut c_char, n, UTF8) == 0 {
                return None;
            }
            buf.truncate(buf.iter().position(|b| *b == 0).unwrap_or(0));
            Some(String::from_utf8_lossy(&buf).into_owned())
        }
    }

    fn real(&self) -> Option<f64> {
        if self.is(CFBooleanGetTypeID) {
            return Some(unsafe { CFBooleanGetValue(self.0) } as f64);
        }
        let mut n = 0f64;
        (self.is(CFNumberGetTypeID) && unsafe { CFNumberGetValue(self.0, DOUBLE, &mut n as *mut f64 as *mut c_void) } != 0).then_some(n)
    }

    fn yes(&self) -> bool {
        self.real().is_some_and(|n| n != 0.0)
    }

    fn list(&self) -> Vec<Cf> {
        if !self.is(CFArrayGetTypeID) {
            return Vec::new();
        }
        unsafe { (0..CFArrayGetCount(self.0)).filter_map(|i| Cf::share(CFArrayGetValueAtIndex(self.0, i))).collect() }
    }

    /// Of a dictionary.
    fn at(&self, key: &str) -> Option<Cf> {
        let k = Cf::string(key);
        Cf::share(unsafe { CFDictionaryGetValue(self.0, k.0) })
    }

    fn point(&self, kind: u32) -> Option<Point> {
        let mut p = Point::default();
        (self.is(AXValueGetTypeID) && unsafe { AXValueGetValue(self.0, kind, &mut p as *mut Point as *mut c_void) } != 0).then_some(p)
    }
}

fn symbol(name: &str) -> Option<*mut c_void> {
    let name = CString::new(name).ok()?;
    let p = unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) };
    (!p.is_null()).then_some(p)
}

fn attribute(e: &Cf, name: &str) -> Option<Cf> {
    let mut out = std::ptr::null();
    let k = Cf::string(name);
    (unsafe { AXUIElementCopyAttributeValue(e.0, k.0, &mut out) } == 0).then(|| Cf::own(out)).flatten()
}

fn put(e: &Cf, name: &str, v: &Cf) -> i32 {
    let k = Cf::string(name);
    unsafe { AXUIElementSetAttributeValue(e.0, k.0, v.0) }
}

fn truth(b: bool) -> Cf {
    Cf(unsafe { CFRetain(if b { kCFBooleanTrue } else { kCFBooleanFalse }) })
}

fn perform(e: &Cf, name: &str) -> i32 {
    let k = Cf::string(name);
    unsafe { AXUIElementPerformAction(e.0, k.0) }
}

fn app(pid: u32) -> Option<Cf> {
    Cf::own(unsafe { AXUIElementCreateApplication(pid as i32) })
}

/// The window's number that CoreGraphics knows it by.
fn number_of(e: &Cf) -> Option<u64> {
    let f = symbol("_AXUIElementGetWindow")?;
    let f: unsafe extern "C" fn(Ptr, *mut u32) -> i32 = unsafe { std::mem::transmute(f) };
    let mut id = 0;
    (unsafe { f(e.0, &mut id) } == 0 && id != 0).then_some(id as u64)
}

fn rect(at: Point, size: Point) -> Rect {
    Rect::new(at.x.round() as i32, at.y.round() as i32, size.x.round() as i32, size.y.round() as i32)
}

const ASKED: &[&str] = &[
    "AXRole", "AXSubrole", "AXTitle", "AXDescription", "AXValue", "AXHelp", "AXIdentifier", "AXEnabled", "AXFocused", "AXSelected", "AXExpanded", "AXPosition", "AXSize", "AXChildren", "AXPlaceholderValue", "AXTitleUIElement",
    "AXMinValue", "AXMaxValue", "AXVisibleRows",
];

fn role(role: &str, sub: &str) -> &'static str {
    match (role, sub) {
        (_, "AXSecureTextField") => "password box",
        (_, "AXSwitch") => "switch",
        (_, "AXToggle") => "toggle button",
        (_, "AXTabButton") => "tab",
        (_, "AXOutlineRow") => "tree item",
        ("AXButton" | "AXDisclosureTriangle", _) => "button",
        ("AXMenuButton", _) => "button",
        ("AXCheckBox", _) => "checkbox",
        ("AXRadioButton", _) => "radio button",
        ("AXPopUpButton" | "AXComboBox", _) => "combo box",
        ("AXTextField" | "AXSearchField", _) => "text box",
        ("AXTextArea", _) => "document",
        ("AXLink", _) => "link",
        ("AXImage", _) => "image",
        ("AXStaticText", _) => "text",
        ("AXHeading", _) => "heading",
        ("AXList", _) => "list",
        ("AXTable" | "AXGrid", _) => "table",
        ("AXOutline" | "AXBrowser", _) => "tree",
        ("AXRow", _) => "row",
        ("AXCell", _) => "pane",
        ("AXMenuBar", _) => "menu bar",
        ("AXMenu", _) => "menu",
        ("AXMenuItem" | "AXMenuBarItem", _) => "menu item",
        ("AXSlider", _) => "slider",
        ("AXIncrementor" | "AXStepper", _) => "spinner",
        ("AXTabGroup", _) => "tab list",
        ("AXToolbar", _) => "tool bar",
        ("AXProgressIndicator" | "AXLevelIndicator" | "AXBusyIndicator", _) => "progress bar",
        ("AXScrollBar", _) => "scroll bar",
        ("AXSplitter", _) => "separator",
        ("AXWindow", "AXDialog" | "AXSystemDialog") | ("AXSheet", _) => "dialog",
        ("AXWindow" | "AXDrawer" | "AXPopover", _) => "window",
        ("AXRadioGroup", _) => "group",
        ("AXWebArea", _) => "window",
        _ => "pane",
    }
}

pub struct Mac {
    names: Cf,
    /// Every control handed out, by what tells it apart.
    els: HashMap<usize, Vec<(Cf, u64)>>,
    by_id: HashMap<u64, Cf>,
    next: u64,
    /// Windows that are minimised, and when that was last looked at.
    hidden: (Option<Instant>, Vec<Window>),
    down: Vec<(Button, u8)>,
    held: Vec<String>,
    at: Point,
    /// What is posted goes to this program and window alone.
    to: Option<(u32, u64)>,
    /// Where a pointer of its own was left, there.
    beside: Point,
    own: Vec<u32>,
}

/// Where the key of a sign is on a keyboard with Latin letters.
fn code(key: &str) -> Option<u16> {
    Some(match key {
        "a" => 0,
        "s" => 1,
        "d" => 2,
        "f" => 3,
        "h" => 4,
        "g" => 5,
        "z" => 6,
        "x" => 7,
        "c" => 8,
        "v" => 9,
        "b" => 11,
        "q" => 12,
        "w" => 13,
        "e" => 14,
        "r" => 15,
        "y" => 16,
        "t" => 17,
        "1" => 18,
        "2" => 19,
        "3" => 20,
        "4" => 21,
        "6" => 22,
        "5" => 23,
        "=" => 24,
        "9" => 25,
        "7" => 26,
        "-" => 27,
        "8" => 28,
        "0" => 29,
        "]" => 30,
        "o" => 31,
        "u" => 32,
        "[" => 33,
        "i" => 34,
        "p" => 35,
        "enter" => 36,
        "l" => 37,
        "j" => 38,
        "'" => 39,
        "k" => 40,
        ";" => 41,
        "\\" => 42,
        "," => 43,
        "/" => 44,
        "n" => 45,
        "m" => 46,
        "." => 47,
        "tab" => 48,
        "space" => 49,
        "`" => 50,
        "backspace" => 51,
        "esc" => 53,
        "win" => 55,
        "shift" => 56,
        "capslock" => 57,
        "alt" => 58,
        "ctrl" => 59,
        "rightshift" => 60,
        "altgr" => 61,
        "rightctrl" => 62,
        "volumeup" => 72,
        "volumedown" => 73,
        "mute" => 74,
        "num0" => 82,
        "num1" => 83,
        "num2" => 84,
        "num3" => 85,
        "num4" => 86,
        "num5" => 87,
        "num6" => 88,
        "num7" => 89,
        "num8" => 91,
        "num9" => 92,
        "f5" => 96,
        "f6" => 97,
        "f7" => 98,
        "f3" => 99,
        "f8" => 100,
        "f9" => 101,
        "f11" => 103,
        "f13" => 105,
        "f14" => 107,
        "f10" => 109,
        "f12" => 111,
        "f15" => 113,
        "insert" => 114,
        "home" => 115,
        "pageup" => 116,
        "delete" => 117,
        "f4" => 118,
        "end" => 119,
        "f2" => 120,
        "pagedown" => 121,
        "f1" => 122,
        "left" => 123,
        "right" => 124,
        "down" => 125,
        "up" => 126,
        _ => return None,
    })
}

/// Where a sign is on the keyboard as it is set now, and whether with Shift.
fn on_layout(sign: &str) -> Option<(u16, bool)> {
    [0u64, flag("shift")].into_iter().find_map(|flags| {
        // The keypad and what comes after it are not meant.
        (0u16..=50).find_map(|at| {
            let e = Cf::own(unsafe { CGEventCreateKeyboardEvent(std::ptr::null(), at, true) })?;
            let (mut n, mut s) = (0usize, [0u16; 4]);
            unsafe {
                CGEventSetFlags(e.0, flags);
                CGEventKeyboardGetUnicodeString(e.0, s.len(), &mut n, s.as_mut_ptr());
            }
            (String::from_utf16_lossy(&s[..n.min(4)]) == sign).then_some((at, flags != 0))
        })
    })
}

fn flag(key: &str) -> u64 {
    match key {
        "shift" | "rightshift" => 0x20000,
        "ctrl" | "rightctrl" => 0x40000,
        "alt" | "altgr" => 0x80000,
        "win" => 0x100000,
        _ => 0,
    }
}

fn path_of(pid: u32) -> String {
    let mut buf = vec![0u8; 4096];
    let n = unsafe { libc::proc_pidpath(pid as i32, buf.as_mut_ptr() as *mut c_void, buf.len() as u32) };
    buf.truncate(n.max(0) as usize);
    String::from_utf8_lossy(&buf).into_owned()
}

fn file_of(pid: u32) -> String {
    path_of(pid).rsplit('/').next().unwrap_or("").to_string()
}

/// The processes this one runs in: its shell and its terminal.
fn own() -> Vec<u32> {
    let all: HashMap<u32, u32> = run_out(Command::new("/bin/ps").args(["-axo", "pid=,ppid="])).map(|o| String::from_utf8_lossy(&o).lines().filter_map(|l| l.trim().split_once(char::is_whitespace).and_then(|(a, b)| Some((a.trim().parse().ok()?, b.trim().parse().ok()?)))).collect()).unwrap_or_default();
    let mut out = Vec::new();
    let mut pid = std::process::id();
    while pid > 1 && !out.contains(&pid) {
        out.push(pid);
        pid = all.get(&pid).copied().unwrap_or(0);
    }
    out
}

/// The program the person has to allow: the terminal, or Meccha itself.
fn who(own: &[u32]) -> String {
    own.iter().rev().find_map(|p| path_of(*p).split(".app/").next().filter(|s| s.starts_with('/') && !s.ends_with(&file_of(*p))).and_then(|s| s.rsplit('/').next().map(str::to_string))).unwrap_or_else(|| "the terminal Meccha runs in".into())
}

impl Mac {
    pub fn open() -> Result<Mac> {
        if let Some(all) = Cf::own(unsafe { AXUIElementCreateSystemWide() }) {
            unsafe { AXUIElementSetMessagingTimeout(all.0, 3.0) };
        }
        let names: Vec<Cf> = ASKED.iter().map(|n| Cf::string(n)).collect();
        Ok(Mac { names: Cf::array(&names), els: HashMap::new(), by_id: HashMap::new(), next: 0, hidden: (None, Vec::new()), down: Vec::new(), held: Vec::new(), at: Point::default(), to: None, beside: Point::default(), own: own() })
    }

    /// Whether macOS lets us act; else what the person has to turn on.
    fn trusted(&self) -> Result<()> {
        if unsafe { AXIsProcessTrusted() } != 0 {
            return Ok(());
        }
        Err(format!("macOS does not let Meccha use other programs yet. The person turns it on: System Settings > Privacy & Security > Accessibility, the switch of {}; then that program is started again", who(&self.own)))
    }

    fn sees(&self) -> Result<()> {
        let Some(f) = symbol("CGPreflightScreenCaptureAccess") else { return Ok(()) };
        let f: unsafe extern "C" fn() -> bool = unsafe { std::mem::transmute(f) };
        if unsafe { f() } {
            return Ok(());
        }
        // Puts the program on the list, so that only the switch is left.
        static ASKED: std::sync::Once = std::sync::Once::new();
        ASKED.call_once(|| {
            if let Some(f) = symbol("CGRequestScreenCaptureAccess") {
                let f: unsafe extern "C" fn() -> bool = unsafe { std::mem::transmute(f) };
                unsafe { f() };
            }
        });
        Err(format!("macOS does not let Meccha see the screen yet. The person turns it on: System Settings > Privacy & Security > Screen & System Audio Recording, the switch of {}; then that program is started again", who(&self.own)))
    }

    fn number(&mut self, e: &Cf) -> u64 {
        let all = self.els.entry(unsafe { CFHash(e.0) }).or_default();
        if let Some((_, id)) = all.iter().find(|(o, _)| unsafe { CFEqual(o.0, e.0) } != 0) {
            return *id;
        }
        self.next += 1;
        all.push((e.clone(), self.next));
        self.by_id.insert(self.next, e.clone());
        self.next
    }

    /// Everything asked of a control, in one question.
    fn read(&mut self, e: &Cf, depth: usize) -> Option<(Node, Vec<Cf>)> {
        let mut out = std::ptr::null();
        if unsafe { AXUIElementCopyMultipleAttributeValues(e.0, self.names.0, 0, &mut out) } != 0 {
            return None;
        }
        let all = Cf::own(out)?.list();
        let get = |name: &str| ASKED.iter().position(|n| *n == name).and_then(|i| all.get(i));
        let text = |name: &str| get(name).and_then(Cf::text).unwrap_or_default();
        let (raw, sub) = (text("AXRole"), text("AXSubrole"));
        if raw.is_empty() {
            return None;
        }
        let mut n = Node { id: self.number(e).to_string(), depth, role: role(&raw, &sub).into(), own: text("AXIdentifier"), help: text("AXHelp"), ..Node::default() };
        n.name = [text("AXTitle"), text("AXDescription")].into_iter().find(|t| !t.trim().is_empty()).unwrap_or_default();
        if n.name.is_empty() {
            n.name = get("AXTitleUIElement").filter(|t| !t.is(AXValueGetTypeID)).and_then(|t| attribute(t, "AXValue").or_else(|| attribute(t, "AXTitle"))).and_then(|t| t.text()).unwrap_or_default();
        }
        if n.name.is_empty() {
            n.name = text("AXPlaceholderValue");
        }
        if let (Some(at), Some(size)) = (get("AXPosition").and_then(|v| v.point(1)), get("AXSize").and_then(|v| v.point(2))) {
            n.rect = rect(at, size);
        }
        n.focused = get("AXFocused").is_some_and(Cf::yes);
        n.disabled = get("AXEnabled").is_some_and(|v| v.real() == Some(0.0));
        n.secret = sub == "AXSecureTextField";
        let value = get("AXValue");
        let number = value.and_then(Cf::real);
        match n.role.as_str() {
            "checkbox" | "switch" | "toggle button" => {
                n.checked = Some(number == Some(1.0));
                n.mixed = number == Some(2.0);
                n.can.push(Can::Toggle);
            }
            "radio button" | "tab" => {
                if n.role == "tab" { n.selected = Some(number == Some(1.0)) } else { n.checked = Some(number == Some(1.0)) }
                n.can.push(Can::Press);
            }
            "text" | "heading" => {
                let v = value.and_then(Cf::text).unwrap_or_default();
                if !v.is_empty() {
                    n.name = v;
                }
            }
            "text box" | "document" | "combo box" | "password box" => {
                let v = value.and_then(Cf::text);
                n.value = if n.secret { v.map(|v| if v.is_empty() { v } else { "*".into() }) } else { v };
                if raw == "AXPopUpButton" {
                    n.can.push(Can::Open);
                } else {
                    n.can.push(Can::Set);
                }
            }
            "slider" | "spinner" | "progress bar" => {
                n.value = number.map(|v| if v.fract() == 0.0 { format!("{v:.0}") } else { format!("{v:.3}") });
                n.range = get("AXMinValue").and_then(Cf::real).zip(get("AXMaxValue").and_then(Cf::real));
                if n.role != "progress bar" {
                    n.can.push(Can::Set);
                }
            }
            "row" | "tree item" => {
                n.selected = Some(get("AXSelected").is_some_and(Cf::yes));
                n.can.push(Can::Select);
            }
            "button" | "link" | "menu item" => n.can.push(Can::Press),
            _ => {}
        }
        if raw == "AXDisclosureTriangle" {
            n.open = Some(number == Some(1.0));
        }
        n.can.push(Can::Show);
        // A table's rows are its children; what is not in view of thousands
        // of them is not read.
        let mut kids = get("AXChildren").map(Cf::list).unwrap_or_default();
        if kids.len() > 300 {
            if let Some(seen) = get("AXVisibleRows").map(Cf::list).filter(|v| !v.is_empty()) {
                kids = seen;
            }
            kids.truncate(300);
        }
        Some((n, kids))
    }

    fn collect(&mut self, e: &Cf, depth: usize, clip: Rect, most: usize, end: Instant, out: &mut Tree) {
        if out.nodes.len() >= most || Instant::now() > end {
            out.cut = true;
            return;
        }
        let Some((mut n, kids)) = self.read(e, depth) else { return };
        // Menus lie over the window, wherever they open.
        let over = matches!(n.role.as_str(), "menu" | "menu item" | "menu bar");
        n.away = !over && !n.rect.empty() && n.rect.meet(&clip).empty();
        let scrolls = !n.rect.empty() && (n.role == "table" || n.role == "tree" || n.role == "list" || n.role == "pane");
        let inner = if scrolls { clip.meet(&n.rect) } else { clip };
        let shut = n.role == "scroll bar" || n.role == "menu" && n.rect.empty();
        out.nodes.push(n);
        if !shut {
            for k in kids {
                self.collect(&k, depth + 1, if over { clip } else { inner }, most, end, out);
            }
        }
    }

    /// The window as the Accessibility API knows it.
    fn element(&self, w: &Window) -> Option<Cf> {
        let all = attribute(&app(w.pid)?, "AXWindows")?.list();
        all.iter().find(|e| number_of(e) == Some(w.id)).or_else(|| all.iter().find(|e| attribute(e, "AXPosition").and_then(|p| p.point(1)).zip(attribute(e, "AXSize").and_then(|p| p.point(2))).is_some_and(|(a, s)| rect(a, s) == w.rect))).cloned()
    }

    fn found(&mut self, id: u64) -> Result<(Window, Cf)> {
        self.trusted()?;
        let w = self.windows()?.into_iter().find(|w| w.id == id).ok_or("that window is closed")?;
        let e = self.element(&w).ok_or("macOS does not say what this window is")?;
        Ok((w, e))
    }

    fn post(&self, e: Ptr, flags: bool) -> Result<()> {
        let e = Cf::own(e).ok_or("macOS did not make the input")?;
        unsafe {
            if flags {
                CGEventSetFlags(e.0, self.held.iter().map(|k| flag(k)).fold(0, |a, b| a | b));
            }
            match self.to {
                Some((pid, window)) => {
                    // The window under the pointer, and the one that takes it.
                    CGEventSetIntegerValueField(e.0, 91, window as i64);
                    CGEventSetIntegerValueField(e.0, 92, window as i64);
                    CGEventPostToPid(pid as i32, e.0);
                }
                None => CGEventPost(0, e.0),
            }
        }
        // Events sent at once are at times taken together.
        std::thread::sleep(Duration::from_millis(1));
        Ok(())
    }

    fn key(&mut self, key: &str, down: bool) -> Result<()> {
        let one = key.chars().count() == 1;
        let known = if one { on_layout(key) } else { None };
        let (at, shifted) = match known.or_else(|| code(key).map(|c| (c, false))) {
            Some(c) => c,
            None if one && key.chars().all(|c| c.is_ascii_uppercase()) => (code(&key.to_lowercase()).unwrap_or(0), true),
            None if one => (0, false),
            None => return Err(format!("macOS has no key \"{key}\"")),
        };
        unsafe {
            let e = CGEventCreateKeyboardEvent(std::ptr::null(), at, down);
            if e.is_null() {
                return Err("macOS did not make the input".into());
            }
            // Sent as a sign where no key has it; a shortcut is the key alone.
            if one && known.is_none() && !self.held.iter().any(|k| flag(k) & 0x140000 != 0) {
                let s: Vec<u16> = key.encode_utf16().collect();
                CGEventKeyboardSetUnicodeString(e, s.len(), s.as_ptr());
            }
            if shifted {
                CGEventSetFlags(e, self.held.iter().map(|k| flag(k)).fold(flag("shift"), |a, b| a | b));
            }
            self.post(e, !shifted)
        }
    }

    /// What scrolls around a control: its place, how far it can go in points
    /// down and to the right, and its bars.
    fn pane(&self, e: &Cf) -> Option<(Rect, (f64, f64), (Option<Cf>, Option<Cf>))> {
        let mut up = Some(e.clone());
        for _ in 0..40 {
            let p = up?;
            let kind = attribute(&p, "AXRole").and_then(|r| r.text()).unwrap_or_default();
            if kind == "AXScrollArea" {
                let size = |e: &Cf| attribute(e, "AXSize").and_then(|v| v.point(2));
                let here = size(&p)?;
                let place = rect(attribute(&p, "AXPosition").and_then(|v| v.point(1))?, here);
                let inside = attribute(&p, "AXContents").and_then(|l| l.list().iter().find_map(size)).unwrap_or(here);
                let bars = (attribute(&p, "AXVerticalScrollBar"), attribute(&p, "AXHorizontalScrollBar"));
                return Some((place, ((inside.y - here.y).max(0.0), (inside.x - here.x).max(0.0)), bars));
            }
            if matches!(kind.as_str(), "AXWindow" | "AXApplication") {
                return None;
            }
            up = attribute(&p, "AXParent");
        }
        None
    }

    /// Move the bars by points.
    fn shift(&self, e: &Cf, down: f64, right: f64) -> bool {
        let Some((_, (far_down, far_right), (upright, across))) = self.pane(e) else { return false };
        let by = |bar: Option<Cf>, n: f64, far: f64| {
            let Some(bar) = bar.filter(|_| n != 0.0) else { return n == 0.0 };
            let Some(now) = attribute(&bar, "AXValue").and_then(|v| v.real()) else { return false };
            far > 0.0 && put(&bar, "AXValue", &Cf::number((now + n / far).clamp(0.0, 1.0))) == 0
        };
        by(upright, down, far_down) && by(across, right, far_right)
    }

    /// In notches of three lines.
    fn scroll(&self, e: &Cf, down: i32, right: i32) -> bool {
        self.shift(e, down as f64 * 48.0, right as f64 * 48.0)
    }

    /// Bring a control into the middle of what scrolls around it.
    fn bring(&self, e: &Cf) -> bool {
        let Some((pane, ..)) = self.pane(e) else { return false };
        let Some((at, size)) = attribute(e, "AXPosition").and_then(|v| v.point(1)).zip(attribute(e, "AXSize").and_then(|v| v.point(2))) else { return false };
        let (here, there) = (rect(at, size).center(), pane.center());
        let down = if here.1 < pane.y || here.1 >= pane.y + pane.h { here.1 - there.1 } else { 0 };
        let right = if here.0 < pane.x || here.0 >= pane.x + pane.w { here.0 - there.0 } else { 0 };
        self.shift(e, down as f64, 0.0) && (right == 0 || self.shift(e, 0.0, right as f64))
    }

    fn front(&self) -> (u32, Option<u64>) {
        let Some(all) = Cf::own(unsafe { AXUIElementCreateSystemWide() }) else { return (0, None) };
        let Some(app) = attribute(&all, "AXFocusedApplication") else { return (0, None) };
        let mut pid = 0;
        unsafe { AXUIElementGetPid(app.0, &mut pid) };
        (pid as u32, attribute(&app, "AXFocusedWindow").as_ref().and_then(number_of))
    }
}

impl Desk for Mac {
    fn kind(&self) -> &'static str {
        "macOS"
    }

    fn screens(&mut self) -> Result<Vec<Screen>> {
        let mut ids = [0u32; 32];
        let mut n = 0;
        unsafe { CGGetActiveDisplayList(32, ids.as_mut_ptr(), &mut n) };
        let main = unsafe { CGMainDisplayID() };
        let mut out: Vec<Screen> = ids[..n as usize]
            .iter()
            .map(|id| {
                let b = unsafe { CGDisplayBounds(*id) };
                let wide = Cf::own(unsafe { CGDisplayCopyDisplayMode(*id) }).map_or(b.size.x, |m| unsafe { CGDisplayModeGetPixelWidth(m.0) } as f64);
                Screen { name: id.to_string(), rect: rect(b.at, b.size), scale: wide / b.size.x.max(1.0), main: *id == main }
            })
            .collect();
        out.sort_by_key(|s| (!s.main, s.rect.x, s.rect.y));
        if out.is_empty() { Err("macOS shows no screen here: no one is signed in at the desktop".into()) } else { Ok(out) }
    }

    fn windows(&mut self) -> Result<Vec<Window>> {
        // On the screen, without the desktop's own.
        let all = Cf::own(unsafe { CGWindowListCopyWindowInfo(1 | 16, 0) }).ok_or("macOS does not list its windows")?;
        let (front_pid, front_window) = self.front();
        let mut out: Vec<Window> = Vec::new();
        let mut titles: HashMap<u32, HashMap<u64, String>> = HashMap::new();
        for d in all.list() {
            let n = |k: &str| d.at(k).and_then(|v| v.real()).unwrap_or(0.0);
            let layer = n("kCGWindowLayer") as i64;
            // Menus and dropdown lists; everything else above is the system's.
            let popup = layer == 101;
            if !(popup || (0..=8).contains(&layer)) || n("kCGWindowAlpha") <= 0.01 {
                continue;
            }
            let mut r = Place::default();
            if !d.at("kCGWindowBounds").is_some_and(|b| unsafe { CGRectMakeWithDictionaryRepresentation(b.0, &mut r) }) {
                continue;
            }
            let place = rect(r.at, r.size);
            if place.w < 20 || place.h < 20 {
                continue;
            }
            let (id, pid) = (n("kCGWindowNumber") as u64, n("kCGWindowOwnerPID") as u32);
            let program = d.at("kCGWindowOwnerName").and_then(|v| v.text()).unwrap_or_default();
            let mut title = d.at("kCGWindowName").and_then(|v| v.text()).unwrap_or_default();
            if title.is_empty() && !popup {
                // Told only to who may see the screen; the program tells it too.
                title = titles.entry(pid).or_insert_with(|| app(pid).and_then(|a| attribute(&a, "AXWindows")).map(|l| l.list().iter().filter_map(|w| Some((number_of(w)?, attribute(w, "AXTitle")?.text()?))).collect()).unwrap_or_default()).get(&id).cloned().unwrap_or_default();
            }
            let front = !popup && pid == front_pid && front_window.is_none_or(|w| w == id) && !out.iter().any(|w| w.front);
            out.push(Window { id, title, program, file: file_of(pid), pid, rect: place, front, popup, ..Window::default() });
        }
        if !out.iter().any(|w| w.front) {
            if let Some(w) = out.iter_mut().find(|w| !w.popup && (front_pid == 0 || w.pid == front_pid)) {
                w.front = true;
            }
        }
        if self.hidden.0.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
            let mut away = Vec::new();
            let mut pids: Vec<(u32, String)> = Cf::own(unsafe { CGWindowListCopyWindowInfo(0, 0) }).map(|l| l.list().iter().filter(|d| d.at("kCGWindowLayer").and_then(|v| v.real()) == Some(0.0)).filter_map(|d| Some((d.at("kCGWindowOwnerPID")?.real()? as u32, d.at("kCGWindowOwnerName")?.text()?))).collect()).unwrap_or_default();
            pids.sort();
            pids.dedup();
            for (pid, program) in pids {
                let Some(app) = app(pid) else { continue };
                unsafe { AXUIElementSetMessagingTimeout(app.0, 0.2) };
                for w in attribute(&app, "AXWindows").map(|l| l.list()).unwrap_or_default() {
                    if attribute(&w, "AXMinimized").is_some_and(|v| v.yes()) {
                        if let Some(id) = number_of(&w) {
                            let title = attribute(&w, "AXTitle").and_then(|t| t.text()).unwrap_or_default();
                            away.push(Window { id, title, program: program.clone(), file: file_of(pid), pid, minimised: true, ..Window::default() });
                        }
                    }
                }
            }
            self.hidden = (Some(Instant::now()), away);
        }
        let more: Vec<Window> = self.hidden.1.iter().filter(|h| !out.iter().any(|w| w.id == h.id)).cloned().collect();
        out.extend(more);
        Ok(out)
    }

    fn tree(&mut self, window: u64, most: usize) -> Result<Tree> {
        let (w, e) = self.found(window)?;
        if self.next > 60_000 {
            self.els.clear();
            self.by_id.clear();
        }
        let end = Instant::now() + Duration::from_millis(3_000);
        let mut out = Tree::default();
        self.collect(&e, 0, w.rect, most, end, &mut out);
        // The menus of its program are at the top of the screen.
        if let Some(bar) = app(w.pid).and_then(|a| attribute(&a, "AXMenuBar")) {
            if let Some((n, items)) = self.read(&bar, 0) {
                out.nodes.push(n);
                for i in items.iter().skip(1) {
                    let Some((mut n, menus)) = self.read(i, 1) else { continue };
                    let open = attribute(i, "AXSelected").is_some_and(|s| s.yes());
                    n.open = Some(open);
                    out.nodes.push(n);
                    if open {
                        for m in menus {
                            self.collect(&m, 2, w.rect, most, end, &mut out);
                        }
                    }
                }
            }
        }
        Ok(out)
    }

    fn node(&mut self, id: &str) -> Result<Option<Node>> {
        let Some(e) = id.parse().ok().and_then(|id: u64| self.by_id.get(&id)).cloned() else { return Ok(None) };
        let Some((mut n, _)) = self.read(&e, 0) else { return Ok(None) };
        // In view: inside the window, and inside what scrolls around it.
        let mut up = attribute(&e, "AXParent");
        for _ in 0..40 {
            let Some(p) = up else { break };
            let kind = attribute(&p, "AXRole").and_then(|r| r.text()).unwrap_or_default();
            if matches!(kind.as_str(), "AXScrollArea" | "AXWindow") {
                if let (Some(a), Some(s)) = (attribute(&p, "AXPosition").and_then(|v| v.point(1)), attribute(&p, "AXSize").and_then(|v| v.point(2))) {
                    n.away |= rect(a, s).meet(&n.rect).empty() && !n.rect.empty();
                }
            }
            if matches!(kind.as_str(), "AXWindow" | "AXMenu" | "AXApplication") {
                break;
            }
            up = attribute(&p, "AXParent");
        }
        Ok(Some(n))
    }

    fn focus(&mut self) -> Result<Focus> {
        let window = self.windows()?.into_iter().find(|w| w.front).map_or(0, |w| w.id);
        let node = Cf::own(unsafe { AXUIElementCreateSystemWide() }).and_then(|a| attribute(&a, "AXFocusedUIElement")).and_then(|e| self.read(&e, 0)).map(|n| n.0);
        // Programs that say nothing of their controls still say this.
        let secret = node.is_none() && unsafe { IsSecureEventInputEnabled() } != 0;
        Ok(Focus { window, node, secret })
    }

    fn act(&mut self, id: &str, act: &Act) -> Result<bool> {
        let Some(e) = id.parse().ok().and_then(|id: u64| self.by_id.get(&id)).cloned() else { return Ok(false) };
        let done = |r: i32| r == 0 || r == BUSY;
        Ok(match act {
            Act::Press | Act::Toggle => done(perform(&e, "AXPress")),
            Act::Open(open) => {
                let is = attribute(&e, "AXExpanded").map(|v| v.yes());
                is == Some(*open) || is.is_some() && put(&e, "AXExpanded", &truth(*open)) == 0 || done(perform(&e, if *open { "AXPress" } else { "AXCancel" }))
            }
            Act::Select => put(&e, "AXSelected", &truth(true)) == 0,
            Act::Show => perform(&e, "AXScrollToVisible") == 0 || self.bring(&e),
            Act::Scroll { down, right } => self.scroll(&e, *down, *right),
            Act::Focus => put(&e, "AXFocused", &truth(true)) == 0,
            Act::Set(text) => {
                let is_number = attribute(&e, "AXValue").is_some_and(|v| v.is(CFNumberGetTypeID));
                match text.trim().parse::<f64>() {
                    Ok(n) if is_number => put(&e, "AXValue", &Cf::number(n)) == 0,
                    _ => put(&e, "AXValue", &Cf::string(text)) == 0,
                }
            }
        })
    }

    fn capture(&mut self, area: Rect) -> Result<Picture> {
        self.sees()?;
        if let Some(p) = image(area, 1, 0, 0) {
            return Ok(p);
        }
        let file = std::env::temp_dir().join(format!("meccha-desk-{}.png", std::process::id()));
        let r = format!("-R{},{},{},{}", area.x, area.y, area.w, area.h);
        run_out(Command::new("/usr/sbin/screencapture").args(["-x", "-t", "png", &r]).arg(&file))?;
        let bytes = std::fs::read(&file).map_err(|e| format!("the screen cannot be read: {e}"));
        let _ = std::fs::remove_file(&file);
        Picture::read(&bytes?)
    }

    fn portrait(&mut self, window: u64) -> Result<Option<Picture>> {
        self.sees()?;
        // Only this window, without its shadow.
        Ok(image(Rect::default(), 8, window as u32, 1))
    }

    fn pointer(&mut self) -> Result<Pointer> {
        let e = Cf::own(unsafe { CGEventCreate(std::ptr::null()) }).ok_or("macOS does not say where the pointer is")?;
        let p = unsafe { CGEventGetLocation(e.0) };
        Ok(Pointer { x: p.x.round() as i32, y: p.y.round() as i32, hidden: false, esc: unsafe { CGEventSourceKeyState(1, 53) } })
    }

    fn person(&mut self) -> Result<Person> {
        let (pid, window) = self.front();
        let window = match window {
            Some(w) => w,
            None => self.windows()?.iter().find(|w| w.front && (pid == 0 || w.pid == pid)).map_or(0, |w| w.id),
        };
        // Of the hardware, and of what is posted as if by it.
        let idle = unsafe { CGEventSourceSecondsSinceLastEventType(1, u32::MAX) };
        let down = |key: u16| unsafe { CGEventSourceKeyState(1, key) };
        Ok(Person { window, idle: Some((idle.max(0.0) * 1000.0) as u64), stop: down(53) && (down(59) || down(62)) && (down(58) || down(61)) && (down(56) || down(60)) })
    }

    fn takes(&mut self, window: u64, node: Option<&str>, step: &Step) -> Result<Sent> {
        if matches!(step, Step::Move { .. } | Step::Down { .. } | Step::Up { .. } | Step::Wheel { .. }) {
            return Ok(Sent::Perhaps);
        }
        let (w, e) = self.found(window)?;
        let Some(app) = app(w.pid) else { return Ok(Sent::No) };
        // Keys reach a program, and there its window in front.
        let is = |app: &Cf| attribute(app, "AXFocusedWindow").as_ref().and_then(number_of) == Some(window);
        if !is(&app) {
            put(&e, "AXMain", &truth(true));
            put(&app, "AXFocusedWindow", &e);
            if !is(&app) {
                return Ok(Sent::No);
            }
        }
        let field = attribute(&app, "AXFocusedUIElement");
        if let Some(want) = node.and_then(|id| id.parse().ok()).and_then(|id: u64| self.by_id.get(&id)).cloned() {
            let same = |f: &Option<Cf>| f.as_ref().is_some_and(|f| unsafe { CFEqual(f.0, want.0) } != 0);
            if !same(&field) {
                put(&want, "AXFocused", &truth(true));
                if !same(&attribute(&app, "AXFocusedUIElement")) {
                    return Ok(Sent::No);
                }
            }
        } else if field.and_then(|f| self.read(&f, 0)).is_some_and(|n| n.0.secret) {
            return Err("the keyboard is in a password field, and only the person types there. Ask them to fill it in, then go on".into());
        }
        Ok(Sent::Perhaps)
    }

    fn deliver(&mut self, window: u64, _: Option<&str>, steps: &[Step]) -> Result<()> {
        let pid = match self.to {
            Some((pid, w)) if w == window => pid,
            _ => self.found(window)?.0.pid,
        };
        self.to = Some((pid, window));
        let done = self.input(steps);
        self.beside = self.at;
        // What is held is let go of there as well.
        if self.down.is_empty() && self.held.is_empty() {
            self.to = None;
        }
        done
    }

    fn input(&mut self, steps: &[Step]) -> Result<()> {
        self.trusted()?;
        if self.to.is_some() {
            if self.down.is_empty() {
                self.at = self.beside;
            }
        } else if self.down.is_empty() {
            let p = self.pointer()?;
            self.at = Point { x: p.x as f64, y: p.y as f64 };
        }
        for s in steps {
            match s {
                Step::Move { x, y } => {
                    self.at = Point { x: *x as f64, y: *y as f64 };
                    let (kind, button) = match self.down.first() {
                        Some((Button::Left, _)) => (6, 0),
                        Some((Button::Right, _)) => (7, 1),
                        Some((Button::Middle, _)) => (27, 2),
                        None => (5, 0),
                    };
                    self.post(unsafe { CGEventCreateMouseEvent(std::ptr::null(), kind, self.at, button) }, true)?;
                }
                Step::Down { button, count } | Step::Up { button, count } => {
                    let down = matches!(s, Step::Down { .. });
                    let (kind, b) = match (button, down) {
                        (Button::Left, true) => (1, 0),
                        (Button::Left, false) => (2, 0),
                        (Button::Right, true) => (3, 1),
                        (Button::Right, false) => (4, 1),
                        (Button::Middle, true) => (25, 2),
                        (Button::Middle, false) => (26, 2),
                    };
                    let e = unsafe { CGEventCreateMouseEvent(std::ptr::null(), kind, self.at, b) };
                    if !e.is_null() {
                        unsafe { CGEventSetIntegerValueField(e, 1, (*count).into()) };
                    }
                    self.post(e, true)?;
                    self.down.retain(|d| d.0 != *button);
                    if down {
                        self.down.push((*button, *count));
                    }
                }
                Step::Wheel { down, right } => {
                    // In lines; a notch is three of them.
                    self.post(unsafe { CGEventCreateScrollWheelEvent2(std::ptr::null(), 1, 2, -down * 3, -right * 3, 0) }, true)?;
                }
                Step::Press { key } => {
                    if flag(key) != 0 {
                        self.held.push(key.clone());
                        self.key(key, true)?;
                    } else {
                        self.key(key, true)?;
                        self.held.push(key.clone());
                    }
                }
                Step::Let { key } => {
                    self.held.retain(|k| k != key);
                    self.key(key, false)?;
                }
                Step::Text { text } => {
                    for c in text.chars() {
                        let mut units = [0u16; 2];
                        let units = c.encode_utf16(&mut units);
                        for down in [true, false] {
                            let e = unsafe { CGEventCreateKeyboardEvent(std::ptr::null(), 0, down) };
                            if !e.is_null() {
                                unsafe {
                                    CGEventKeyboardSetUnicodeString(e, units.len(), units.as_ptr());
                                    CGEventSetFlags(e, 0);
                                }
                            }
                            self.post(e, false)?;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn window(&mut self, id: u64, what: WindowDo) -> Result<()> {
        let (w, e) = self.found(id)?;
        self.hidden.0 = None;
        let size = |w: i32, h: i32| Cf::own(unsafe { AXValueCreate(2, &Point { x: w as f64, y: h as f64 } as *const Point as Ptr) });
        let spot = |x: i32, y: i32| Cf::own(unsafe { AXValueCreate(1, &Point { x: x as f64, y: y as f64 } as *const Point as Ptr) });
        let done = match what {
            WindowDo::Focus => {
                if w.minimised {
                    put(&e, "AXMinimized", &truth(false));
                }
                let app = app(w.pid).ok_or("that program has ended")?;
                put(&app, "AXFrontmost", &truth(true));
                put(&e, "AXMain", &truth(true));
                perform(&e, "AXRaise")
            }
            WindowDo::Move { x, y } => spot(x, y).map_or(-1, |v| put(&e, "AXPosition", &v)),
            WindowDo::Size { w, h } => size(w, h).map_or(-1, |v| put(&e, "AXSize", &v)),
            WindowDo::Minimise => put(&e, "AXMinimized", &truth(true)),
            WindowDo::Restore => put(&e, "AXMinimized", &truth(false)),
            WindowDo::Maximise => {
                let s = self.screens()?.into_iter().max_by_key(|s| s.rect.meet(&w.rect).area()).ok_or("no screen")?.rect;
                spot(s.x, s.y).map(|v| put(&e, "AXPosition", &v));
                size(s.w, s.h).map_or(-1, |v| put(&e, "AXSize", &v))
            }
            WindowDo::Behind { .. } => return Err("macOS lets no other program put a window behind another".into()),
            WindowDo::Close => attribute(&e, "AXCloseButton").map_or(-1, |b| perform(&b, "AXPress")),
        };
        if done == 0 || done == BUSY { Ok(()) } else { Err("this window does not let that be done to it".into()) }
    }

    fn open(&mut self, name: &str, args: &[String]) -> Result<()> {
        let name = match name.strip_prefix("~/") {
            Some(rest) => format!("{}/{rest}", std::env::var("HOME").unwrap_or_default()),
            None => name.to_string(),
        };
        let mut c = Command::new("/usr/bin/open");
        // The person keeps the front.
        c.arg("-g");
        if name.contains("://") || name.starts_with("mailto:") || name.contains('/') && std::path::Path::new(&name).exists() {
            c.arg(&name);
        } else {
            c.args(["-a", &name]);
        }
        if !args.is_empty() {
            c.arg("--args").args(args);
        }
        run_out(&mut c).map(|_| ()).map_err(|e| format!("\"{name}\" is no program, file or address here ({e})"))
    }

    fn clipboard(&mut self) -> Result<String> {
        run_out(Command::new("/usr/bin/pbpaste").env("LC_CTYPE", "UTF-8")).map(|b| String::from_utf8_lossy(&b).into_owned())
    }

    fn set_clipboard(&mut self, text: &str) -> Result<()> {
        run_in(Command::new("/usr/bin/pbcopy").env("LC_CTYPE", "UTF-8"), text)
    }

    fn own(&mut self) -> Vec<u32> {
        self.own.clone()
    }

    fn closed(&mut self) -> Option<String> {
        let d = Cf::own(unsafe { CGSessionCopyCurrentDictionary() })?;
        d.at("CGSSessionScreenIsLocked").is_some_and(|v| v.yes()).then(|| "the screen is locked".into())
    }

    fn release(&mut self) {
        for (button, count) in std::mem::take(&mut self.down) {
            let _ = self.input(&[Step::Up { button, count }]);
        }
        for key in self.held.clone().into_iter().rev() {
            let _ = self.input(&[Step::Let { key }]);
        }
        self.to = None;
    }
}

/// A picture as CoreGraphics takes it, where it still does.
fn image(area: Rect, list: u32, window: u32, options: u32) -> Option<Picture> {
    let f = symbol("CGWindowListCreateImage")?;
    let f: unsafe extern "C" fn(Place, u32, u32, u32) -> Ptr = unsafe { std::mem::transmute(f) };
    // Null: as large as the window is.
    let place = if area.empty() { Place { at: Point { x: f64::INFINITY, y: f64::INFINITY }, size: Point::default() } } else { Place { at: Point { x: area.x as f64, y: area.y as f64 }, size: Point { x: area.w as f64, y: area.h as f64 } } };
    let img = Cf::own(unsafe { f(place, list, window, options) })?;
    unsafe {
        if CGImageGetBitsPerPixel(img.0) != 32 {
            return None;
        }
        let data = Cf::own(CGDataProviderCopyData(CGImageGetDataProvider(img.0)))?;
        let bytes = std::slice::from_raw_parts(CFDataGetBytePtr(data.0), CFDataGetLength(data.0) as usize);
        let (w, h) = (CGImageGetWidth(img.0) as u32, CGImageGetHeight(img.0) as u32);
        (w > 0 && h > 0).then(|| Picture::from_bgra(w, h, CGImageGetBytesPerRow(img.0), bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_cross_over_and_back() {
        assert_eq!(Cf::string("Grüße 語").text().as_deref(), Some("Grüße 語"));
        assert_eq!(Cf::number(2.5).real(), Some(2.5));
        assert_eq!(Cf::array(&[Cf::string("a"), Cf::string("b")]).list().len(), 2);
        assert!(truth(true).yes() && !truth(false).yes());
        assert!(own().contains(&std::process::id()));
    }
}
