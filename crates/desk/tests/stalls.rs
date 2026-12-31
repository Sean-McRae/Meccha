//! A person's window never stands still because of Meccha: not when the
//! program worked in stops answering, and not when Meccha itself is held up.
//! They type all the while in a window of their own, and it is measured how
//! long each letter takes to get there.
#![cfg(windows)]

mod common;

use common::*;
use meccha_desk::{Button, Desk, Step, WindowDo};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32};
use windows::Win32::System::Threading::{OpenThread, ResumeThread, SuspendThread, THREAD_SUSPEND_RESUME};
use windows::Win32::UI::WindowsAndMessaging::*;

/// The longest a letter may take. The window stalled for STALL each time.
const STILL: u128 = 500;
const STALL: Duration = Duration::from_millis(3_000);
/// The test window's fields (examples/test_window.rs).
const NAME: i32 = 10;
const NOTES: i32 = 18;

/// A program that does not answer, until this is dropped.
struct Stalled(u32);

fn threads(pid: u32, go: bool) {
    unsafe {
        let all = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0).unwrap();
        let mut t = THREADENTRY32 { dwSize: std::mem::size_of::<THREADENTRY32>() as u32, ..Default::default() };
        let mut more = Thread32First(all, &mut t).is_ok();
        while more {
            if t.th32OwnerProcessID == pid {
                if let Ok(h) = OpenThread(THREAD_SUSPEND_RESUME, false, t.th32ThreadID) {
                    if go { ResumeThread(h) } else { SuspendThread(h) };
                    let _ = CloseHandle(h);
                }
            }
            more = Thread32Next(all, &mut t).is_ok();
        }
        let _ = CloseHandle(all);
    }
}

impl Stalled {
    fn now(pid: u32) -> Stalled {
        threads(pid, false);
        Stalled(pid)
    }
}

impl Drop for Stalled {
    fn drop(&mut self) {
        threads(self.0, true);
    }
}

fn hwnd(id: u64) -> HWND {
    HWND(id as usize as *mut _)
}

fn field(top: u64, id: i32) -> HWND {
    unsafe { GetDlgItem(Some(hwnd(top)), id) }.unwrap()
}

fn text(w: HWND) -> String {
    let mut buf = [0u16; 4_000];
    let mut n = 0usize;
    unsafe { SendMessageTimeoutW(w, WM_GETTEXT, WPARAM(buf.len()), LPARAM(buf.as_mut_ptr() as isize), SMTO_ABORTIFHUNG, 2_000, Some(&mut n)) };
    String::from_utf16_lossy(&buf[..n.min(buf.len())])
}

fn middle(w: HWND) -> (i32, i32) {
    let mut r = RECT::default();
    unsafe { GetWindowRect(w, &mut r) }.unwrap();
    ((r.left + r.right) / 2, (r.top + r.bottom) / 2)
}

fn click(desk: &mut dyn Desk, (x, y): (i32, i32)) {
    desk.input(&[Step::Move { x, y }, Step::Down { button: Button::Left, count: 1 }, Step::Up { button: Button::Left, count: 1 }]).unwrap();
}

fn key(desk: &mut dyn Desk, c: char) {
    desk.input(&[Step::Press { key: c.to_string() }, Step::Let { key: c.to_string() }]).unwrap();
}

fn in_front(top: u64) -> bool {
    unsafe { GetAncestor(GetForegroundWindow(), GA_ROOT) == hwnd(top) }
}

/// The person at their keyboard. When another window has come before theirs
/// they click into theirs again.
struct Typing {
    stop: Arc<AtomicBool>,
    hand: std::thread::JoinHandle<(u128, usize, usize, bool)>,
}

