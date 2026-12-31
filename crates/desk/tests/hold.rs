//! Which question holds up the program it is put to, and for how long. Each is
//! put alone, in a window of a thousand rows that has just been opened for it
//! and is at rest, while another thread asks the program for nothing but a sign
//! of life. A new question to a program comes in here first: what takes longer
//! than [`HELD_UP`] is not put, for the person's program stands still meanwhile
//! and no time limit of ours ends that. The numbers stand in `win/reads.rs`.
#![cfg(windows)]

mod common;

use common::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::core::BOOL;
use windows::core::Interface;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::WindowsAndMessaging::*;

fn ms(b: Instant) -> u128 {
    b.elapsed().as_millis()
}

fn kids(top: HWND) -> Vec<(HWND, RECT)> {
    unsafe extern "system" fn each(w: HWND, out: LPARAM) -> BOOL {
        unsafe { &mut *(out.0 as *mut Vec<HWND>) }.push(w);
        BOOL(1)
    }
    let mut all: Vec<HWND> = Vec::new();
    let _ = unsafe { EnumChildWindows(Some(top), Some(each), LPARAM(&mut all as *mut _ as isize)) };
    all.into_iter()
        .map(|w| {
            let mut r = RECT::default();
            let _ = unsafe { GetWindowRect(w, &mut r) };
            (w, r)
        })
        .collect()
}

fn class(w: HWND) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(w, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

/// Signs of life of a window, one after the other: when, and how long each
/// took.
struct Pulse {
    stop: Arc<AtomicBool>,
    all: Arc<Mutex<Vec<(Instant, u128)>>>,
    open: Arc<Mutex<Option<Instant>>>,
}

impl Pulse {
    fn of(w: HWND) -> Pulse {
        let (stop, all, open) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(None)));
        let (s, a, o, w) = (stop.clone(), all.clone(), open.clone(), w.0 as isize);
        std::thread::spawn(move || {
            while !s.load(Ordering::Relaxed) {
                let b = Instant::now();
                *o.lock().unwrap() = Some(b);
                unsafe { SendMessageTimeoutW(HWND(w as *mut _), WM_NULL, WPARAM(0), LPARAM(0), SMTO_NORMAL, 100_000, None) };
                *o.lock().unwrap() = None;
                a.lock().unwrap().push((b, ms(b)));
                std::thread::sleep(Duration::from_millis(3));
            }
        });
        Pulse { stop, all, open }
    }

    /// The longest silence since then, once it has answered again for a while.
    fn silence(&self, since: Instant, most: Duration) -> (u128, u128) {
        let end = Instant::now() + most;
        let mut quiet = Instant::now();
        loop {
            let open = self.open.lock().unwrap().map_or(0, ms);
            if open > 60 {
                quiet = Instant::now();
            }
            if quiet.elapsed() > Duration::from_millis(700) || Instant::now() > end {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let open = self.open.lock().unwrap().map_or(0, ms);
        let all = self.all.lock().unwrap();
        let late: Vec<u128> = all.iter().filter(|(b, took)| *b + Duration::from_millis(*took as u64) >= since).map(|(_, took)| *took).chain([open]).collect();
        (late.iter().copied().max().unwrap_or(0), late.iter().filter(|t| **t > 60).sum())
    }
}

impl Drop for Pulse {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// So long at most, in ms.
const HELD_UP: u128 = 250;
/// After this we no longer wait for an answer.
const PATIENCE: u32 = 3_000;

struct Uia {
    uia: IUIAutomation,
    walk: IUIAutomationTreeWalker,
    one: IUIAutomationCacheRequest,
    name: IUIAutomationCacheRequest,
    all: IUIAutomationCacheRequest,
}

impl Uia {
    fn new() -> Uia {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let uia: IUIAutomation = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).unwrap();
            let two: IUIAutomation2 = uia.cast().unwrap();
            two.SetTransactionTimeout(PATIENCE).unwrap();
            two.SetConnectionTimeout(PATIENCE).unwrap();
            let walk = uia.ControlViewWalker().unwrap();
            let ask = |much: bool| {
                let r = uia.CreateCacheRequest().unwrap();
                for p in [UIA_RuntimeIdPropertyId, UIA_BoundingRectanglePropertyId, UIA_ControlTypePropertyId, UIA_NativeWindowHandlePropertyId] {
                    r.AddProperty(p).unwrap();
                }
                if much {
                    for p in [UIA_NamePropertyId, UIA_IsOffscreenPropertyId, UIA_AutomationIdPropertyId, UIA_HelpTextPropertyId, UIA_AcceleratorKeyPropertyId, UIA_HasKeyboardFocusPropertyId, UIA_IsEnabledPropertyId, UIA_IsPasswordPropertyId, UIA_ValueValuePropertyId, UIA_ValueIsReadOnlyPropertyId, UIA_ToggleToggleStatePropertyId, UIA_IsInvokePatternAvailablePropertyId, UIA_IsScrollItemPatternAvailablePropertyId, UIA_IsTextPatternAvailablePropertyId] {
                        r.AddProperty(p).unwrap();
                    }
                }
                r
            };
            let (one, name, all) = (ask(true), ask(false), ask(true));
            all.SetTreeScope(TreeScope_Subtree).unwrap();
            Uia { uia, walk, one, name, all }
        }
    }
}

