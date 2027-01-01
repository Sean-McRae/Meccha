//! macOS, by its own interfaces: CoreGraphics for pictures, mouse and
//! keyboard, the Accessibility API for windows and what is in them.
//!
//! macOS lets a program do this only when the person has allowed it, once
//! for controls and input, once for pictures; what is missing is said with
//! the place where it is turned on.

pub mod cursor;
mod pass;

use crate::patience::{runs, Patience};
use crate::sweep::{Ask, Is, Kid, Sweep, SOON};
use crate::{run_in, run_out, Act, Button, Can, Desk, Focus, Node, Person, Picture, Pointer, Rect, Result, Screen, Sent, Step, Tree, Window, WindowDo};
use std::collections::{HashMap, HashSet};
use std::ffi::{c_char, c_void, CString};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Mutex;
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
    fn CGEventSetLocation(e: Ptr, at: Point);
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
    fn AXUIElementCopyElementAtPosition(app: Ptr, x: f32, y: f32, out: *mut Ptr) -> i32;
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

#[link(name = "objc")]
extern "C" {
    fn objc_getClass(name: *const c_char) -> Ptr;
    fn sel_registerName(name: *const c_char) -> Ptr;
    fn objc_msgSend();
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
}

const UTF8: u32 = 0x0800_0100;
const DOUBLE: isize = 13;
/// The program did not answer in time: it is showing a menu or a dialog that
/// the action itself opened.
const BUSY: i32 = -25_204;
/// Where an event says who made it, in a number of their own choice.
const MARK: u32 = 42;

/// Something of CoreFoundation's, counted.
pub struct Cf(Ptr);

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
        (!p.is_null()).then(|| Cf(p))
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

/// A mouse event for one window alone. Its program believes it only when the
/// event says itself which window it is for and where in it; those that
/// AppKit makes do. `frame`: the window's place, `at`: that on the screen.
fn window_event(kind: u32, at: Point, clicks: u8, window: u64, frame: Rect) -> Option<Cf> {
    unsafe {
        let class = c"NSEvent".as_ptr();
        if objc_getClass(class).is_null() {
            libc::dlopen(c"/System/Library/Frameworks/AppKit.framework/AppKit".as_ptr(), libc::RTLD_LAZY);
        }
        let class = objc_getClass(class);
        if class.is_null() {
            return None;
        }
        let make: unsafe extern "C" fn(Ptr, Ptr, usize, Point, usize, f64, isize, Ptr, isize, isize, f32) -> Ptr = std::mem::transmute(objc_msgSend as *const c_void);
        let ask: unsafe extern "C" fn(Ptr, Ptr) -> Ptr = std::mem::transmute(objc_msgSend as *const c_void);
        // AppKit counts from the bottom of the window.
        let inside = Point { x: at.x - frame.x as f64, y: (frame.y + frame.h) as f64 - at.y };
        let mut now = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        libc::clock_gettime(libc::CLOCK_UPTIME_RAW, &mut now);
        let now = now.tv_sec as f64 + now.tv_nsec as f64 / 1e9;
        let pressed = if matches!(kind, 1 | 3 | 6 | 7 | 25 | 27) { 1.0 } else { 0.0 };
        static COUNT: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(1);
        let number = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let pool = objc_autoreleasePoolPush();
        let say = sel_registerName(c"mouseEventWithType:location:modifierFlags:timestamp:windowNumber:context:eventNumber:clickCount:pressure:".as_ptr());
        let event = make(class, say, kind as usize, inside, 0, now, window as isize, std::ptr::null(), number, clicks as isize, pressed);
        let out = if event.is_null() { None } else { Cf::share(ask(event, sel_registerName(c"CGEvent".as_ptr()))) };
        objc_autoreleasePoolPop(pool);
        out
    }
}

/// Write into an event which window it is for, and where on the screen and
/// in the window it happens.
fn into_window(e: &Cf, at: Point, window: u64, frame: Rect) {
    unsafe {
        CGEventSetLocation(e.0, at);
        for field in [51, 91, 92] {
            CGEventSetIntegerValueField(e.0, field, window as i64);
        }
        if let Some(f) = symbol("CGEventSetWindowLocation") {
            let f: unsafe extern "C" fn(Ptr, Point) = std::mem::transmute(f);
            f(e.0, Point { x: at.x - frame.x as f64, y: at.y - frame.y as f64 });
        }
    }
}