impl Typing {
    fn begins(top: u64) -> Typing {
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let hand = std::thread::spawn(move || {
            let mut desk = meccha_desk::open(&backend()).unwrap();
            let desk = desk.as_mut();
            let notes = field(top, NOTES);
            let (mut worst, mut letters, mut taken, mut right) = (0, 0, 0, true);
            while !s.load(Ordering::Relaxed) {
                let began = Instant::now();
                if !in_front(top) {
                    taken += 1;
                    click(desk, middle(notes));
                    while !in_front(top) && began.elapsed() < Duration::from_secs(8) {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    worst = worst.max(began.elapsed().as_millis());
                    std::thread::sleep(Duration::from_millis(30));
                }
                let c = b"abcdefgh"[letters % 8] as char;
                let (had, began) = (text(notes), Instant::now());
                key(desk, c);
                loop {
                    let now = text(notes);
                    if now.len() > had.len() {
                        right &= now == format!("{had}{c}");
                        letters += 1;
                        break;
                    }
                    // Sent to the window that has just come before theirs.
                    if !in_front(top) && began.elapsed() > Duration::from_millis(50) || began.elapsed() > Duration::from_secs(8) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
                worst = worst.max(began.elapsed().as_millis());
                std::thread::sleep(Duration::from_millis(20));
            }
            (worst, letters, taken, right)
        });
        Typing { stop, hand }
    }

    /// The longest a letter or a click of theirs took, in ms.
    fn ends(self, during: &str) -> u128 {
        self.stop.store(true, Ordering::Relaxed);
        let (worst, letters, taken, right) = self.hand.join().unwrap();
        println!("STILL {during}: {worst} ms at most, {letters} letters, {taken} times another window came before theirs");
        assert!(letters > 10, "{during}: they had time to type");
        assert!(right, "{during}: a letter became another");
        worst
    }
}

/// Theirs and the one that is worked in, which look out from each other.
fn two(desk: &mut dyn Desk) -> (App, App, u64, (u64, u32)) {
    let work = app(&["Desk work", "0", "0"]);
    let w = window(desk, "Desk work");
    let theirs = app(&["Person", "330", "180"]);
    let p = window(desk, "Person");
    desk.window(p.id, WindowDo::Focus).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    click(desk, middle(field(p.id, NOTES)));
    std::thread::sleep(Duration::from_millis(300));
    assert!(in_front(p.id), "the person is in their window");
    (work, theirs, p.id, (w.id, w.pid))
}

fn name_of(desk: &mut dyn Desk, w: u64) -> String {
    desk.tree(w, 4_000).unwrap().nodes.into_iter().find(|n| n.role == "text box" && n.name.contains("Name")).expect("the field Name").id
}

/// Handing keys to one window alone is for Meccha on Windows itself.
fn beside_them() -> bool {
    asked() && std::env::var_os("MECCHA_DESK_HELPER").is_none()
}

#[test]
fn a_program_that_stalls_while_ctrl_is_held_in_it() {
    if !beside_them() {
        return;
    }
    let mut desk = meccha_desk::open(&backend()).unwrap();
    let desk = desk.as_mut();
    let (_a, _b, theirs, (w, pid)) = two(desk);
    let name = name_of(desk, w);
    let typing = Typing::begins(theirs);
    std::thread::sleep(Duration::from_millis(1_500));
    let calm = typing.ends("nothing going on");

    let typing = Typing::begins(theirs);
    desk.ready(w, &name).unwrap();
    // It works: Ctrl+G greets.
    let g = |desk: &mut dyn Desk| desk.deliver(w, Some(&name), &[Step::Press { key: "ctrl".into() }, Step::Press { key: "g".into() }, Step::Let { key: "g".into() }, Step::Let { key: "ctrl".into() }]);
    g(desk).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert!(text(field(w, 17)).starts_with("Hello"), "the keys arrive together: {:?}", text(field(w, 17)));

    desk.deliver(w, Some(&name), &[Step::Press { key: "ctrl".into() }]).unwrap();
    let still = Stalled::now(pid);
    std::thread::sleep(STALL);
    drop(still);
    let _ = desk.deliver(w, Some(&name), &[Step::Let { key: "ctrl".into() }]);
    let held = typing.ends("Ctrl held in a program that stalled");

    // Made ready, and pressed in, while it answers nobody.
    let typing = Typing::begins(theirs);
    let still = Stalled::now(pid);
    let began = Instant::now();
    let _ = desk.ready(w, &name);
    let got = g(desk);
    println!("STILL made ready and pressed in while it stalls: {} ms, {got:?}", began.elapsed().as_millis());
    std::thread::sleep(STALL.saturating_sub(began.elapsed()));
    drop(still);
    let pressed = typing.ends("keys for a program that stalls");
    desk.release();
    assert!(calm < STILL && held < STILL && pressed < STILL, "calm {calm}, held {held}, pressed {pressed} ms");
}

/// Meccha's own thread is held up right after Ctrl went down, and the person
/// goes into that very window: what they type there are letters.
#[test]
fn meccha_held_up_while_ctrl_is_held() {
    if !beside_them() {
        return;
    }
    let mut desk = meccha_desk::open(&backend()).unwrap();
    let desk = desk.as_mut();
    let (_a, _b, _, (w, _)) = two(desk);
    let name = name_of(desk, w);
    desk.ready(w, &name).unwrap();
    desk.deliver(w, Some(&name), &[Step::Press { key: "ctrl".into() }]).unwrap();
    // From here on nothing of Meccha's is called: this is the person.
    let mut hand = meccha_desk::open(&backend()).unwrap();
    let hand = hand.as_mut();
    std::thread::sleep(Duration::from_millis(500));
    click(hand, middle(field(w, NAME)));
    std::thread::sleep(Duration::from_millis(150));
    for c in "hello".chars() {
        key(hand, c);
        std::thread::sleep(Duration::from_millis(40));
    }
    std::thread::sleep(Duration::from_millis(300));
    let there = text(field(w, NAME));
    println!("STILL typed into the window where Ctrl was held: {there:?}");
    assert_eq!(there, "hello", "their letters arrive as letters");
    // What was to come after Ctrl is not pressed without it.
    let x = desk.deliver(w, Some(&name), &[Step::Press { key: "x".into() }]);
    desk.release();
    std::thread::sleep(Duration::from_millis(200));
    assert!(x.is_err() && text(field(w, NAME)) == "hello", "{x:?}: {:?}", text(field(w, NAME)));
}

/// Brought forward while it answers nobody and the person types: with the
/// lock on the window in front held, as it is while they type.
#[test]
fn a_window_that_stalls_is_brought_forward() {
    if !asked() {
        return;
    }
    let mut desk = meccha_desk::open(&backend()).unwrap();
    let desk = desk.as_mut();
    let (_a, _b, theirs, (w, pid)) = two(desk);
    let typing = Typing::begins(theirs);
    std::thread::sleep(Duration::from_millis(500));
    let still = Stalled::now(pid);
    // From a thread of its own: it may never come back.
    let (done, heard) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut desk = meccha_desk::open(&backend()).unwrap();
        for _ in 0..5 {
            let began = Instant::now();
            let _ = desk.window(w, WindowDo::Focus);
            let _ = done.send(began.elapsed().as_millis());
            std::thread::sleep(Duration::from_millis(300));
        }
    });
    std::thread::sleep(STALL);
    drop(still);
    let took: Vec<u128> = heard.try_iter().collect();
    let worst = typing.ends("a window that stalls is brought forward");
    println!("STILL each time it was brought forward: {took:?} ms");
    assert!(worst < STILL, "{worst} ms");
    assert!(!took.is_empty() && took.iter().all(|t| *t < 1_500), "{took:?}");
}