/// What a look and an act put to a program.
const PUT: &[&str] = &[
    "the window by its number",
    "one by its number",
    "one far below by its number",
    "one asked again",
    "what lies at a place",
    "what one is in",
    "the first in the list",
    "the first in a field",
    "the next after one",
    "the one before one",
    "the words of a page",
];

/// What none of them puts to it.
const KEPT_OUT: &[&str] = &[
    "the last in the list",
    "the next after the last window",
    "all directly in the list",
    "one with all that is in it",
    "the window with all that is in it",
    "a search for a password field",
];

type Got = windows::core::Result<IUIAutomationElement>;

/// One question; what it takes to put it is found out before, by others, and
/// the program has come to rest since. None: there is no such thing here.
fn put(u: &Uia, what: &str, top: HWND, calm: &dyn Fn()) -> Option<(Instant, String)> {
    let mut frame = RECT::default();
    let _ = unsafe { GetWindowRect(top, &mut frame) };
    let seen: Vec<HWND> = kids(top).iter().filter(|(_, r)| r.top >= frame.top && r.bottom <= frame.bottom && r.right > r.left).map(|k| k.0).collect();
    let of = |kind: &str| seen.iter().copied().find(|w| class(*w).to_lowercase().contains(kind));
    let number = |w: HWND| unsafe { u.uia.ElementFromHandleBuildCache(w, &u.name) }.ok();
    let place = |x: i32, y: i32| POINT { x: frame.left + x, y: frame.top + y };
    let near = |x: i32, kind: UIA_CONTROLTYPE_ID| (0..12).filter_map(|i| unsafe { u.uia.ElementFromPointBuildCache(place(x, 150 + 5 * i), &u.name) }.ok()).find(|e| unsafe { e.CachedControlType() }.is_ok_and(|t| t == kind));
    let up = |e: &IUIAutomationElement| unsafe { u.walk.GetParentElementBuildCache(e, &u.name) }.ok();
    // One in the list, a field, and the list: in programs of small windows
    // these are windows, else they are what lies there.
    let row = of("static").and_then(|w| unsafe { GetParent(w) }.ok());
    let (one, field) = match row {
        Some(r) => (number(r), of("edit").and_then(number)),
        None => (near(60, UIA_TextControlTypeId), near(200, UIA_EditControlTypeId)),
    };
    let list = match row {
        Some(r) => unsafe { GetParent(r) }.ok().and_then(number),
        None => one.as_ref().and_then(up),
    };
    let far = row.and_then(|w| {
        let all = unsafe { GetParent(w) }.map(|p| kids(p)).unwrap_or_default();
        all.into_iter().filter(|(k, _)| class(*k) == class(w)).max_by_key(|(_, r)| r.top).map(|k| k.0)
    });
    let last = row.and_then(|w| unsafe { GetWindow(w, GW_HWNDLAST) }.ok()).and_then(number);
    let page = || {
        let mut at = one.clone()?;
        for _ in 0..12 {
            if unsafe { at.CachedControlType() }.is_ok_and(|t| t == UIA_DocumentControlTypeId) {
                return Some(at);
            }
            at = up(&at)?;
        }
        None
    };
    let page = if what == "the words of a page" { Some(page()?) } else { None };
    let window = number(top);
    calm();
    let began = Instant::now();
    let got: Got = unsafe {
        match what {
            "the window by its number" => u.uia.ElementFromHandleBuildCache(top, &u.one),
            "one by its number" => u.uia.ElementFromHandleBuildCache(row?, &u.one),
            "one far below by its number" => u.uia.ElementFromHandleBuildCache(far?, &u.one),
            "one asked again" => one?.BuildUpdatedCache(&u.one),
            "what lies at a place" => u.uia.ElementFromPointBuildCache(place(60, 230), &u.one),
            "what one is in" => u.walk.GetParentElementBuildCache(&one?, &u.one),
            "the first in the list" => u.walk.GetFirstChildElementBuildCache(&list?, &u.one),
            "the first in a field" => u.walk.GetFirstChildElementBuildCache(&field?, &u.one),
            "the next after one" => u.walk.GetNextSiblingElementBuildCache(&one?, &u.one),
            "the one before one" => u.walk.GetPreviousSiblingElementBuildCache(&one?, &u.one),
            "the words of a page" => {
                let words = page?.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId).and_then(|p| p.DocumentRange()?.GetText(100_001));
                return Some((began, format!("{:?} characters after {} ms", words.map(|w| w.len()), ms(began))));
            }
            "the last in the list" => u.walk.GetLastChildElementBuildCache(&list?, &u.one),
            "the next after the last window" => u.walk.GetNextSiblingElementBuildCache(&last?, &u.one),
            "all directly in the list" => list?.FindAllBuildCache(TreeScope_Children, &u.uia.ControlViewCondition().ok()?, &u.one).and_then(|a| a.GetElement(0)),
            "one with all that is in it" => one?.BuildUpdatedCache(&u.all),
            "the window with all that is in it" => window?.BuildUpdatedCache(&u.all),
            "a search for a password field" => {
                let mut yes = windows::Win32::System::Variant::VARIANT::default();
                let inner = &mut *yes.Anonymous.Anonymous;
                inner.vt = windows::Win32::System::Variant::VT_BOOL;
                inner.Anonymous.boolVal = windows::Win32::Foundation::VARIANT_BOOL(-1);
                window?.FindFirst(TreeScope_Subtree, &u.uia.CreatePropertyCondition(UIA_IsPasswordPropertyId, &yes).ok()?)
            }
            _ => unreachable!("{what}"),
        }
    };
    let told = match got {
        Ok(e) => format!("answered in {} ms: {:?} {:?} {:?}", ms(began), unsafe { e.CachedControlType() }.map(|t| t.0), unsafe { e.CachedName() }.map(|n| n.to_string()), unsafe { e.CachedBoundingRectangle() }.map(|r| (r.left, r.top, r.right, r.bottom))),
        Err(e) if e.code().is_ok() => format!("answered in {} ms that there is none", ms(began)),
        Err(e) => format!("{:#x} after {} ms", e.code().0, ms(began)),
    };
    Some((began, told))
}

