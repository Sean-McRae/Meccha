//! Shift, Ctrl and Alt held for one program alone. It looks at the keys of its
//! own input queue, and only a thread that has joined that queue can set them.
//! Whoever shares a queue waits for the others in it, so:
//! - no thread that does anything else ever joins one: this one asks nobody
//!   anything while it is in, and nothing of Meccha's can hold it up;
//! - it does not join the person's queue, nor that of a program that does not
//!   answer;
//! - when the person comes into that window, the keys are up and the queue is
//!   left within a few hundredths of a second, whatever the rest of Meccha is
//!   doing. The same when Meccha ends: the system does it then.

use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::Arc;

/// How often it is looked whether the person has come.
const LOOK: Duration = Duration::from_millis(10);

pub(super) const OVER: &str = "Shift, Ctrl or Alt could not stay held there: the person came into this window, or its program stopped answering. They were let go of, and nothing more was pressed";

pub(super) const ONLY: &str = "this program takes key combinations only from the real keyboard";
pub(super) const BUSY: &str = "that program does not answer now, so this was not pressed or typed there. Look with screenshot, or try again in a moment";
/// How long a program may take to answer before keys are handed to it, in ms.
/// Meccha waits so long, and nobody else.
pub(super) const PATIENT: u32 = 600;

/// A key of the left or right hand, the same key in general, whether it is
/// down, and who waits for that.
type Set = (u16, u16, bool, Sender<()>);

pub(super) struct Joined {
    say: Sender<Set>,
    over: Arc<AtomicBool>,
}

pub(super) fn active(thread: u32) -> HWND {
    let mut info = GUITHREADINFO { cbSize: std::mem::size_of::<GUITHREADINFO>() as u32, ..Default::default() };
    let known = unsafe { GetGUIThreadInfo(thread, &mut info) }.is_ok();
    if known { info.hwndActive } else { HWND::default() }
}

/// Whether the window the person is in takes its input from the queue of this
/// thread: it is the same thread, or the two have joined.
pub(super) fn with_theirs(thread: u32) -> bool {
    let front = unsafe { GetForegroundWindow() };
    if front.is_invalid() {
        return false;
    }
    let theirs = unsafe { GetWindowThreadProcessId(front, None) };
    let here = active(thread);
    theirs == thread || !here.is_invalid() && here == active(theirs)
}

fn last_input() -> u32 {
    let mut last = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    let _ = unsafe { GetLastInputInfo(&mut last) };
    last.dwTime
}

fn set(keys: &[(u16, u16)], down: bool) {
    let mut all = [0u8; 256];
    unsafe {
        let _ = GetKeyboardState(&mut all);
        for (vk, general) in keys {
            all[*vk as usize] = if down { 0x80 } else { 0 };
            all[*general as usize] = if down { 0x80 } else { 0 };
        }
        let _ = SetKeyboardState(&all);
    }
}

impl Joined {
    /// `lift`: only to let go of what is held there, which is right also in a
    /// program that does not answer.
    pub(super) fn to(w: HWND, lift: bool) -> Result<Joined> {
        if !lift && (unsafe { IsHungAppWindow(w) }.as_bool() || !reads::answers(w, PATIENT)) {
            return Err(BUSY.into());
        }
        let thread = unsafe { GetWindowThreadProcessId(w, None) };
        let ((say, hear), (told, joined)) = (channel::<Set>(), channel());
        let over = Arc::new(AtomicBool::new(false));
        let (done, w) = (over.clone(), w.0 as usize);
        std::thread::spawn(move || {
            let w = HWND(w as *mut c_void);
            let me = unsafe { GetCurrentThreadId() };
            let mut inside = with_theirs(thread);
            let since = last_input();
            let is = unsafe { AttachThreadInput(me, thread, true) }.as_bool();
            let _ = told.send(is);
            if !is {
                return;
            }
            let mut held: Vec<(u16, u16)> = Vec::new();
            loop {
                match hear.recv_timeout(LOOK) {
                    Ok((vk, general, down, heard)) => {
                        set(&[(vk, general)], down);
                        held.retain(|k| k.0 != vk);
                        if down {
                            held.push((vk, general));
                        }
                        let _ = heard.send(());
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => break,
                }
                // In the window that is in front already it is their next touch
                // of mouse or keyboard that says they are back.
                let here = with_theirs(thread);
                if here && (!inside || last_input().wrapping_sub(since) as i32 > 50) || unsafe { IsHungAppWindow(w) }.as_bool() {
                    break;
                }
                inside = here;
            }
            if !held.is_empty() {
                set(&held, false);
            }
            let _ = unsafe { AttachThreadInput(me, thread, false) };
            done.store(true, Ordering::Relaxed);
        });
        joined.recv_timeout(Duration::from_millis(400)).unwrap_or(false).then_some(Joined { say, over }).ok_or(ONLY.into())
    }

    /// Make this the window its program works in, among its own.
    pub(super) fn activates(w: HWND, thread: u32) {
        let ((done, heard), (says, who)) = (channel(), channel());
        let to = w.0 as usize;
        std::thread::spawn(move || unsafe {
            let me = GetCurrentThreadId();
            let _ = says.send(me);
            if AttachThreadInput(me, thread, true).as_bool() {
                let _ = SetActiveWindow(HWND(to as *mut c_void));
                let _ = AttachThreadInput(me, thread, false);
            }
            let _ = done.send(());
        });
        if heard.recv_timeout(Duration::from_millis(400)).is_err() {
            // It may wait as long as it likes, but not in that queue.
            if let Ok(it) = who.try_recv() {
                let _ = unsafe { AttachThreadInput(it, thread, false) };
            }
        }
    }

    /// Whether it is so.
    pub(super) fn set(&self, vk: u16, general: u16, down: bool) -> bool {
        let (heard, hear) = channel();
        self.say.send((vk, general, down, heard)).is_ok() && hear.recv_timeout(Duration::from_millis(400)).is_ok()
    }

    /// Whether the keys were let go of without being asked to.
    pub(super) fn over(&self) -> bool {
        self.over.load(Ordering::Relaxed)
    }
}