/// A note, not a demand: whether Ctrl stays down in a program after the queue
/// was left. If it did, nobody would have to stay in it.
#[test]
fn whether_ctrl_outlasts_the_join() {
    if !beside_them() {
        return;
    }
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyboardState, SetKeyboardState};
    let mut desk = meccha_desk::open(&backend()).unwrap();
    let desk = desk.as_mut();
    let (_a, _b, _, (w, _)) = two(desk);
    let set = |down: bool| unsafe {
        let (me, it) = (GetCurrentThreadId(), GetWindowThreadProcessId(hwnd(w), None));
        let is = AttachThreadInput(me, it, true).as_bool();
        let mut keys = [0u8; 256];
        let _ = GetKeyboardState(&mut keys);
        (keys[0x11], keys[0xa2]) = if down { (0x80, 0x80) } else { (0, 0) };
        let _ = SetKeyboardState(&keys);
        let _ = AttachThreadInput(me, it, false);
        is
    };
    for wait in [0, 100, 1_000] {
        let is = set(true);
        std::thread::sleep(Duration::from_millis(wait));
        let at = field(w, NAME);
        unsafe {
            let _ = PostMessageW(Some(at), WM_KEYDOWN, WPARAM(0x47), LPARAM(1));
            std::thread::sleep(Duration::from_millis(60));
            let _ = PostMessageW(Some(at), WM_KEYUP, WPARAM(0x47), LPARAM(0xc000_0001u32 as i32 as isize));
        }
        std::thread::sleep(Duration::from_millis(200));
        set(false);
        println!("STILL Ctrl set and left, G {wait} ms later: joined {is}, the window says {:?}, the field holds {:?}", text(field(w, 17)), text(at));
        unsafe { SendMessageTimeoutW(field(w, 17), WM_SETTEXT, WPARAM(0), LPARAM(windows::core::w!("Nothing yet").as_ptr() as isize), SMTO_ABORTIFHUNG, 500, None) };
    }
}