/// Whether a program draws its window with AppKit's own controls, which are
/// known to take what is handed to them; none that brings an engine along.
fn native(pid: u32) -> bool {
    let path = path_of(pid);
    let Some(app) = path.split(".app/").next().filter(|a| a.len() < path.len()).map(|a| format!("{a}.app")) else { return !path.is_empty() };
    let engines = ["electron", "chrom", "cef", "qt", "java", "jbr", "flutter", "xul", "unity", "mono"];
    let inside = |dir: &str| std::fs::read_dir(format!("{app}/Contents/{dir}")).map(|d| d.flatten().map(|f| f.file_name().to_string_lossy().to_lowercase()).collect::<Vec<_>>()).unwrap_or_default();
    ![inside("Frameworks"), inside("MacOS"), inside("PlugIns")].concat().iter().any(|f| engines.iter().any(|e| f.starts_with(e)) || f.contains("edge framework") || f.contains("brave browser framework"))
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

/// Of what holds more than this only what is in view is taken.
const KIDS: usize = 5_000;
/// How long one question to a program may take, and while a window is read.
const ANSWER: f32 = 3.0;
const QUICK: f32 = 0.5;
/// So long is waited to hear who is in front.
const FRONT: Duration = Duration::from_millis(250);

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
    /// The keys among it, and those let go of last.
    mine: crate::keys::Mine,
    /// Who lets go of it if Meccha is killed, once something was held.
    keeper: Option<Option<crate::keeper::Keeper>>,
    /// The button that is down was moved since.
    dragged: bool,
    at: Point,
    /// What is posted goes to this program and window alone.
    to: Option<(u32, u64, Rect)>,
    /// The window a click was last handed to, and where.
    clicked: Option<(u64, i32, i32)>,
    /// The entries of closed menus: what leads there; and by program when
    /// they were read, for they are many.
    entries: HashMap<u64, String>,
    menus: HashMap<u32, (Instant, Vec<Node>)>,
    /// Submenus that were not read: their program, what leads there and what
    /// to ask; and the entries of those the agent wanted to know.
    folds: HashMap<u64, (u32, String, Vec<Cf>)>,
    unfolded: HashMap<(u32, String), Vec<Node>>,
    natives: HashMap<u32, bool>,
    /// Whether a window has to be answered before the others of its program,
    /// and how often that is still asked: a new one may not be known at once.
    modal: HashMap<u64, (bool, u8)>,
    /// What was left out of the windows, though it can be seen.
    hints: Vec<Window>,
    /// Programs that did not answer: they show a question of
    /// their own and say nothing before it is answered.
    deaf: HashSet<u32>,
    /// The windows as far as they were read, and what lies in the controls
    /// that were read last.
    sweeps: HashMap<u64, (u32, Sweep<Cf>)>,
    bars: HashMap<u32, Bar>,
    kids: HashMap<String, Vec<Cf>>,
    /// Who is in front is being asked: the program, once it is known, and who
    /// says the rest. `None` for the window: that is still to come.
    /// `unsaid`: that took long, and it is asked again only then.
    unsaid: Option<Instant>,
    fronts: Option<(u32, std::sync::mpsc::Receiver<(u32, Option<Option<u64>>)>)>,
    /// Programs that did not say which windows they have, and when.
    mute: HashMap<u32, Instant>,
    /// When what was handed to a window last began and ended: the system
    /// counts it among what the person did.
    posted: std::cell::RefCell<Vec<(Instant, Instant)>>,
    /// Programs that were told to name what their pages hold.
    woken: HashSet<u32>,
    /// When they themselves last did something, and pressed a button.
    heard: [Option<Instant>; 2],
    /// The drawn pointer; the outer none: not tried yet.
    cursor: Option<Option<cursor::Cursor>>,
    /// Where a pointer of its own was left, there.
    beside: Point,
    own: Vec<u32>,
    /// What is posted here is marked with this.
    mark: i64,
    /// The person's keys go their own way while a list is open.
    pass: Option<pass::Pass>,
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

/// How long every question to a program may take from here on.
fn patient(seconds: f32) {
    if let Some(all) = Cf::own(unsafe { AXUIElementCreateSystemWide() }) {
        unsafe { AXUIElementSetMessagingTimeout(all.0, seconds) };
    }
}

/// The menus of a program that are still to be read, by name, and what those
/// held that are read.
#[derive(Default)]
struct Bar {
    left: Vec<(String, Cf)>,
    got: Vec<Node>,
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

/// A control tells what lies in it along with what it is.
impl Ask for Mac {
    type El = Cf;

    fn each(&mut self, els: &[Cf], until: Instant) -> Vec<Option<Node>> {
        els.iter()
            .map(|e| {
                if Instant::now() >= until {
                    return None;
                }
                let (n, kids) = self.read(e, 0)?;
                self.kids.insert(n.id.clone(), kids);
                Some(n)
            })
            .collect()
    }

    fn below(&mut self, of: &[(Cf, Node)], until: Instant) -> Vec<Option<Vec<Kid<Cf>>>> {
        of.iter()
            .map(|(e, n)| {
                let kids = match self.kids.remove(&n.id) {
                    Some(k) => k,
                    None if Instant::now() < until => self.read(e, 0)?.1,
                    None => return None,
                };
                Some(kids.into_iter().map(|k| Kid { id: self.number(&k).to_string(), el: k, is: Is::There }).collect())
            })
            .collect()
    }

    fn shut(&self, n: &Node, _: bool) -> bool {
        n.role == "scroll bar" || n.role == "menu" && n.rect.empty()
    }

    fn clips(&self, n: &Node) -> bool {
        matches!(n.role.as_str(), "table" | "tree" | "list" | "pane")
    }

    /// What a web page's list holds is no menu.
    fn fit(&self, n: &mut Node, parent: Option<&Node>, _: Option<Rect>) {
        if n.role == "menu item" && parent.is_some_and(|p| matches!(p.role.as_str(), "list" | "combo box")) {
            n.role = "list item".into();
        }
    }
}

impl Mac {
    /// Tell the one who outlives Meccha what is held down now: a key before
    /// it is pressed, and after it is let go. A button that went to one
    /// window alone counts once it is moved: a click is over sooner.
    fn owe(&mut self) {
        let mut all: Vec<Step> = Vec::new();
        all.extend(self.held.iter().map(|key| Step::Press { key: key.clone() }));
        self.dragged &= !self.down.is_empty();
        if self.to.is_none() || self.dragged {
            all.extend(self.down.iter().map(|(button, count)| Step::Down { button: *button, count: *count }));
        }
        let (window, at) = (self.to.map_or(0, |t| t.1), (self.at.x as i32, self.at.y as i32));
        if !all.is_empty() {
            self.keeper.get_or_insert_with(crate::keeper::Keeper::start);
        }
        if let Some(Some(keeper)) = &mut self.keeper {
            keeper.holds(window, at, &all);
        }
    }

    pub fn open() -> Result<Mac> {
        patient(ANSWER);
        let names: Vec<Cf> = ASKED.iter().map(|n| Cf::string(n)).collect();
        static COUNT: AtomicU32 = AtomicU32::new(1);
        let mark = (std::process::id() as i64) << 16 | COUNT.fetch_add(1, Ordering::Relaxed) as i64 & 0xFFFF;
        Ok(Mac { names: Cf::array(&names), els: HashMap::new(), by_id: HashMap::new(), next: 0, hidden: (None, Vec::new()), down: Vec::new(), held: Vec::new(), mine: Default::default(), keeper: None, at: Point::default(), to: None, clicked: None, entries: HashMap::new(), menus: HashMap::new(), folds: HashMap::new(), unfolded: HashMap::new(), mute: HashMap::new(), natives: HashMap::new(), modal: HashMap::new(), hints: Vec::new(), deaf: HashSet::new(), sweeps: HashMap::new(), bars: HashMap::new(), kids: HashMap::new(), fronts: None, unsaid: None, posted: Default::default(), dragged: false, woken: HashSet::new(), heard: [None; 2], cursor: None, beside: Point::default(), own: own(), mark, pass: None })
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
                n.number = number.filter(|_| n.role != "progress bar");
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
        // A table's rows are its children; of very many only those in view
        // are taken.
        let mut kids = get("AXChildren").map(Cf::list).unwrap_or_default();
        if kids.len() > KIDS {
            if let Some(seen) = get("AXVisibleRows").map(Cf::list).filter(|v| !v.is_empty()) {
                kids = seen;
            }
            kids.truncate(KIDS);
        }
        // Entries of web pages carry their words as a value, or in a text of
        // their own.
        if n.name.is_empty() && raw == "AXMenuItem" {
            n.name = value.and_then(Cf::text).filter(|v| !v.is_empty()).or_else(|| kids.iter().take(3).find_map(|k| attribute(k, "AXValue").or_else(|| attribute(k, "AXTitle"))?.text().filter(|t| !t.is_empty()))).unwrap_or_default();
        }
        Some((n, kids))
    }

    /// Whether a program did not answer just now.
    fn hangs(&self, pid: u32) -> bool {
        self.deaf.contains(&pid) || self.mute.get(&pid).is_some_and(|at| at.elapsed() < Duration::from_secs(5))
    }

    /// The windows a program names. One that hangs is not waited for at every
    /// look at the desktop.
    fn named(&mut self, pid: u32) -> Vec<Cf> {
        if self.hangs(pid) {
            return Vec::new();
        }
        let Some(a) = app(pid) else { return Vec::new() };
        unsafe { AXUIElementSetMessagingTimeout(a.0, 0.5) };
        let began = Instant::now();
        let all = attribute(&a, "AXWindows");
        if all.is_none() && began.elapsed() > Duration::from_millis(400) {
            self.mute.insert(pid, Instant::now());
        } else {
            self.mute.remove(&pid);
        }
        all.map(|l| l.list()).unwrap_or_default()
    }

    /// The window as the Accessibility API knows it.
    fn element(&self, w: &Window) -> Option<Cf> {
        let all = attribute(&app(w.pid)?, "AXWindows")?.list();
        all.iter().find(|e| number_of(e) == Some(w.id)).or_else(|| all.iter().find(|e| attribute(e, "AXPosition").and_then(|p| p.point(1)).zip(attribute(e, "AXSize").and_then(|p| p.point(2))).is_some_and(|(a, s)| rect(a, s) == w.rect))).cloned()
    }

    fn found(&mut self, id: u64) -> Result<(Window, Cf)> {
        self.trusted()?;
        let w = self.there(id)?;
        let e = if self.deaf.contains(&w.pid) && !self.answers(w.pid) { None } else { self.element(&w) };
        match e {
            Some(e) => {
                self.wake(w.pid);
                Ok((w, e))
            }
            None if self.answers(w.pid) => Err("macOS does not say what this window is".into()),
            None => Err(format!("{} does not answer when it is asked for its controls: it is busy, or waits for an answer to a question of its own. Look with screenshot, and click or press keys there by x and y", w.program)),
        }
    }

    /// Chrome, Electron and all that is made of them name what a page holds
    /// only when they are told so.
    fn wake(&mut self, pid: u32) {
        if self.woken.contains(&pid) || *self.natives.entry(pid).or_insert_with(|| native(pid)) {
            return;
        }
        self.woken.insert(pid);
        let Some(app) = app(pid) else { return };
        if put(&app, "AXManualAccessibility", &truth(true)) == 0 || put(&app, "AXEnhancedUserInterface", &truth(true)) == 0 {
            // It does so in a moment.
            std::thread::sleep(Duration::from_millis(400));
        }
    }

    fn there(&mut self, id: u64) -> Result<Window> {
        self.windows()?.into_iter().find(|w| w.id == id).ok_or_else(|| "that window is closed".into())
    }

    /// Whether a program says anything of itself; asked with little patience.
    fn answers(&mut self, pid: u32) -> bool {
        let Some(a) = app(pid) else { return false };
        unsafe { AXUIElementSetMessagingTimeout(a.0, 0.25) };
        let is = attribute(&a, "AXRole").is_some();
        if is {
            self.deaf.remove(&pid);
            self.mute.remove(&pid);
        } else {
            self.deaf.insert(pid);
        }
        is
    }

    /// A mouse event at the place the pointer is at now.
    fn mouse(&self, kind: u32, button: u32, clicks: u8) -> Ptr {
        let e = match self.to {
            Some((_, window, frame)) => window_event(kind, self.at, clicks, window, frame).inspect(|e| into_window(e, self.at, window, frame)),
            None => None,
        };
        let e = match e {
            Some(e) => {
                let p = e.0;
                std::mem::forget(e);
                p
            }
            None => unsafe { CGEventCreateMouseEvent(std::ptr::null(), kind, self.at, button) },
        };
        if !e.is_null() {
            unsafe {
                if clicks > 0 {
                    CGEventSetIntegerValueField(e, 1, clicks.into());
                }
                CGEventSetIntegerValueField(e, 3, button.into());
            }
        }
        e
    }

    /// Press a button as a click handed to its window. The other way, asking
    /// the button itself, leaves a program that then puts a question without
    /// a word until it is answered. `false`: it has to be asked all the same.
    fn pushed(&mut self, e: &Cf) -> bool {
        if attribute(e, "AXRole").and_then(|r| r.text()).as_deref() != Some("AXButton") || attribute(e, "AXSubrole").is_some_and(|s| s.text().is_some_and(|s| s.contains("Close") || s.contains("Zoom") || s.contains("Minimize") || s.contains("FullScreen"))) {
            return false;
        }
        let mut pid = 0;
        unsafe { AXUIElementGetPid(e.0, &mut pid) };
        let pid = pid as u32;
        if !*self.natives.entry(pid).or_insert_with(|| native(pid)) || symbol("CGEventSetWindowLocation").is_none() {
            return false;
        }
        let Some(window) = attribute(e, "AXWindow").as_ref().and_then(number_of) else { return false };
        let place = |e: &Cf| attribute(e, "AXPosition").and_then(|v| v.point(1)).zip(attribute(e, "AXSize").and_then(|v| v.point(2))).map(|(a, s)| rect(a, s));
        let Some(mut r) = place(e) else { return false };
        if let Some((pane, ..)) = self.pane(e) {
            let (x, y) = r.center();
            if !pane.holds(x, y) {
                self.bring(e);
                r = place(e).unwrap_or(r);
            }
            r = r.meet(&pane);
        }
        let Ok(w) = self.there(window) else { return false };
        let (x, y) = r.center();
        if r.empty() || w.minimised || !w.rect.holds(x, y) {
            return false;
        }
        // Whatever lies over it there in its own window would get the click.
        let top = app(pid).and_then(|a| {
            let mut out = std::ptr::null();
            let r = unsafe { AXUIElementCopyElementAtPosition(a.0, x as f32, y as f32, &mut out) };
            Cf::own(out).filter(|_| r == 0)
        });
        // Another program's window lies over it: then only the program's own
        // windows count.
        let mut found = top.is_none() && self.windows().is_ok_and(|all| all.iter().find(|w| w.pid == pid && w.rect.holds(x, y)).is_some_and(|w| w.id == window));
        let mut up = top;
        for _ in 0..6 {
            let Some(t) = up else { break };
            if unsafe { CFEqual(t.0, e.0) } != 0 {
                found = true;
                break;
            }
            up = attribute(&t, "AXParent");
        }
        let left = Button::Left;
        found && self.deliver(window, None, &[Step::Move { x, y }, Step::Down { button: left, count: 1 }, Step::Up { button: left, count: 1 }]).is_ok()
    }

    /// The entries of a closed menu, with what leads to them. To read a menu
    /// is to open it for its program, which then fills it: Chrome asks the
    /// system for all there is to share with, and hangs when that hangs. So
    /// the menus within it stay shut until one is wanted.
    fn below(&mut self, menu: &Cf, pid: u32, path: &str, end: Instant, out: &mut Vec<Node>) {
        let Some((_, items)) = self.read(menu, 1) else { return };
        for i in items {
            if Instant::now() > end {
                return;
            }
            let Some((mut n, menus)) = self.read(&i, 1) else { continue };
            if n.name.trim().is_empty() {
                continue;
            }
            let path = format!("{path} > {}", n.name);
            (n.help, n.name) = (std::mem::take(&mut n.name), path.clone());
            (n.rect, n.away) = (Rect::default(), true);
            let id = self.number(&i);
            if menus.is_empty() {
                self.folds.remove(&id);
            } else {
                n.open = Some(false);
                self.folds.insert(id, (pid, path.clone(), menus));
            }
            self.entries.insert(id, path);
            out.push(n);
        }
    }

    fn post(&self, e: Ptr, flags: bool) -> Result<()> {
        let e = Cf::own(e).ok_or("macOS did not make the input")?;
        unsafe {
            CGEventSetIntegerValueField(e.0, MARK, self.mark);
            if flags {
                CGEventSetFlags(e.0, self.held.iter().map(|k| flag(k)).fold(0, |a, b| a | b));
            }
            match self.to {
                Some((pid, window, _)) => {
                    // The window under the pointer, and the one that takes it.
                    CGEventSetIntegerValueField(e.0, 91, window as i64);
                    CGEventSetIntegerValueField(e.0, 92, window as i64);
                    let began = Instant::now();
                    CGEventPostToPid(pid as i32, e.0);
                    let mut all = self.posted.borrow_mut();
                    match all.last_mut().filter(|p| p.1.elapsed() < Duration::from_millis(50)) {
                        Some(p) => p.1 = Instant::now(),
                        None => {
                            all.retain(|p| p.1.elapsed() < Duration::from_secs(30));
                            all.push((began, Instant::now()));
                        }
                    }
                }
                None => CGEventPost(0, e.0),
            }
        }
        // Events sent at once are at times taken together.
        std::thread::sleep(Duration::from_millis(1));
        Ok(())
    }

    /// Select all in the field of the program worked in: a program that is not
    /// in front does nothing with the keys of its menus.
    fn select_all(&self) -> bool {
        let Some(e) = self.to.and_then(|to| app(to.0)).and_then(|a| attribute(&a, "AXFocusedUIElement")) else { return false };
        let Some(n) = attribute(&e, "AXNumberOfCharacters").and_then(|n| n.real()) else { return false };
        let all: [isize; 2] = [0, n as isize];
        // A range: where it begins and how long it is.
        Cf::own(unsafe { AXValueCreate(4, all.as_ptr() as Ptr) }).is_some_and(|v| put(&e, "AXSelectedTextRange", &v) == 0)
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
            if down {
                self.mine.down(at);
            }
            let done = self.post(e, !shifted);
            if !down {
                self.mine.up(at);
            }
            done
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

    /// While the program in front hangs, macOS itself waits for it. So a thread
    /// of its own asks, one at a time, and what takes longer is not waited for:
    /// then the uppermost window counts, or of a known program its upper one.
    /// Waiting takes no more than a tenth of the time.
    fn front(&mut self) -> (u32, Option<u64>) {
        // As long as a list is open macOS names the program it is of.
        if let Some(p) = &self.pass {
            return p.theirs;
        }
        if self.unsaid.is_some_and(|again| Instant::now() < again) {
            return (0, None);
        }
        let fresh = self.fronts.is_none();
        let (pid, hear) = self.fronts.get_or_insert_with(|| {
            let (say, hear) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let app = Cf::own(unsafe { AXUIElementCreateSystemWide() }).and_then(|all| attribute(&all, "AXFocusedApplication"));
                let Some(app) = app else {
                    let _ = say.send((0, Some(None)));
                    return;
                };
                let mut pid = 0;
                unsafe { AXUIElementGetPid(app.0, &mut pid) };
                let _ = say.send((pid as u32, None));
                unsafe { AXUIElementSetMessagingTimeout(app.0, 0.5) };
                let _ = say.send((pid as u32, Some(attribute(&app, "AXFocusedWindow").as_ref().and_then(number_of))));
            });
            (0, hear)
        });
        let end = Instant::now() + if fresh { FRONT } else { Duration::ZERO };
        loop {
            match hear.recv_timeout(end.saturating_duration_since(Instant::now())) {
                Ok((known, None)) => *pid = known,
                Ok((known, Some(window))) => {
                    self.fronts = None;
                    if fresh {
                        return (known, window);
                    }
                    // It came between two looks, and is of a while ago.
                    self.unsaid = Some(Instant::now() + FRONT * 9);
                    return (0, None);
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => return (*pid, None),
                Err(_) => {
                    self.fronts = None;
                    return (0, None);
                }
            }
        }
    }
}

/// The size of the main screen.
fn screen_area() -> i64 {
    let b = unsafe { CGDisplayBounds(CGMainDisplayID()) };
    rect(b.at, b.size).area()
}

/// Whatever ends the work here: nothing stays held.
impl Drop for Mac {
    fn drop(&mut self) {
        self.release();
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
        let began = Instant::now();
        // On the screen, without the desktop's own.
        let all = Cf::own(unsafe { CGWindowListCopyWindowInfo(1 | 16, 0) }).ok_or("macOS does not list its windows")?;
        let (front_pid, front_window) = self.front();
        let fronted = began.elapsed();
        self.hints.clear();
        let mut out: Vec<Window> = Vec::new();
        let mut titles: HashMap<u32, HashMap<u64, String>> = HashMap::new();
        let mut asks: Vec<(u32, u64)> = Vec::new();
        for d in all.list() {
            let n = |k: &str| d.at(k).and_then(|v| v.real()).unwrap_or(0.0);
            let layer = n("kCGWindowLayer") as i64;
            // Menus and dropdown lists; everything else above is the system's.
            let popup = layer == 101;
            // Hints and notices lie above; the Dock (20), the menu bar (24) and
            // what is in it (25) are always there.
            let hint = (9..1_000).contains(&layer) && !matches!(layer, 20 | 24 | 25 | 101);
            if !(popup || hint || (0..=8).contains(&layer)) || n("kCGWindowAlpha") <= 0.01 {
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
            if self.cursor.iter().flatten().any(|c| c.pid() == pid) || d.at("kCGWindowName").and_then(|v| v.text()).as_deref() == Some(cursor::NAME) {
                continue;
            }
            let program = d.at("kCGWindowOwnerName").and_then(|v| v.text()).unwrap_or_default();
            if hint {
                // One that lies over the whole screen shows nothing by itself.
                if place.area() * 3 < screen_area() {
                    self.hints.push(Window { id, title: d.at("kCGWindowName").and_then(|v| v.text()).unwrap_or_default(), program, file: file_of(pid), pid, rect: place, popup: true, ..Window::default() });
                }
                continue;
            }
            let mut title = d.at("kCGWindowName").and_then(|v| v.text()).unwrap_or_default();
            if title.is_empty() && !popup && !self.deaf.contains(&pid) {
                // Told only to who may see the screen; the program tells it too.
                title = titles.entry(pid).or_insert_with(|| self.named(pid).iter().filter_map(|w| Some((number_of(w)?, attribute(w, "AXTitle")?.text()?))).collect()).get(&id).cloned().unwrap_or_default();
            }
            let front = !popup && pid == front_pid && front_window.is_none_or(|w| w == id) && !out.iter().any(|w| w.front);
            // A question that has to be answered first lies on a level of its own.
            if layer == 8 {
                asks.push((pid, id));
            }
            out.push(Window { id, title, program, file: file_of(pid), pid, rect: place, front, popup, sealed: d.at("kCGWindowSharingState").and_then(|v| v.real()) == Some(0.0), ..Window::default() });
        }
        // Others say so of themselves, or leave no way out but an answer.
        self.modal.retain(|id, _| out.iter().any(|w| w.id == *id));
        let several = |w: &Window| !w.popup && out.iter().any(|o| !o.popup && o.pid == w.pid && o.id != w.id);
        let mut new: Vec<u32> = out.iter().filter(|w| several(w) && self.modal.get(&w.id).is_none_or(|m| m.1 > 0) && !self.deaf.contains(&w.pid)).map(|w| w.pid).collect();
        new.dedup();
        for w in out.iter().filter(|w| new.contains(&w.pid)) {
            let known = self.modal.entry(w.id).or_insert((false, 4));
            known.1 = known.1.saturating_sub(1);
        }
        for pid in new {
            for e in self.named(pid) {
                let Some(id) = number_of(&e) else { continue };
                let is = |k: &str| attribute(&e, k).is_some_and(|v| v.yes());
                let shut = || attribute(&e, "AXSubrole").and_then(|s| s.text()).as_deref() == Some("AXDialog") && attribute(&e, "AXCloseButton").is_none() && attribute(&e, "AXMinimizeButton").is_none();
                self.modal.insert(id, (is("AXModal") || shut(), 0));
            }
        }
        asks.extend(out.iter().filter(|w| several(w) && self.modal.get(&w.id).is_some_and(|m| m.0)).map(|w| (w.pid, w.id)));
        for w in out.iter_mut().filter(|w| !w.popup) {
            w.blocked = asks.iter().any(|a| a.0 == w.pid) && !asks.iter().any(|a| a.1 == w.id);
        }
        if !out.iter().any(|w| w.front) {
            if let Some(w) = out.iter_mut().find(|w| !w.popup && (front_pid == 0 || w.pid == front_pid)) {
                w.front = true;
            }
        }
        if self.hidden.0.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
            let looks = Instant::now();
            let mut away = Vec::new();
            let mut pids: Vec<(u32, String)> = Cf::own(unsafe { CGWindowListCopyWindowInfo(0, 0) }).map(|l| l.list().iter().filter(|d| d.at("kCGWindowLayer").and_then(|v| v.real()) == Some(0.0)).filter_map(|d| Some((d.at("kCGWindowOwnerPID")?.real()? as u32, d.at("kCGWindowOwnerName")?.text()?))).collect()).unwrap_or_default();
            pids.sort();
            pids.dedup();
            for (pid, program) in pids {
                // Of one that hangs, what was known.
                if self.hangs(pid) {
                    away.extend(self.hidden.1.iter().filter(|w| w.pid == pid).cloned());
                    continue;
                }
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
            // Where that takes long it is done less often.
            self.hidden = (Some(Instant::now() + looks.elapsed() * 10), away);
        }
        if began.elapsed() > Duration::from_millis(400) && std::env::var_os("MECCHA_DESK_TEST").is_some() {
            println!("    . the list of windows took {} ms, of it who is in front {}", began.elapsed().as_millis(), fronted.as_millis());
        }
        let more: Vec<Window> = self.hidden.1.iter().filter(|h| !out.iter().any(|w| w.id == h.id)).cloned().collect();
        out.extend(more);
        Ok(out)
    }

    fn tree(&mut self, window: u64, most: usize) -> Result<Tree> {
        let (w, e) = self.found(window)?;
        if self.by_id.len() > 60_000 {
            self.els.clear();
            self.by_id.clear();
            self.sweeps.clear();
            self.kids.clear();
            self.bars.clear();
            self.folds.clear();
            self.unfolded.clear();
            self.menus.clear();
        }
        if self.sweeps.len() > 12 {
            self.sweeps.clear();
        }
        let root = self.number(&e);
        let mut sweep = self.sweeps.remove(&window).map(|s| s.1).filter(|s| s.root() == root.to_string()).unwrap_or_else(|| Sweep::new(root.to_string(), e));
        patient(QUICK);
        let mut out = if sweep.look(self, w.rect, Instant::now() + SOON) { sweep.tree(self, most) } else { Tree { cut: true, ..Tree::default() } };
        self.sweeps.insert(window, (w.pid, sweep));
        // The menus of its program are at the top of the screen.
        let mut closed = Vec::new();
        if let Some(bar) = app(w.pid).and_then(|a| attribute(&a, "AXMenuBar")) {
            if let Some((n, items)) = self.read(&bar, 0) {
                out.nodes.push(n);
                for i in items.iter().skip(1) {
                    let Some((mut n, menus)) = self.read(i, 1) else { continue };
                    let open = attribute(i, "AXSelected").is_some_and(|s| s.yes());
                    n.open = Some(open);
                    if open {
                        out.nodes.push(n);
                        for m in menus {
                            // An open one is all in view.
                            let mut below = Sweep::new(self.number(&m).to_string(), m);
                            if below.look(self, Rect::default(), Instant::now() + SOON) {
                                out.nodes.extend(below.tree(self, most).nodes.into_iter().map(|n| Node { depth: n.depth + 2, ..n }));
                            }
                        }
                    } else {
                        closed.push((n.name.clone(), menus));
                        out.nodes.push(n);
                    }
                }
            }
        }
        // They seldom change; whether one can be used is asked when it is.
        // That takes a second in some, so it is done between the calls.
        patient(ANSWER);
        if self.menus.get(&w.pid).is_none_or(|(t, _)| t.elapsed() > Duration::from_secs(20)) && !self.bars.contains_key(&w.pid) {
            let left = closed.into_iter().rev().flat_map(|(name, menus)| menus.into_iter().map(move |m| (name.clone(), m))).collect();
            self.bars.insert(w.pid, Bar { left, got: Vec::new() });
        }
        match self.menus.get(&w.pid) {
            Some((_, all)) => out.nodes.extend(all.iter().cloned()),
            None => out.rest += self.bars.get(&w.pid).map_or(0, |b| b.left.len()),
        }
        out.nodes.extend(self.unfolded.iter().filter(|((pid, _), _)| *pid == w.pid).flat_map(|(_, all)| all.iter().cloned()));
        Ok(out)
    }

    fn more(&mut self, window: u64, most: Duration) -> Result<usize> {
        let end = Instant::now() + most;
        let Some((pid, mut sweep)) = self.sweeps.remove(&window) else { return Ok(0) };
        patient(QUICK);
        // The menus first: they are few, and everything is in them.
        let mut left = 0;
        if let Some(mut bar) = self.bars.remove(&pid) {
            while Instant::now() < end {
                let Some((name, menu)) = bar.left.pop() else { break };
                self.below(&menu, pid, &name, end + Duration::from_millis(300), &mut bar.got);
            }
            left = bar.left.len();
            if left > 0 {
                self.bars.insert(pid, bar);
            } else {
                self.menus.insert(pid, (Instant::now(), bar.got));
            }
        }
        if left == 0 {
            left = sweep.more(self, end);
        }
        patient(ANSWER);
        self.sweeps.insert(window, (pid, sweep));
        Ok(left)
    }

    fn unfold(&mut self, id: &str) -> Result<bool> {
        let Some((pid, path, menus)) = id.parse().ok().and_then(|id: u64| self.folds.get(&id)).cloned() else { return Ok(false) };
        let (mut all, end) = (Vec::new(), Instant::now() + Duration::from_millis(1_500));
        for m in &menus {
            unsafe { AXUIElementSetMessagingTimeout(m.0, 1.5) };
            self.below(m, pid, &path, end, &mut all);
        }
        if all.is_empty() && !self.answers(pid) {
            return Err(format!("the program stopped answering when it was asked what \"{path}\" holds: it may come back in a while. Go on another way, and look with screenshot"));
        }
        self.unfolded.insert((pid, path), all);
        Ok(true)
    }

    fn trouble(&mut self) -> Option<String> {
        SLOW.swap(false, Ordering::SeqCst).then(|| "macOS did not give a picture of the screen in time (its service for that hangs): it is taken another way, which is slower, until it answers again.".into())
    }

    fn node(&mut self, id: &str) -> Result<Option<Node>> {
        let Some(e) = id.parse().ok().and_then(|id: u64| self.by_id.get(&id)).cloned() else { return Ok(None) };
        let Some((mut n, _)) = self.read(&e, 0) else { return Ok(None) };
        if let Some(path) = self.entries.get(&id.parse().unwrap_or(0)) {
            (n.help, n.name) = (std::mem::take(&mut n.name), path.clone());
            (n.rect, n.away) = (Rect::default(), true);
            if self.folds.contains_key(&id.parse().unwrap_or(0)) {
                n.open = Some(false);
            }
            return Ok(Some(n));
        }
        if n.role == "menu item" && attribute(&e, "AXRole").and_then(|r| r.text()).as_deref() == Some("AXMenuBarItem") {
            n.open = Some(attribute(&e, "AXSelected").is_some_and(|s| s.yes()));
        }
        // In view: inside the window, and inside what scrolls around it.
        let mut up = attribute(&e, "AXParent");
        for _ in 0..40 {
            let Some(p) = up else { break };
            let kind = attribute(&p, "AXRole").and_then(|r| r.text()).unwrap_or_default();
            if matches!(kind.as_str(), "AXScrollArea" | "AXWindow") {
                if let (Some(a), Some(s)) = (attribute(&p, "AXPosition").and_then(|v| v.point(1)), attribute(&p, "AXSize").and_then(|v| v.point(2))) {
                    n.away |= !n.rect.empty() && crate::sweep::past(&n, &rect(a, s));
                }
            }
            if matches!(kind.as_str(), "AXWindow" | "AXMenu" | "AXApplication") {
                break;
            }
            up = attribute(&p, "AXParent");
        }
        Ok(Some(n))
    }

    fn under(&mut self, window: u64, x: i32, y: i32, until: &str) -> Result<Option<Vec<Node>>> {
        let pid = self.there(window)?.pid;
        let mut at = app(pid).and_then(|a| {
            let mut out = std::ptr::null();
            let r = unsafe { AXUIElementCopyElementAtPosition(a.0, x as f32, y as f32, &mut out) };
            Cf::own(out).filter(|_| r == 0)
        });
        // Another window of that program may lie over it.
        if at.as_ref().is_none_or(|e| attribute(e, "AXWindow").as_ref().and_then(number_of).is_none_or(|w| w != window)) {
            return Ok(None);
        }
        let mut out = Vec::new();
        for _ in 0..24 {
            let Some(e) = at else { break };
            let Some((n, _)) = self.read(&e, 0) else { break };
            let last = n.id == until || n.role == "window";
            out.push(n);
            if last {
                break;
            }
            at = attribute(&e, "AXParent");
        }
        Ok((!out.is_empty()).then_some(out))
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
            Act::Press if self.pushed(&e) => true,
            Act::Press | Act::Toggle => {
                // It answers when all it leads to is done; that may be the
                // person's answer to a question.
                unsafe { AXUIElementSetMessagingTimeout(e.0, 0.8) };
                let r = perform(&e, "AXPress");
                unsafe { AXUIElementSetMessagingTimeout(e.0, 0.0) };
                if r == BUSY {
                    let mut pid = 0;
                    unsafe { AXUIElementGetPid(e.0, &mut pid) };
                    self.answers(pid as u32);
                }
                done(r)
            }
            Act::Open(open) => {
                // An open list is a menu inside, and it is this that shuts.
                let role = |e: &Cf| attribute(e, "AXRole").and_then(|r| r.text());
                let menu = || attribute(&e, "AXChildren").filter(|_| role(&e).as_deref() != Some("AXMenuBarItem")).and_then(|c| c.list().into_iter().find(|c| role(c).as_deref() == Some("AXMenu")));
                if let Some(menu) = (!*open).then(menu).flatten() {
                    let done = done(perform(&menu, "AXCancel"));
                    let end = Instant::now() + Duration::from_millis(500);
                    while done && role(&menu).is_some() && Instant::now() < end {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    return Ok(done);
                }
                let is = attribute(&e, "AXExpanded").map(|v| v.yes());
                is == Some(*open) || is.is_some() && put(&e, "AXExpanded", &truth(*open)) == 0 || done(perform(&e, if *open { "AXPress" } else { "AXCancel" }))
            }
            Act::Select => put(&e, "AXSelected", &truth(true)) == 0,
            Act::Show => perform(&e, "AXScrollToVisible") == 0 || self.bring(&e),
            Act::Mark | Act::Write(_) | Act::Bring(_) => false,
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
        by_program(&[&format!("-R{},{},{},{}", area.x, area.y, area.w, area.h)])
    }

    fn notices(&mut self) -> Result<Vec<Window>> {
        Ok(self.hints.clone())
    }

    fn portrait(&mut self, window: u64) -> Result<Option<Picture>> {
        self.sees()?;
        // Only this window, without its shadow.
        match image(Rect::default(), 8, window as u32, 1) {
            // Not a window that has none: the way to it hangs.
            None if SHOTS.hangs() => by_program(&["-o", &format!("-l{window}")]).map(Some),
            p => Ok(p),
        }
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
        let last = |kinds: &[u32]| {
            let ago = kinds.iter().map(|k| unsafe { CGEventSourceSecondsSinceLastEventType(1, *k) }).fold(1e6, f64::min);
            Instant::now().checked_sub(Duration::from_secs_f64(ago.max(0.0)))
        };
        // It is counted when the program gets it, which may be a while later.
        // Whoever goes on typing or pointing is heard right after that.
        let (near, late) = (Duration::from_millis(30), Duration::from_millis(500));
        for (heard, at) in self.heard.iter_mut().zip([last(&[u32::MAX]), last(&[1, 3])]) {
            // The last press may be of an earlier turn than the last key.
            let ours = at.is_some_and(|at| self.posted.borrow().iter().any(|(began, ended)| at + near >= *began && at <= *ended + late));
            if !ours {
                *heard = at;
            }
        }
        let [idle, pressed] = self.heard.map(|h| Some(h.map_or(86_400_000, |h| h.elapsed().as_millis() as u64)));
        // Any other key that is let go takes Shift and its like with it here:
        // that one of Meccha's is up says nothing of the person.
        let held: Vec<u16> = self.held.iter().filter(|k| flag(k) != 0).filter_map(|k| code(k)).collect();
        let down = |key: u16| held.contains(&key) || unsafe { CGEventSourceKeyState(1, key) };
        // Neither Caps Lock nor fn. What is posted is known a while later.
        let key = Some(self.mine.other((0..127).filter(|k| !matches!(k, 57 | 63)), late, down));
        Ok(Person { window, idle, pressed, key, theirs: None, stop: down(53) && (down(59) || down(62)) && (down(58) || down(61)) && (down(56) || down(60)) })
    }

    /// While a menu is open every key goes to it.
    fn grabs(&mut self, id: &str) -> Result<bool> {
        let began = Instant::now();
        let kind = id.parse().ok().and_then(|id: u64| self.by_id.get(&id)).and_then(|e| attribute(e, "AXRole")).and_then(|r| r.text());
        // Not known is not no: what is pressed there would open later.
        if kind.is_none() && began.elapsed() > Duration::from_millis(400) {
            return Err("that program does not answer now, so nothing was done there. Look with screenshot, or try again in a moment".into());
        }
        Ok(matches!(kind.as_deref(), Some("AXPopUpButton" | "AXMenuButton" | "AXMenuBarItem")))
    }

    fn leave_keys(&mut self, opens: Option<u64>) -> Result<bool> {
        let Some(window) = opens else {
            self.pass = None;
            return Ok(true);
        };
        let ours = self.there(window)?.pid;
        self.pass = None;
        let (theirs, at) = match self.front() {
            (0, _) => self.windows()?.iter().find(|w| w.front).map_or((0, None), |w| (w.pid, Some(w.id))),
            known => known,
        };
        // Within one program both go the same way.
        if theirs == 0 || theirs == ours || self.trusted().is_err() {
            return Ok(false);
        }
        self.pass = pass::Pass::start(theirs, at, self.mark);
        Ok(self.pass.is_some())
    }

    /// An event posted to a program is lost without a word when it does not
    /// like it.
    fn sure(&self) -> bool {
        false
    }

    fn takes(&mut self, window: u64, node: Option<&str>, step: &Step) -> Result<Sent> {
        if let Step::MoveBy { .. } = step {
            return Ok(Sent::No);
        }
        let w = self.there(window)?;
        let native = *self.natives.entry(w.pid).or_insert_with(|| native(w.pid));
        let kind = if native && symbol("CGEventSetWindowLocation").is_some() { Sent::Yes } else { Sent::Perhaps };
        // Browser engines spend a click on a window that is not in use on
        // looking at it.
        if !native && matches!(step, Step::Down { .. } | Step::Up { .. }) && self.front().0 != w.pid {
            return Ok(Sent::No);
        }
        // A view may do the same: by itself it takes no click in a window that
        // is not in use (`acceptsFirstMouse`).
        if matches!(step, Step::Down { .. }) && self.front().0 != w.pid {
            return Ok(Sent::Perhaps);
        }
        if matches!(step, Step::Move { .. } | Step::Down { .. } | Step::Up { .. } | Step::Wheel { .. }) {
            return Ok(kind);
        }
        // Keys reach a program, and there what has them in the window it was
        // last clicked in. Nothing is put in front for it: that would take
        // the person's keyboard.
        let clicked = self.clicked.filter(|c| c.0 == window);
        let app = app(w.pid);
        let field = app.as_ref().and_then(|a| attribute(a, "AXFocusedUIElement"));
        let there = app.as_ref().and_then(|a| attribute(a, "AXFocusedWindow")).as_ref().and_then(number_of) == Some(window);
        if let Some(id) = node.and_then(|id| id.parse::<u64>().ok()) {
            let Some(want) = self.by_id.get(&id).cloned() else { return Ok(Sent::No) };
            if there && field.as_ref().is_some_and(|f| unsafe { CFEqual(f.0, want.0) } != 0) {
                return Ok(Sent::Perhaps);
            }
            let place = attribute(&want, "AXPosition").and_then(|v| v.point(1)).zip(attribute(&want, "AXSize").and_then(|v| v.point(2))).map(|(a, s)| rect(a, s)).unwrap_or_default();
            return Ok(if clicked.is_some_and(|(_, x, y)| place.holds(x, y)) { Sent::Perhaps } else { Sent::No });
        }
        if field.and_then(|f| self.read(&f, 0)).is_some_and(|n| n.0.secret) {
            return Err("the keyboard is in a password field, and only the person types there. Ask them to fill it in, then go on".into());
        }
        Ok(if there || clicked.is_some() { Sent::Perhaps } else { Sent::No })
    }

    fn cursor(&mut self, at: Option<(i32, i32)>, window: u64) {
        if at.is_none() && self.cursor.is_none() {
            return;
        }
        let one = self.cursor.get_or_insert_with(cursor::Cursor::start);
        // One that ended is started again the next time.
        if one.as_mut().is_some_and(|c| !c.go(at, window)) {
            self.cursor = None;
        }
    }

    fn deliver(&mut self, window: u64, _: Option<&str>, steps: &[Step]) -> Result<()> {
        self.to = match self.to {
            Some(to) if to.1 == window => Some(to),
            _ => {
                let w = self.there(window)?;
                Some((w.pid, window, w.rect))
            }
        };
        let done = self.input(steps);
        self.beside = self.at;
        if steps.iter().any(|s| matches!(s, Step::Down { .. })) {
            self.clicked = Some((window, self.at.x as i32, self.at.y as i32));
        }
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
                    if self.to.is_some() && !self.down.is_empty() && !self.dragged {
                        // Where it went down.
                        self.dragged = true;
                        self.owe();
                    }
                    self.at = Point { x: *x as f64, y: *y as f64 };
                    let (kind, button) = match self.down.first() {
                        Some((Button::Left, _)) => (6, 0),
                        Some((Button::Right, _)) => (7, 1),
                        Some((Button::Middle, _)) => (27, 2),
                        None => (5, 0),
                    };
                    self.post(self.mouse(kind, button, 0), true)?;
                }
                Step::MoveBy { x, y } => {
                    // How far, beside where to: a game that holds the pointer
                    // goes by the first.
                    self.at = Point { x: self.at.x + *x as f64, y: self.at.y + *y as f64 };
                    let e = self.mouse(if self.down.is_empty() { 5 } else { 6 }, 0, 0);
                    if !e.is_null() {
                        unsafe {
                            CGEventSetIntegerValueField(e, 4, *x as i64);
                            CGEventSetIntegerValueField(e, 5, *y as i64);
                        }
                    }
                    self.post(e, true)?;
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
                    if down {
                        self.down.push((*button, *count));
                        self.owe();
                    }
                    self.post(self.mouse(kind, b, *count), true)?;
                    if !down {
                        self.down.retain(|d| d.0 != *button);
                        self.owe();
                    }
                }
                Step::Wheel { down, right } => {
                    // In lines; a notch is three of them.
                    let e = Cf::own(unsafe { CGEventCreateScrollWheelEvent2(std::ptr::null(), 1, 2, -down * 3, -right * 3, 0) }).ok_or("macOS did not make the input")?;
                    if let Some((_, window, frame)) = self.to {
                        into_window(&e, self.at, window, frame);
                    }
                    let p = e.0;
                    std::mem::forget(e);
                    self.post(p, true)?;
                }
                Step::Press { key } => {
                    if key == "a" && self.held == ["win"] && self.select_all() {
                        continue;
                    }
                    if flag(key) != 0 {
                        self.held.push(key.clone());
                        self.owe();
                        self.key(key, true)?;
                    } else {
                        // Known before it is down, held once it is.
                        self.held.push(key.clone());
                        self.owe();
                        self.held.pop();
                        self.key(key, true)?;
                        self.held.push(key.clone());
                    }
                }
                Step::Let { key } => {
                    self.held.retain(|k| k != key);
                    self.key(key, false)?;
                    self.owe();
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
                    // Signs go as if by the first key.
                    self.mine.up(0);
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
        self.pass = None;
        for (button, count) in std::mem::take(&mut self.down) {
            let _ = self.input(&[Step::Up { button, count }]);
        }
        for key in self.held.clone().into_iter().rev() {
            let _ = self.input(&[Step::Let { key }]);
        }
        self.to = None;
    }
}

/// Pictures CoreGraphics is asked for. It hands that on to a service of the
/// system, and when this hangs it waits for thirty seconds.
static SHOTS: Patience = Patience::new();
/// That it took too long is still to be told.
static SLOW: AtomicBool = AtomicBool::new(false);
/// Until when nothing gives a picture.
static BLIND: Mutex<Option<Instant>> = Mutex::new(None);

/// A picture usually takes 20 ms, the first of a program some more.
const PICTURE: Duration = Duration::from_secs(2);

/// None: there is none, or it takes too long.
fn image(area: Rect, list: u32, window: u32, options: u32) -> Option<Picture> {
    let hung = SHOTS.hangs();
    let picture = SHOTS.wait(PICTURE, move || shot(area, list, window, options));
    if picture.is_none() && !hung {
        SLOW.store(true, Ordering::SeqCst);
    }
    picture.flatten()
}

/// The same from the system's own program for pictures.
fn by_program(what: &[&str]) -> Result<Picture> {
    const NONE: &str = "macOS gives no picture of the screen just now: its service for that does not answer. Controls can still be read with state and worked by their [index]; try a picture again in a moment";
    let mut blind = BLIND.lock().unwrap_or_else(|p| p.into_inner());
    if blind.is_some_and(|until| Instant::now() < until) {
        return Err(NONE.into());
    }
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let file = std::env::temp_dir().join(format!("meccha-desk-{}-{}.png", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed)));
    let done = runs(Command::new("/usr/sbin/screencapture").args(["-x", "-t", "png"]).args(what).arg(&file), PICTURE);
    let bytes = std::fs::read(&file);
    let _ = std::fs::remove_file(&file);
    match bytes {
        Ok(bytes) if done => Picture::read(&bytes),
        _ if !SHOTS.hangs() => Err("macOS gives no picture of that place".into()),
        _ => {
            *blind = Some(Instant::now() + Duration::from_secs(5));
            Err(NONE.into())
        }
    }
}

/// A picture as CoreGraphics takes it, where it still does.
fn shot(area: Rect, list: u32, window: u32, options: u32) -> Option<Picture> {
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