fn open(kind: &str, rows: usize) -> Option<(App, HWND, Pulse)> {
    let app = if kind == "browser" {
        let (program, mut args) = browser("many.html")?;
        args[0].push_str(&format!("#{rows},0"));
        // As if someone who reads the screen aloud were there, from the start.
        args.push("--force-renderer-accessibility".into());
        run(&program, &args)?
    } else {
        run("powershell", &["-NoProfile", "-STA", "-ExecutionPolicy", "Bypass", "-File", &file("many.ps1"), kind, &rows.to_string(), "0"].map(String::from))?
    };
    let end = Instant::now() + Duration::from_secs(60);
    let w = loop {
        let w = top("Desk many");
        // The title says how many are seen once all are there.
        if !w.is_invalid() && title(w).split(' ').count() > 2 {
            break w;
        }
        assert!(Instant::now() < end, "no window");
        std::thread::sleep(Duration::from_millis(20));
    };
    Some((app, w, Pulse::of(w)))
}

fn title(w: HWND) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { InternalGetWindowText(w, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

fn top(name: &str) -> HWND {
    unsafe extern "system" fn each(w: HWND, out: LPARAM) -> BOOL {
        if unsafe { IsWindowVisible(w) }.as_bool() {
            unsafe { &mut *(out.0 as *mut Vec<HWND>) }.push(w);
        }
        BOOL(1)
    }
    let mut all: Vec<HWND> = Vec::new();
    let _ = unsafe { EnumWindows(Some(each), LPARAM(&mut all as *mut _ as isize)) };
    all.into_iter().find(|w| title(*w).starts_with(name)).unwrap_or_default()
}

/// Each of them alone, in a window of its own; those that hold it up.
fn alone(kind: &str, all: &[&str]) -> Vec<String> {
    let u = Uia::new();
    let mut slow = Vec::new();
    for what in all {
        let Some((app, w, pulse)) = open(kind, 1_000) else { return slow };
        let calm = || {
            pulse.silence(Instant::now(), Duration::from_secs(60));
            std::thread::sleep(Duration::from_millis(1_500));
        };
        calm();
        match put(&u, what, w, &calm) {
            Some((began, told)) => {
                let (longest, _) = pulse.silence(began, Duration::from_secs(100));
                println!("HOLD {kind}, 1000 rows: {what}: {told}; the program was silent for {longest} ms");
                if longest > HELD_UP {
                    slow.push(format!("{kind}: {what} holds the program up for {longest} ms"));
                }
            }
            None => println!("HOLD {kind}, 1000 rows: {what}: there is none"),
        }
        drop(app);
        let end = Instant::now() + Duration::from_secs(20);
        while !top("Desk many").is_invalid() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    slow
}

fn put_to(kind: &str) {
    if !asked() {
        return;
    }
    let slow = alone(kind, PUT);
    if std::env::var_os("MECCHA_DESK_HOLD").is_some() {
        alone(kind, KEPT_OUT);
    }
    assert!(slow.is_empty(), "{slow:#?}");
}

#[test]
fn what_is_put_to_winforms_does_not_hold_it_up() {
    put_to("forms");
}

#[test]
fn what_is_put_to_wpf_does_not_hold_it_up() {
    put_to("wpf");
}

#[test]
fn what_is_put_to_a_browser_does_not_hold_it_up() {
    put_to("browser");
}
