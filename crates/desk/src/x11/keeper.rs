//! What stays right when Meccha is killed. The X server keeps what one program
//! changed for the others: a second pointer, a way through a window, a key
//! that is down. So a small process of its own holds the last word on what is
//! owed, and says it to the server once Meccha is gone.

use super::{Conn, Result};
use std::io::Write;
use std::os::fd::{AsRawFd, FromRawFd, RawFd};

/// More is never owed at once.
const MOST: usize = 64 * 1024;

pub(super) struct Keeper {
    tell: Option<std::fs::File>,
    child: libc::pid_t,
    said: Vec<u8>,
}

impl Keeper {
    /// It speaks to the server over this connection, which means the person's
    /// pointer and keyboard.
    pub(super) fn new(c: Conn) -> Result<Keeper> {
        let x = c.stream.as_raw_fd();
        let mut ends = [0; 2];
        // Made before the split: the child asks for no memory.
        let (mut owed, mut next) = (vec![0u8; MOST], vec![0u8; MOST]);
        // SAFETY: the child calls only what is allowed after a split of a
        // program with several threads, on memory that is its own copy, and
        // never comes back.
        let child = unsafe {
            if pipe(&mut ends) != 0 {
                return Err(std::io::Error::last_os_error().to_string());
            }
            match libc::fork() {
                0 => keep(ends[0], x, owed.as_mut_ptr(), next.as_mut_ptr()),
                child => {
                    libc::close(ends[0]);
                    child
                }
            }
        };
        let failed = std::io::Error::last_os_error();
        // SAFETY: this end belongs to nobody else.
        let tell = unsafe { std::fs::File::from_raw_fd(ends[1]) };
        if child < 0 {
            return Err(failed.to_string());
        }
        Ok(Keeper { tell: Some(tell), child, said: Vec::new() })
    }

    /// From now on this is owed: whole requests, the last one with an answer.
    pub(super) fn owes(&mut self, all: Vec<u8>) {
        if all == self.said || all.len() > MOST {
            return;
        }
        if let Some(tell) = &mut self.tell {
            let _ = tell.write_all(&[&(all.len() as u32).to_ne_bytes()[..], &all].concat());
        }
        self.said = all;
    }
}

impl Drop for Keeper {
    fn drop(&mut self) {
        self.owes(Vec::new());
        self.tell = None;
        // SAFETY: a child of this process, waited for once.
        while unsafe { libc::waitpid(self.child, std::ptr::null_mut(), 0) } < 0 && interrupted() {}
    }
}

/// A pipe that no program started meanwhile gets hold of.
#[cfg(target_os = "linux")]
unsafe fn pipe(ends: &mut [RawFd; 2]) -> i32 {
    libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC)
}

#[cfg(not(target_os = "linux"))]
unsafe fn pipe(ends: &mut [RawFd; 2]) -> i32 {
    let made = libc::pipe(ends.as_mut_ptr());
    for end in ends.iter().filter(|_| made == 0) {
        libc::fcntl(*end, libc::F_SETFD, libc::FD_CLOEXEC);
    }
    made
}

/// Close all that is open from here to there.
unsafe fn close(from: u32, to: u32) {
    #[cfg(target_os = "linux")]
    if libc::syscall(libc::SYS_close_range, from, to, 0) == 0 {
        return;
    }
    for fd in from..=to.min(4096) {
        libc::close(fd as RawFd);
    }
}

fn interrupted() -> bool {
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR)
}

/// The child: hear what is owed until the other end is closed, then pay it.
///
/// # Safety
/// Right after a split; `owed` and `next` hold [`MOST`] bytes each.
unsafe fn keep(pipe: RawFd, x: RawFd, mut owed: *mut u8, mut next: *mut u8) -> ! {
    // What ends Meccha's whole group or its terminal does not end this.
    libc::setsid();
    for signal in [libc::SIGHUP, libc::SIGINT, libc::SIGQUIT, libc::SIGTERM, libc::SIGPIPE] {
        libc::signal(signal, libc::SIG_IGN);
    }
    libc::signal(libc::SIGALRM, libc::SIG_DFL);
    // Nothing else of Meccha's stays open here: others wait for its end.
    let (low, high) = (pipe.min(x) as u32, pipe.max(x) as u32);
    if low > 0 {
        close(0, low - 1);
    }
    if high > low + 1 {
        close(low + 1, high - 1);
    }
    close(high + 1, u32::MAX);
    let mut len = 0;
    loop {
        let mut head = [0u8; 4];
        if !fill(pipe, head.as_mut_ptr(), 4) {
            break;
        }
        let n = u32::from_ne_bytes(head) as usize;
        if n > MOST || !fill(pipe, next, n) {
            break;
        }
        std::mem::swap(&mut owed, &mut next);
        len = n;
    }
    if len > 0 {
        // A server that no longer answers keeps nobody waiting.
        libc::alarm(10);
        let mut done = 0;
        while done < len {
            match libc::write(x, owed.add(done).cast::<libc::c_void>(), len - done) {
                n if n > 0 => done += n as usize,
                _ if interrupted() => {}
                _ => break,
            }
        }
        // It reads all of it before it closes.
        libc::shutdown(x, libc::SHUT_WR);
        let mut rest = [0u8; 256];
        while libc::read(x, rest.as_mut_ptr().cast::<libc::c_void>(), rest.len()) > 0 {}
    }
    libc::_exit(0)
}

/// Read exactly so much; false when the other end is closed.
unsafe fn fill(from: RawFd, to: *mut u8, len: usize) -> bool {
    let mut had = 0;
    while had < len {
        match libc::read(from, to.add(had).cast::<libc::c_void>(), len - had) {
            n if n > 0 => had += n as usize,
            n if n < 0 && interrupted() => {}
            _ => return false,
        }
    }
    true
}
