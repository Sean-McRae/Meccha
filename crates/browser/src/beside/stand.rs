//! Between the browser and the X server (Linux). Chrome comes to the front by
//! itself whenever a page opens a tab or a window, shows a dialog or is
//! pressed in the tab its window shows, and it puts what is selected or
//! copied where the person has theirs. All of that are requests in the X
//! protocol, which pass here: they are let through when the person is in the
//! browser, or wants to see it. Else, and for what the agent does there while
//! they are, they are blanked in place, so that nothing else in the stream
//! moves, and new windows open without the keyboard, under the others.
//!
//! The browser is told a display of this one's own; whoever connects to it
//! must be the same user.

use std::collections::HashSet;
use std::io::{Error, ErrorKind, Read, Result, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long what the agent did is the reason for what the browser asks.
const REASON: Duration = Duration::from_secs(3);
/// How long a window they want to see may take to come.
const SHOWN: Duration = Duration::from_secs(3);
const CHUNK: usize = 1 << 18;

// The requests that are looked at.
const CREATE_WINDOW: u8 = 1;
const MAP_WINDOW: u8 = 8;
const CONFIGURE_WINDOW: u8 = 12;
const CHANGE_PROPERTY: u8 = 18;
const SET_SELECTION_OWNER: u8 = 22;
const SEND_EVENT: u8 = 25;
const WARP_POINTER: u8 = 41;
const SET_INPUT_FOCUS: u8 = 42;
const NO_OPERATION: u8 = 127;
const LOOKED_AT: [u8; 8] = [CREATE_WINDOW, MAP_WINDOW, CONFIGURE_WINDOW, CHANGE_PROPERTY, SET_SELECTION_OWNER, SEND_EVENT, WARP_POINTER, SET_INPUT_FOCUS];

pub(crate) struct Stand {
    display: String,
    shared: Arc<Shared>,
}

struct Shared {
    number: u32,
    root: u32,
    user_time: u32,
    activate: u32,
    own: Mutex<Own>,
    seen: Mutex<Seen>,
    ended: AtomicBool,
}

#[derive(Default)]
struct Seen {
    /// Until when the browser may come to the front: they want to see it.
    until: Option<Instant>,
    /// When the person last did something in it, and when the agent.
    used: Option<Instant>,
    acted: Option<Instant>,
    /// Its windows, but for menus and the like, and which of them are open.
    windows: HashSet<u32>,
    open: HashSet<u32>,
    menus: HashSet<u32>,
    /// The numbers its connections give their things: (first, mask).
    ids: Vec<(u32, u32)>,
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    b.get(at..at + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]))
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    b.get(at..at + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn padded(n: usize) -> usize {
    n.div_ceil(4) * 4
}

/// The number of a display of this machine, from ":1" or ":1.0".
fn number(display: &str) -> Option<(u32, &str)> {
    let rest = display.strip_prefix("unix").unwrap_or(display).strip_prefix(':')?;
    let (number, screen) = rest.find('.').map_or((rest, ""), |i| rest.split_at(i));
    Some((number.parse().ok()?, screen))
}

fn path(number: u32) -> PathBuf {
    format!("/tmp/.X11-unix/X{number}").into()
}

/// The address without a file, which X programs try first.
fn unnamed(number: u32) -> Result<SocketAddr> {
    SocketAddr::from_abstract_name(path(number).as_os_str().as_encoded_bytes())
}

fn server(number: u32) -> Result<UnixStream> {
    UnixStream::connect(path(number)).or_else(|_| UnixStream::connect_addr(&unnamed(number)?))
}

/// What the server lets the person's programs in by.
fn cookie(number: u32) -> Vec<u8> {
    let file = std::env::var_os("XAUTHORITY").map(PathBuf::from).or_else(|| Some(dirs::home_dir()?.join(".Xauthority")));
    let data = file.and_then(|f| std::fs::read(f).ok()).unwrap_or_default();
    cookie_in(&data, number).unwrap_or_default()
}

fn cookie_in(mut data: &[u8], number: u32) -> Option<Vec<u8>> {
    while data.len() > 2 {
        data = &data[2..]; // what kind of address
        let mut fields = [&data[..0]; 4];
        for field in &mut fields {
            let len = u16::from_be_bytes([*data.first()?, *data.get(1)?]) as usize;
            *field = data.get(2..2 + len)?;
            data = &data[2 + len..];
        }
        let [_, display, name, value] = fields;
        if name == COOKIE && (display.is_empty() || display == number.to_string().as_bytes()) {
            return Some(value.to_vec());
        }
    }
    None
}

const COOKIE: &[u8] = b"MIT-MAGIC-COOKIE-1";

/// How a program introduces itself, with the cookie of the real display.
fn hello(version: &[u8], cookie: &[u8]) -> Vec<u8> {
    let name: &[u8] = if cookie.is_empty() { &[] } else { COOKIE };
    let mut out = version.to_vec();
    out.extend((name.len() as u16).to_le_bytes());
    out.extend((cookie.len() as u16).to_le_bytes());
    out.extend([0, 0]);
    for part in [name, cookie] {
        out.extend(part);
        out.resize(padded(out.len()), 0);
    }
    out
}

/// A connection of this one's own to the server.
struct Own {
    to: UnixStream,
    root: u32,
    name: u32,
    utf8: u32,
    user_time: u32,
    activate: u32,
    state: u32,
    below: u32,
}

impl Own {
    fn open(number: u32) -> Result<Own> {
        let mut to = server(number)?;
        to.set_read_timeout(Some(Duration::from_secs(5)))?;
        to.write_all(&hello(&[b'l', 0, 11, 0, 0, 0], &cookie(number)))?;
        let mut head = [0; 8];
        to.read_exact(&mut head)?;
        let mut said = vec![0; u16_at(&head, 6) as usize * 4];
        to.read_exact(&mut said)?;
        if head[0] != 1 {
            return Err(Error::new(ErrorKind::PermissionDenied, "the X server let nobody in"));
        }
        // Behind the maker's name and the picture formats stands the screen.
        let root = u32_at(&said, 32 + padded(u16_at(&said, 16) as usize) + 8 * said.get(21).map_or(0, |n| *n as usize));
        let mut own = Own { to, root, name: 0, utf8: 0, user_time: 0, activate: 0, state: 0, below: 0 };
        own.name = own.atom("_NET_WM_NAME")?;
        own.utf8 = own.atom("UTF8_STRING")?;
        own.user_time = own.atom("_NET_WM_USER_TIME")?;
        own.activate = own.atom("_NET_ACTIVE_WINDOW")?;
        own.state = own.atom("_NET_WM_STATE")?;
        own.below = own.atom("_NET_WM_STATE_BELOW")?;
        Ok(own)
    }

    fn send(&mut self, op: u8, detail: u8, words: &[u32]) -> Result<()> {
        let mut request = vec![op, detail];
        request.extend((words.len() as u16 + 1).to_le_bytes());
        words.iter().for_each(|w| request.extend(w.to_le_bytes()));
        self.to.write_all(&request)
    }

    /// The next answer: `None` for one that says that it was an error.
    fn answer(&mut self) -> Result<Option<Vec<u8>>> {
        loop {
            let mut out = vec![0; 32];
            self.to.read_exact(&mut out)?;
            match out[0] {
                0 => return Ok(None),
                1 => {
                    let more = u32_at(&out, 4) as usize * 4;
                    out.resize(32 + more, 0);
                    self.to.read_exact(&mut out[32..])?;
                    return Ok(Some(out));
                }
                _ => {}
            }
        }
    }

    fn atom(&mut self, name: &str) -> Result<u32> {
        let mut request = vec![16, 0];
        request.extend(((8 + padded(name.len())) as u16 / 4).to_le_bytes());
        request.extend((name.len() as u16).to_le_bytes());
        request.extend([0, 0]);
        request.extend(name.as_bytes());
        request.resize(padded(request.len()), 0);
        self.to.write_all(&request)?;
        Ok(self.answer()?.map_or(0, |a| u32_at(&a, 8)))
    }

    /// The window that has the keyboard.
    fn focused(&mut self) -> Result<u32> {
        self.send(43, 0, &[])?;
        Ok(self.answer()?.map_or(0, |a| u32_at(&a, 8)))
    }

    fn title(&mut self, window: u32) -> Result<String> {
        self.send(20, 0, &[window, self.name, self.utf8, 0, 1024])?;
        let said = self.answer()?.unwrap_or_default();
        let text = said.get(32..32 + u32_at(&said, 16) as usize).unwrap_or_default();
        Ok(String::from_utf8_lossy(text).into_owned())
    }

    /// A window that is about to open does so without the keyboard, under
    /// the others.
    fn lay_under(&mut self, window: u32) -> Result<()> {
        // The browser's request to make it is on its way by another line.
        for _ in 0..500 {
            self.send(3, 0, &[window])?;
            if self.answer()?.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        const CARDINAL: u32 = 6;
        self.send(CHANGE_PROPERTY, 0, &[window, self.user_time, CARDINAL, 32, 1, 0])?;
        // Some window managers put a new window on top even so, but for one
        // that is to stay below; that it is until it has opened.
        const APPEND: u8 = 2;
        const ATOM: u32 = 4;
        self.send(CHANGE_PROPERTY, APPEND, &[window, self.state, ATOM, 32, 1, self.below])?;
        self.lower(window)
    }

    fn lower(&mut self, window: u32) -> Result<()> {
        const STACK: u32 = 1 << 6;
        const BELOW: u32 = 1;
        self.send(CONFIGURE_WINDOW, 0, &[window, STACK, BELOW])?;
        // Done once something is answered.
        self.settled()
    }

    /// It has opened, and is a window like the others from here on.
    fn is_under(&mut self, window: u32) -> Result<()> {
        for _ in 0..300 {
            self.send(3, 0, &[window])?;
            // How it is shown: not at all, or otherwise.
            if self.answer()?.is_none_or(|a| a[26] != 0) {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        // To the window manager: take that state away.
        const TO_IT: u32 = 1 << 19 | 1 << 20;
        const MESSAGE: u32 = 33 | 32 << 8;
        self.send(SEND_EVENT, 0, &[self.root, TO_IT, MESSAGE, window, self.state, 0, self.below, 0, 1, 0])?;
        self.lower(window)
    }

    fn settled(&mut self) -> Result<()> {
        self.send(43, 0, &[])?;
        // One of them may have been an error, for a window that is gone.
        while self.answer()?.is_none() {}
        Ok(())
    }
}

impl Shared {
    fn seen(&self) -> std::sync::MutexGuard<'_, Seen> {
        self.seen.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn own<T>(&self, does: impl FnOnce(&mut Own) -> Result<T>) -> Option<T> {
        let mut own = self.own.lock().unwrap_or_else(|e| e.into_inner());
        does(&mut own)
            .map_err(|e| {
                log::debug!("browser: the X server: {e}");
                // An answer that comes late would be taken for the next one.
                if let Ok(anew) = Own::open(self.number) {
                    *own = anew;
                }
            })
            .ok()
    }

    /// The window of this browser that has the keyboard, by its title.
    fn front(&self) -> Option<String> {
        let window = self.own(Own::focused)?;
        let ours = self.seen().ids.iter().any(|(first, mask)| window & !mask == *first);
        if window < 2 || !ours {
            return None;
        }
        // It has come, and is not brought again once they have left it.
        self.seen().until = None;
        self.own(|own| own.title(window))
    }

    /// Whether what the browser asks now is by the person's wish.
    fn lets(&self) -> bool {
        let seen = self.seen();
        let now = Instant::now();
        if seen.until.is_some_and(|t| now < t) {
            return true;
        }
        if seen.acted > seen.used && seen.acted.is_some_and(|t| now < t + REASON) {
            return false;
        }
        drop(seen);
        self.front().is_some()
    }

    /// A request as it goes on: as it is, changed, or blanked. The window
    /// it opens under the others, if it does.
    fn judge(&self, r: &mut [u8]) -> Option<u32> {
        let mut under = None;
        // A long one has its length in a word of its own.
        let at = if u16_at(r, 2) == 0 { 8 } else { 4 };
        let word = |i: usize| u32_at(r, at + 4 * i);
        let window = word(0);
        let blank = match r[0] {
            CREATE_WINDOW => {
                let (parent, mask) = (word(1), word(6));
                const REDIRECT: u32 = 1 << 9;
                let place = (mask & (REDIRECT - 1)).count_ones() as usize;
                if mask & REDIRECT != 0 && word(7 + place) & 0xff != 0 {
                    self.seen().menus.insert(window);
                } else if parent == self.root {
                    self.seen().windows.insert(window);
                }
                false
            }
            MAP_WINDOW => {
                let (menu, main) = {
                    let seen = self.seen();
                    (seen.menus.contains(&window), seen.windows.contains(&window))
                };
                if main {
                    if !self.lets() {
                        under = self.own(|own| own.lay_under(window)).map(|()| window);
                    }
                    self.seen().open.insert(window);
                }
                // A menu or a hint is drawn over everything.
                menu && !self.lets()
            }
            // To the top, and nothing else.
            CONFIGURE_WINDOW => u16_at(r, at + 4) == 1 << 6 && word(2) == 0 && self.seen().windows.contains(&window) && !self.lets(),
            CHANGE_PROPERTY => {
                if word(1) == self.user_time && r.len() >= at + 24 {
                    if !self.seen().open.contains(&window) {
                        if !self.lets() {
                            r[at + 20..at + 24].fill(0);
                        }
                    } else if word(5) != 0 {
                        // Chrome notes when somebody last used it.
                        self.seen().used = Some(Instant::now());
                    }
                }
                false
            }
            SET_SELECTION_OWNER => window != 0 && !self.lets(),
            // To the window manager: the kind of message is behind the window.
            SEND_EVENT => r.get(at + 8).is_some_and(|kind| kind & 127 == 33) && word(4) == self.activate && !self.lets(),
            WARP_POINTER | SET_INPUT_FOCUS => !self.lets(),
            _ => false,
        };
        if blank {
            r[0] = NO_OPERATION;
        }
        under
    }

    /// One program's connection, for as long as it lasts.
    fn serve(self: &Arc<Self>, program: UnixStream) -> Result<()> {
        if !same_user(&program) {
            return Ok(());
        }
        let server = server(self.number)?;
        let (mut held, mut files) = (Vec::new(), Vec::new());
        while held.len() < 12 {
            receive(&program, &mut held, &mut files)?;
        }
        if held[0] != b'l' {
            return Ok(());
        }
        let size = 12 + padded(u16_at(&held, 6) as usize) + padded(u16_at(&held, 8) as usize);
        while held.len() < size {
            receive(&program, &mut held, &mut files)?;
        }
        (&server).write_all(&hello(&held[..6], &cookie(self.number)))?;
        held.drain(..size);

        let (this, back, from) = (self.clone(), program.try_clone()?, server.try_clone()?);
        std::thread::Builder::new().name("x-answers".into()).spawn(move || {
            let _ = this.answers(&from, &back);
            part(&from, &back);
        })?;
        let done = self.requests(&program, &server, held, files);
        part(&program, &server);
        done
    }

    fn requests(&self, program: &UnixStream, server: &UnixStream, mut held: Vec<u8>, mut files: Vec<OwnedFd>) -> Result<()> {
        // Of a request that is not looked at, what is still to come.
        let mut passing = 0;
        loop {
            let mut at = 0;
            while at < held.len() {
                if passing > 0 {
                    let n = passing.min(held.len() - at);
                    (at, passing) = (at + n, passing - n);
                    continue;
                }
                let rest = &held[at..];
                let long = rest.len() >= 4 && u16_at(rest, 2) == 0;
                if rest.len() < if long { 8 } else { 4 } {
                    break;
                }
                let size = if long { u32_at(rest, 4) as usize } else { u16_at(rest, 2) as usize } * 4;
                if size == 0 {
                    return Err(ErrorKind::InvalidData.into());
                }
                if !LOOKED_AT.contains(&rest[0]) {
                    passing = size;
                    continue;
                }
                if rest.len() < size {
                    break;
                }
                if rest[0] == MAP_WINDOW {
                    // The window it opens must have been made by then.
                    send(server, &held[..at], &mut files)?;
                    held.drain(..at);
                    at = 0;
                }
                let under = self.judge(&mut held[at..at + size]);
                at += size;
                if let Some(window) = under {
                    send(server, &held[..at], &mut files)?;
                    held.drain(..at);
                    at = 0;
                    self.own(|own| own.is_under(window));
                }
            }
            send(server, &held[..at], &mut files)?;
            held.drain(..at);
            receive(program, &mut held, &mut files)?;
        }
    }

    fn answers(&self, server: &UnixStream, program: &UnixStream) -> Result<()> {
        let (mut held, mut files) = (Vec::new(), Vec::new());
        while held.len() < 20 {
            receive(server, &mut held, &mut files)?;
        }
        let ids = (u32_at(&held, 12), u32_at(&held, 16));
        if held[0] == 1 {
            self.seen().ids.push(ids);
        }
        let ended = loop {
            if let Err(e) = send(program, &held, &mut files) {
                break e;
            }
            held.clear();
            if let Err(e) = receive(server, &mut held, &mut files) {
                break e;
            }
        };
        // The next program may get the same.
        self.seen().ids.retain(|i| *i != ids);
        Err(ended)
    }
}

fn part(a: &UnixStream, b: &UnixStream) {
    for s in [a, b] {
        let _ = s.shutdown(std::net::Shutdown::Both);
    }
}

fn same_user(program: &UnixStream) -> bool {
    let mut who = libc::ucred { pid: 0, uid: u32::MAX, gid: 0 };
    let mut size = size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: a socket, and a place of the size it is said to have.
    let known = unsafe { libc::getsockopt(program.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, (&raw mut who).cast(), &mut size) };
    // SAFETY: asks for nothing but a number.
    known == 0 && who.uid == unsafe { libc::getuid() }
}

/// Room for the files that come with a message, which X programs hand over
/// for shared memory.
#[repr(C, align(8))]
struct Files([u8; 512]);

/// More of the stream, at the end of `held`.
fn receive(from: &UnixStream, held: &mut Vec<u8>, files: &mut Vec<OwnedFd>) -> Result<()> {
    // Room that is not written over first: this runs for every message.
    held.reserve(CHUNK);
    let mut part = libc::iovec { iov_base: held.spare_capacity_mut().as_mut_ptr().cast(), iov_len: CHUNK };
    let mut room = Files([0; 512]);
    let got = loop {
        // SAFETY: all zeros is a value of it; the pointers set are to what
        // lives until the call is over.
        let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
        message.msg_iov = &mut part;
        message.msg_iovlen = 1;
        message.msg_control = room.0.as_mut_ptr().cast();
        message.msg_controllen = room.0.len() as _;
        // SAFETY: as above; the socket is open.
        let got = unsafe { libc::recvmsg(from.as_raw_fd(), &mut message, libc::MSG_CMSG_CLOEXEC) };
        if got < 0 {
            let e = Error::last_os_error();
            if e.kind() == ErrorKind::Interrupted {
                continue;
            }
            return Err(e);
        }
        // SAFETY: walked as the system wrote it, within what it says.
        unsafe {
            let mut c = libc::CMSG_FIRSTHDR(&message);
            while !c.is_null() {
                if (*c).cmsg_level == libc::SOL_SOCKET && (*c).cmsg_type == libc::SCM_RIGHTS {
                    let n = ((*c).cmsg_len as usize - libc::CMSG_LEN(0) as usize) / size_of::<RawFd>();
                    let first = libc::CMSG_DATA(c).cast::<RawFd>();
                    files.extend((0..n).map(|i| OwnedFd::from_raw_fd(first.add(i).read_unaligned())));
                }
                c = libc::CMSG_NXTHDR(&message, c);
            }
        }
        break got as usize;
    };
    // SAFETY: that many bytes were written behind what it held.
    unsafe { held.set_len(held.len() + got) };
    if got == 0 { Err(ErrorKind::UnexpectedEof.into()) } else { Ok(()) }
}

/// All of it, the files with its first byte.
fn send(to: &UnixStream, bytes: &[u8], files: &mut Vec<OwnedFd>) -> Result<()> {
    if bytes.is_empty() {
        return Ok(());
    }
    if files.is_empty() {
        return (&*to).write_all(bytes);
    }
    let raw: Vec<RawFd> = files.iter().map(AsRawFd::as_raw_fd).collect();
    let size = (raw.len() * size_of::<RawFd>()) as u32;
    let mut room = Files([0; 512]);
    let mut part = libc::iovec { iov_base: bytes.as_ptr().cast_mut().cast(), iov_len: 1 };
    // SAFETY: the message is put together in room for it (X hands over a few
    // files at most, and more are refused), and read before this returns.
    let sent = unsafe {
        if libc::CMSG_SPACE(size) as usize > room.0.len() {
            return Err(ErrorKind::InvalidData.into());
        }
        let mut message: libc::msghdr = std::mem::zeroed();
        message.msg_iov = &mut part;
        message.msg_iovlen = 1;
        message.msg_control = room.0.as_mut_ptr().cast();
        message.msg_controllen = libc::CMSG_SPACE(size) as _;
        let c = libc::CMSG_FIRSTHDR(&message);
        (*c).cmsg_level = libc::SOL_SOCKET;
        (*c).cmsg_type = libc::SCM_RIGHTS;
        (*c).cmsg_len = libc::CMSG_LEN(size) as _;
        std::ptr::copy_nonoverlapping(raw.as_ptr().cast::<u8>(), libc::CMSG_DATA(c), size as usize);
        libc::sendmsg(to.as_raw_fd(), &message, libc::MSG_NOSIGNAL)
    };
    if sent < 1 {
        return Err(Error::last_os_error());
    }
    files.clear();
    (&*to).write_all(&bytes[1..])
}

impl Stand {
    /// For the display the person is at. `None` where that is not one of this
    /// machine's X servers: the browser talks to it itself then.
    pub(crate) fn open() -> Option<Stand> {
        Stand::before(&std::env::var("DISPLAY").ok()?).map_err(|e| log::warn!("browser: no stand before the X server: {e}")).ok()
    }

    fn before(display: &str) -> Result<Stand> {
        let (real, screen) = number(display).ok_or(ErrorKind::Unsupported)?;
        let own = Own::open(real)?;
        let shared = Arc::new(Shared { number: real, root: own.root, user_time: own.user_time, activate: own.activate, own: Mutex::new(own), seen: Mutex::default(), ended: AtomicBool::new(false) });
        // Far from the numbers X servers get.
        let first = 1000 + std::process::id() % 50_000;
        for number in first..first + 100 {
            let Ok(line) = UnixListener::bind_addr(&unnamed(number)?) else { continue };
            // Some programs know the address with a file alone.
            let file = UnixListener::bind(path(number)).ok();
            for line in [Some(line), file].into_iter().flatten() {
                let shared = shared.clone();
                std::thread::Builder::new().name("x-stand".into()).spawn(move || {
                    for program in line.incoming() {
                        if shared.ended.load(Ordering::Relaxed) {
                            break;
                        }
                        let (Ok(program), shared) = (program, shared.clone()) else { continue };
                        let _ = std::thread::Builder::new().name("x-requests".into()).spawn(move || shared.serve(program));
                    }
                })?;
            }
            return Ok(Stand { display: format!(":{number}{screen}"), shared });
        }
        Err(ErrorKind::AddrInUse.into())
    }

    /// The display the browser is told.
    pub(crate) fn display(&self) -> &str {
        &self.display
    }

    /// The title of the browser's window the person is in.
    pub(crate) fn front(&self) -> Option<String> {
        self.shared.front()
    }

    /// The person wants to see it.
    pub(crate) fn lets_through(&self) {
        self.shared.seen().until = Some(Instant::now() + SHOWN);
    }

    /// What it asks now comes from the agent's doing.
    pub(crate) fn acts(&self) {
        self.shared.seen().acted = Some(Instant::now());
    }
}

impl Drop for Stand {
    fn drop(&mut self) {
        self.shared.ended.store(true, Ordering::Relaxed);
        let Some((number, _)) = number(&self.display) else { return };
        // Whoever waits for a program gets one, and sees that it is over.
        let _ = unnamed(number).and_then(|at| UnixStream::connect_addr(&at));
        let _ = UnixStream::connect(path(number));
        let _ = std::fs::remove_file(path(number));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_display_of_this_machine_is_known_by_its_number() {
        assert_eq!(number(":1"), Some((1, "")));
        assert_eq!(number("unix:12.0"), Some((12, ".0")));
        assert_eq!(number("localhost:10.0"), None);
        assert_eq!(number("wayland-0"), None);
    }

    #[test]
    fn the_cookie_of_the_display_is_found() {
        let entry = |display: &[u8], value: &[u8]| {
            let mut out = vec![1, 0];
            for field in [b"host".as_slice(), display, COOKIE, value] {
                out.extend((field.len() as u16).to_be_bytes());
                out.extend(field);
            }
            out
        };
        let file = [entry(b"7", b"seven"), entry(b"0", b"zero")].concat();
        assert_eq!(cookie_in(&file, 0).unwrap(), b"zero");
        assert_eq!(cookie_in(&file, 3), None);
        assert_eq!(cookie_in(&file[..file.len() - 2], 0), None);
        assert_eq!(cookie_in(&entry(b"", b"any"), 3).unwrap(), b"any");
    }

    #[test]
    fn what_comes_to_the_front_is_blanked_unless_it_is_wanted() {
        let (to, _server) = UnixStream::pair().unwrap();
        let own = Own { to, root: 1, name: 0, utf8: 0, user_time: 0, activate: 0, state: 0, below: 0 };
        let s = Shared { number: 0, root: 1, user_time: 70, activate: 71, own: Mutex::new(own), seen: Mutex::default(), ended: AtomicBool::new(false) };
        let request = |op: u8, words: &[u32]| {
            let mut out = vec![op, 0];
            out.extend((words.len() as u16 + 1).to_le_bytes());
            words.iter().for_each(|w| out.extend(w.to_le_bytes()));
            out
        };
        let judged = |op: u8, words: &[u32]| {
            let mut r = request(op, words);
            s.judge(&mut r);
            r[0]
        };
        // A window, and a menu, which no window manager is asked about.
        judged(CREATE_WINDOW, &[10, 1, 0, 0, 0, 0, 0]);
        judged(CREATE_WINDOW, &[11, 1, 0, 0, 0, 0, 1 << 9, 1]);
        let asks: [(u8, &[u32]); 5] =
            [(MAP_WINDOW, &[11]), (CONFIGURE_WINDOW, &[10, 1 << 6, 0]), (SET_INPUT_FOCUS, &[10, 0]), (WARP_POINTER, &[0, 10, 0, 0, 0]), (SET_SELECTION_OWNER, &[10, 1, 0])];
        s.seen().until = Some(Instant::now() + SHOWN);
        judged(MAP_WINDOW, &[10]);
        for (op, words) in asks {
            assert_eq!(judged(op, words), op);
        }
        s.seen().until = None;
        s.seen().acted = Some(Instant::now());
        for (op, words) in asks {
            assert_eq!(judged(op, words), NO_OPERATION, "{op}");
        }
        // What is let go of, and other changes of a window, are no one's.
        assert_eq!(judged(SET_SELECTION_OWNER, &[0, 1, 0]), SET_SELECTION_OWNER);
        assert_eq!(judged(CONFIGURE_WINDOW, &[10, 3, 5, 5]), CONFIGURE_WINDOW);
    }

    #[test]
    fn files_go_along_with_the_stream() {
        let (a, b) = UnixStream::pair().unwrap();
        let (mut told, hears) = UnixStream::pair().unwrap();
        let mut files = vec![OwnedFd::from(hears)];
        send(&a, b"hello", &mut files).unwrap();
        assert!(files.is_empty());
        let mut held = b"> ".to_vec();
        while held.len() < 7 {
            receive(&b, &mut held, &mut files).unwrap();
        }
        assert_eq!(held, b"> hello");
        told.write_all(b"x").unwrap();
        let mut got = [0; 1];
        UnixStream::from(files.pop().unwrap()).read_exact(&mut got).unwrap();
        assert_eq!(&got, b"x");
    }
}
