use super::EXITING;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::OnceLock;

/// Write end of the pipe the signal handlers poke.
static PIPE: AtomicI32 = AtomicI32::new(-1);
static ON_RESIZE: OnceLock<fn()> = OnceLock::new();

fn poke(signal: libc::c_int) {
    let byte = signal as u8;
    // SAFETY: async-signal-safe: one byte to a descriptor of ours.
    unsafe { libc::write(PIPE.load(Ordering::SeqCst), (&raw const byte).cast(), 1) };
}

extern "C" fn on_exit_signal(signal: libc::c_int) {
    // Async-signal-safe: hand the signal to the watcher thread.
    EXITING.store(true, Ordering::SeqCst);
    poke(signal);
}

extern "C" fn on_resize(signal: libc::c_int) {
    poke(signal);
}

fn handle(signal: libc::c_int, handler: extern "C" fn(libc::c_int)) {
    // SAFETY: a valid action with an async-signal-safe handler.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = handler as *const () as usize;
        action.sa_flags = libc::SA_RESTART;
        libc::sigemptyset(&mut action.sa_mask);
        libc::sigaction(signal, &action, std::ptr::null_mut());
    }
}

/// Call `exit` with the signal's number when this program is told to end:
/// SIGTERM, SIGHUP, SIGQUIT, and with `ctrl_c` SIGINT. Once.
pub fn watch_exit(ctrl_c: bool, exit: fn(i32)) {
    let mut fds = [0 as libc::c_int; 2];
    // SAFETY: room for two descriptors.
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return;
    }
    PIPE.store(fds[1], Ordering::SeqCst);
    let read_fd = fds[0];
    std::thread::spawn(move || {
        let mut byte = 0u8;
        loop {
            // SAFETY: room for one byte.
            let n = unsafe { libc::read(read_fd, (&raw mut byte).cast(), 1) };
            if n == 1 && byte == libc::SIGWINCH as u8 {
                if let Some(resized) = ON_RESIZE.get() {
                    resized();
                }
            } else if n == 1 {
                exit(byte as i32);
            }
            if n == 0 || (n < 0 && std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted) {
                return;
            }
        }
    });
    for signal in [libc::SIGTERM, libc::SIGHUP, libc::SIGQUIT] {
        handle(signal, on_exit_signal);
    }
    if ctrl_c {
        handle(libc::SIGINT, on_exit_signal);
    }
}

/// Call `resized` when the window changes its size (after [`watch_exit`]).
pub fn watch_size(resized: fn()) {
    let _ = ON_RESIZE.set(resized);
    handle(libc::SIGWINCH, on_resize);
}

/// Behave as if `signal` had arrived. False when nobody watches.
pub fn end_for(signal: i32) -> bool {
    if PIPE.load(Ordering::SeqCst) < 0 {
        return false;
    }
    on_exit_signal(signal);
    true
}
