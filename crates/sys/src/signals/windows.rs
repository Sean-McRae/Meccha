use super::EXITING;
use crate::term;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::Mutex;
use std::time::Duration;
use windows_sys::core::BOOL;
use windows_sys::Win32::System::Console::{SetConsoleCtrlHandler, CTRL_BREAK_EVENT, CTRL_CLOSE_EVENT, CTRL_C_EVENT, CTRL_LOGOFF_EVENT, CTRL_SHUTDOWN_EVENT};

static WATCHER: Mutex<Option<Sender<i32>>> = Mutex::new(None);
static CTRL_C: AtomicBool = AtomicBool::new(false);

/// Called by Windows on a thread of its own.
unsafe extern "system" fn on_event(event: u32) -> BOOL {
    let signal = match event {
        CTRL_C_EVENT if CTRL_C.load(Ordering::SeqCst) => 2,
        CTRL_BREAK_EVENT => 3,
        CTRL_CLOSE_EVENT | CTRL_LOGOFF_EVENT | CTRL_SHUTDOWN_EVENT => 1,
        _ => return 0,
    };
    if !end_for(signal) {
        return 0;
    }
    if signal == 1 {
        // Windows ends the program when this returns: the watcher does so
        // first, once what it started is stopped.
        std::thread::sleep(Duration::from_secs(10));
    }
    1
}

/// Call `exit` with a signal's number when this program is told to end: 1
/// when its window closes or the user logs off, 3 for Ctrl+Break, and with
/// `ctrl_c` 2 for Ctrl+C. Once.
pub fn watch_exit(ctrl_c: bool, exit: fn(i32)) {
    let (tx, rx) = channel();
    *WATCHER.lock().unwrap_or_else(|p| p.into_inner()) = Some(tx);
    CTRL_C.store(ctrl_c, Ordering::SeqCst);
    std::thread::spawn(move || {
        for signal in rx {
            exit(signal);
        }
    });
    // SAFETY: a handler that lives as long as the program.
    unsafe { SetConsoleCtrlHandler(Some(on_event), 1) };
}

/// Call `resized` when the window changes its size. Windows tells only
/// whoever reads the keyboard, so this looks.
pub fn watch_size(resized: fn()) {
    let size = || term::size(term::Stream::Out).or_else(|| term::size(term::Stream::Err));
    let Some(mut last) = size() else { return };
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_millis(100));
        match size() {
            Some(now) if now != last => {
                last = now;
                resized();
            }
            _ => {}
        }
    });
}

/// Behave as if `signal` had arrived. False when nobody watches.
pub fn end_for(signal: i32) -> bool {
    let watcher = WATCHER.lock().unwrap_or_else(|p| p.into_inner());
    let Some(watcher) = watcher.as_ref() else { return false };
    EXITING.store(true, Ordering::SeqCst);
    watcher.send(signal).is_ok()
}
