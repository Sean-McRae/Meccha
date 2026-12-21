//! Raw terminal input for the interactive REPL.
//!
//! While an agent turn runs, a small reader thread keeps stdin in raw mode. It
//! routes digits and answer lines to permission/question dialogs, turns lone
//! Esc and Ctrl+C into interrupts, and collects typed lines as steering
//! messages without leaving the running turn.

use std::collections::VecDeque;
use std::io::{IsTerminal, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::Duration;
use tokio::sync::Notify;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LineOutcome {
    Line(String),
    Cancelled,
    Interrupted,
}

struct TermiosGuard {
    fd: libc::c_int,
    original: libc::termios,
}

impl TermiosGuard {
    fn enter() -> Option<Self> {
        if !std::io::stdin().is_terminal() {
            return None;
        }
        let fd = libc::STDIN_FILENO;
        let mut original: libc::termios = unsafe { std::mem::zeroed() };
        if unsafe { libc::tcgetattr(fd, &mut original) } != 0 {
            return None;
        }
        let mut raw = original;
        // Raw keys: Ctrl+C arrives as byte 0x03, Esc as a lone 0x1b.
        raw.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG | libc::IEXTEN);
        raw.c_iflag &= !(libc::IXON | libc::ICRNL);
        raw.c_cc[libc::VMIN] = 1;
        raw.c_cc[libc::VTIME] = 0;
        if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &raw) } != 0 {
            return None;
        }
        Some(Self { fd, original })
    }
}

impl Drop for TermiosGuard {
    fn drop(&mut self) {
        unsafe {
            libc::tcsetattr(self.fd, libc::TCSANOW, &self.original);
        }
    }
}

enum KeyInput {
    Byte(u8),
    Escape,
    Eof,
}

/// Read the next key from raw stdin, combining an arrow-key/CSI escape
/// sequence into an ignored key, and a lone Esc into `Escape`.
fn read_key_direct() -> KeyInput {
    read_key_stoppable(None)
}

fn read_key_stoppable(stop: Option<&AtomicBool>) -> KeyInput {
    loop {
        if stop.map(|flag| flag.load(Ordering::SeqCst)).unwrap_or(false) {
            return KeyInput::Eof;
        }
        let mut pfd = libc::pollfd {
            fd: libc::STDIN_FILENO,
            events: libc::POLLIN,
            revents: 0,
        };
        let ready = unsafe { libc::poll(&mut pfd, 1, 40) };
        if ready < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return KeyInput::Eof;
        }
        if ready == 0 {
            continue;
        }
        if (pfd.revents & libc::POLLIN) == 0 {
            return KeyInput::Eof;
        }
        let mut byte = 0u8;
        let n = unsafe { libc::read(libc::STDIN_FILENO, &mut byte as *mut u8 as *mut libc::c_void, 1) };
        if n == 0 {
            return KeyInput::Eof;
        }
        if n < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return KeyInput::Eof;
        }
        if byte == 0x1b {
            // Give the terminal a short window to deliver the rest of a sequence.
            let mut next = 0u8;
            let mut pfd = libc::pollfd {
                fd: libc::STDIN_FILENO,
                events: libc::POLLIN,
                revents: 0,
            };
            let ready = unsafe { libc::poll(&mut pfd, 1, 25) };
            if ready <= 0 {
                return KeyInput::Escape;
            }
            let n = unsafe { libc::read(libc::STDIN_FILENO, &mut next as *mut u8 as *mut libc::c_void, 1) };
            if n != 1 {
                return KeyInput::Escape;
            }
            if next == b'[' || next == b'O' {
                // Drain CSI / SS3 sequence until its final byte.
                for _ in 0..16 {
                    let mut seq = 0u8;
                    let mut spfd = libc::pollfd {
                        fd: libc::STDIN_FILENO,
                        events: libc::POLLIN,
                        revents: 0,
                    };
                    let sready = unsafe { libc::poll(&mut spfd, 1, 25) };
                    if sready <= 0 || (spfd.revents & libc::POLLIN) == 0 {
                        break;
                    }
                    let sn = unsafe { libc::read(libc::STDIN_FILENO, &mut seq as *mut u8 as *mut libc::c_void, 1) };
                    if sn != 1 {
                        break;
                    }
                    if (0x40..=0x7e).contains(&seq) {
                        break;
                    }
                }
            }
            // Swallow arrow keys and Alt+key combinations, then read the next key.
            continue;
        }
        return KeyInput::Byte(byte);
    }
}

struct SessionState {
    queue: Mutex<VecDeque<u8>>,
    cond: Condvar,
    stop: AtomicBool,
    prompt_active: AtomicBool,
    interrupted: AtomicBool,
    interrupts: Notify,
    steer_enabled: AtomicBool,
    steer_buffer: Mutex<String>,
    steer_pending: Mutex<Vec<u8>>,
    steers: Mutex<VecDeque<String>>,
    steers_notify: Notify,
}

impl SessionState {
    fn request_interrupt(&self) {
        self.interrupted.store(true, Ordering::SeqCst);
        self.steer_buffer.lock().unwrap().clear();
        self.interrupts.notify_one();
    }

    fn push_utf8(&self, byte: u8) {
        let mut pending = self.steer_pending.lock().unwrap();
        pending.push(byte);
        let needed = if byte < 0x80 {
            1
        } else if byte >> 5 == 0b110 {
            2
        } else if byte >> 4 == 0b1110 {
            3
        } else if byte >> 3 == 0b11110 {
            4
        } else {
            1
        };
        if pending.len() >= needed {
            let bytes = std::mem::take(&mut *pending);
            if let Ok(text) = std::str::from_utf8(&bytes) {
                self.steer_buffer.lock().unwrap().push_str(text);
            }
        }
    }

    fn handle_key(&self, key: KeyInput) {
        match key {
            KeyInput::Eof => {
                self.stop.store(true, Ordering::SeqCst);
            }
            KeyInput::Escape => {
                if self.prompt_active.load(Ordering::SeqCst) {
                    let mut queue = self.queue.lock().unwrap();
                    queue.push_back(0x1b);
                    self.cond.notify_all();
                } else {
                    self.request_interrupt();
                }
            }
            KeyInput::Byte(byte) => {
                if self.prompt_active.load(Ordering::SeqCst) {
                    let mut queue = self.queue.lock().unwrap();
                    queue.push_back(byte);
                    self.cond.notify_all();
                    return;
                }
                if !self.steer_enabled.load(Ordering::SeqCst) {
                    if byte == 0x03 {
                        self.request_interrupt();
                    }
                    return;
                }
                match byte {
                    0x03 => self.request_interrupt(),
                    0x04 => {}
                    b'\r' | b'\n' => {
                        let message = {
                            let mut buffer = self.steer_buffer.lock().unwrap();
                            let trimmed = buffer.trim().to_string();
                            buffer.clear();
                            trimmed
                        };
                        self.steer_pending.lock().unwrap().clear();
                        if !message.is_empty() {
                            self.steers.lock().unwrap().push_back(message);
                            self.steers_notify.notify_one();
                        }
                    }
                    0x7f | 0x08 => {
                        self.steer_buffer.lock().unwrap().pop();
                    }
                    0x15 => {
                        // Ctrl+U clears the steer line.
                        self.steer_buffer.lock().unwrap().clear();
                    }
                    0x17 => {
                        // Ctrl+W deletes the previous word.
                        let mut buffer = self.steer_buffer.lock().unwrap();
                        let trimmed = buffer.trim_end().to_string();
                        let cut = trimmed
                            .rfind(char::is_whitespace)
                            .map(|idx| idx + 1)
                            .unwrap_or(0);
                        *buffer = trimmed[..cut].to_string();
                    }
                    b if b >= 0x20 => self.push_utf8(b),
                    _ => {}
                }
            }
        }
    }
}

fn input_loop(session: Arc<InputSession>) {
    while !session.state.stop.load(Ordering::SeqCst) {
        let key = read_key_stoppable(Some(&session.state.stop));
        match key {
            KeyInput::Eof => {
                if session.state.stop.load(Ordering::SeqCst) {
                    break;
                }
                // stdin closed: keep running, just stop listening for keys.
                session.state.stop.store(true, Ordering::SeqCst);
                break;
            }
            other => session.state.handle_key(other),
        }
    }
}

pub struct InputSession {
    state: SessionState,
}

impl InputSession {
    fn new(steer_enabled: bool) -> Self {
        Self {
            state: SessionState {
                queue: Mutex::new(VecDeque::new()),
                cond: Condvar::new(),
                stop: AtomicBool::new(false),
                prompt_active: AtomicBool::new(false),
                interrupted: AtomicBool::new(false),
                interrupts: Notify::new(),
                steer_enabled: AtomicBool::new(steer_enabled),
                steer_buffer: Mutex::new(String::new()),
                steer_pending: Mutex::new(Vec::new()),
                steers: Mutex::new(VecDeque::new()),
                steers_notify: Notify::new(),
            },
        }
    }

    fn next_byte(&self) -> Option<u8> {
        let mut queue = self.state.queue.lock().unwrap();
        loop {
            if let Some(byte) = queue.pop_front() {
                return Some(byte);
            }
            if self.state.stop.load(Ordering::SeqCst) {
                return None;
            }
            let (guard, _) = self
                .state
                .cond
                .wait_timeout(queue, Duration::from_millis(100))
                .unwrap();
            queue = guard;
        }
    }

    pub fn is_interrupted(&self) -> bool {
        self.state.interrupted.load(Ordering::SeqCst)
    }

    pub async fn wait_interrupt(&self) {
        if self.is_interrupted() {
            return;
        }
        self.state.interrupts.notified().await;
    }

    pub fn has_pending_steer(&self) -> bool {
        !self.state.steers.lock().unwrap().is_empty()
    }

    /// Resolve as soon as a steering message has been submitted.
    pub async fn wait_steer(&self) {
        loop {
            let notified = self.state.steers_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.has_pending_steer() {
                return;
            }
            notified.await;
            if self.has_pending_steer() {
                return;
            }
        }
    }
}

static ACTIVE: OnceLock<Mutex<Option<Arc<InputSession>>>> = OnceLock::new();
static BOTTOM_LINE: OnceLock<Mutex<Option<String>>> = OnceLock::new();
static BOTTOM_DRAWN: AtomicBool = AtomicBool::new(false);

fn active_slot() -> &'static Mutex<Option<Arc<InputSession>>> {
    ACTIVE.get_or_init(|| Mutex::new(None))
}

fn bottom_slot() -> &'static Mutex<Option<String>> {
    BOTTOM_LINE.get_or_init(|| Mutex::new(None))
}

pub fn active_session() -> Option<Arc<InputSession>> {
    active_slot().lock().unwrap().clone()
}

/// Read a dialog or selection line with Esc to cancel and Ctrl+C to interrupt.
pub fn read_line_prompt() -> LineOutcome {
    if let Some(session) = active_session() {
        clear_bottom_line();
        session.state.prompt_active.store(true, Ordering::SeqCst);
        let outcome = read_line_from(|| session.next_byte());
        session.state.prompt_active.store(false, Ordering::SeqCst);
        if outcome == LineOutcome::Interrupted {
            session.state.request_interrupt();
        }
        return outcome;
    }
    let Some(_guard) = TermiosGuard::enter() else {
        let mut line = String::new();
        let _ = std::io::stdin().read_line(&mut line);
        return LineOutcome::Line(line.trim().to_string());
    };
    let outcome = read_line_from(|| match read_key_direct() {
        KeyInput::Byte(b) => Some(b),
        KeyInput::Escape => Some(0x1b),
        KeyInput::Eof => None,
    });
    outcome
}

fn read_line_from(mut next: impl FnMut() -> Option<u8>) -> LineOutcome {
    let mut buffer = String::new();
    let mut pending = Vec::new();
    loop {
        let Some(byte) = next() else {
            write_prompt_echo("\n");
            return LineOutcome::Cancelled;
        };
        match byte {
            b'\r' | b'\n' => {
                write_prompt_echo("\n");
                return LineOutcome::Line(buffer.trim().to_string());
            }
            0x03 => {
                write_prompt_echo("^C\n");
                return LineOutcome::Interrupted;
            }
            0x04 => {
                write_prompt_echo("\n");
                return LineOutcome::Cancelled;
            }
            0x1b => {
                write_prompt_echo("\n");
                return LineOutcome::Cancelled;
            }
            0x7f | 0x08 => {
                if buffer.pop().is_some() {
                    write_prompt_echo("\x08 \x08");
                }
            }
            0x15 => {
                let count = buffer.chars().count();
                for _ in 0..count {
                    write_prompt_echo("\x08 \x08");
                }
                buffer.clear();
            }
            b if b >= 0x20 => {
                pending.push(b);
                let needed = if b < 0x80 {
                    1
                } else if b >> 5 == 0b110 {
                    2
                } else if b >> 4 == 0b1110 {
                    3
                } else if b >> 3 == 0b11110 {
                    4
                } else {
                    1
                };
                if pending.len() >= needed {
                    let bytes = std::mem::take(&mut pending);
                    if let Ok(text) = std::str::from_utf8(&bytes) {
                        buffer.push_str(text);
                        write_prompt_echo(text);
                    }
                }
            }
            _ => {}
        }
    }
}

fn write_prompt_echo(text: &str) {
    write_stdout(text);
}

/// Write text to stdout, keeping the live steer composer line intact.
pub fn write_stdout(text: &str) {
    let rendered = crate::theme::paint_canvas(text, true);
    let mut out = std::io::stdout().lock();
    erase_bottom(&mut out);
    let _ = out.write_all(rendered.as_bytes());
    if text.ends_with('\n') {
        restore_bottom(&mut out);
    }
    let _ = out.flush();
}

fn erase_bottom(out: &mut impl Write) {
    if BOTTOM_DRAWN.swap(false, Ordering::SeqCst) {
        let _ = out.write_all(b"\r\x1b[K");
    }
}

fn restore_bottom(out: &mut impl Write) {
    let Some(line) = bottom_slot().lock().unwrap().clone() else {
        return;
    };
    if line.is_empty() {
        return;
    }
    let rendered = crate::theme::paint_canvas(&line, true);
    let _ = out.write_all(b"\r\x1b[K");
    let _ = out.write_all(rendered.as_bytes());
    BOTTOM_DRAWN.store(true, Ordering::SeqCst);
}

/// Store the current bottom composer line. Returns true when its content changed.
pub fn set_bottom_line(line: Option<String>) -> bool {
    let mut slot = bottom_slot().lock().unwrap();
    if *slot == line {
        return false;
    }
    *slot = line;
    true
}

pub fn draw_bottom_line() {
    let mut out = std::io::stdout().lock();
    erase_bottom(&mut out);
    restore_bottom(&mut out);
    let _ = out.flush();
}

pub fn clear_bottom_line() {
    let changed = set_bottom_line(None);
    if changed || BOTTOM_DRAWN.load(Ordering::SeqCst) {
        let mut out = std::io::stdout().lock();
        erase_bottom(&mut out);
        let _ = out.flush();
    }
}

/// A live input session for one interactive turn.
pub struct TurnInput {
    session: Arc<InputSession>,
    guard: Option<TermiosGuard>,
    handle: Option<JoinHandle<()>>,
}

impl TurnInput {
    pub fn start(steer_enabled: bool) -> Option<Self> {
        let guard = TermiosGuard::enter()?;
        let session = Arc::new(InputSession::new(steer_enabled));
        *active_slot().lock().unwrap() = Some(session.clone());
        let thread_session = session.clone();
        let handle = std::thread::spawn(move || {
            input_loop(thread_session);
        });
        Some(Self {
            session,
            guard: Some(guard),
            handle: Some(handle),
        })
    }

    pub fn session(&self) -> Arc<InputSession> {
        self.session.clone()
    }
}

impl Drop for TurnInput {
    fn drop(&mut self) {
        self.session.state.stop.store(true, Ordering::SeqCst);
        {
            let _queue = self.session.state.queue.lock().unwrap();
            self.session.state.cond.notify_all();
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        self.guard.take();
        {
            let mut slot = active_slot().lock().unwrap();
            if slot
                .as_ref()
                .map(|active| Arc::ptr_eq(active, &self.session))
                .unwrap_or(false)
            {
                *slot = None;
            }
        }
        self.session.state.steer_buffer.lock().unwrap().clear();
        self.session.state.steers.lock().unwrap().clear();
        clear_bottom_line();
    }
}

/// Queue a follow-up message typed while a turn is running.
pub fn drain_steers() -> Vec<String> {
    let Some(session) = active_session() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut steers = session.state.steers.lock().unwrap();
    while let Some(message) = steers.pop_front() {
        out.push(message);
    }
    out
}

/// Snapshot of the live composer for the renderer: (typed text, queued count).
pub fn steer_snapshot() -> Option<(String, usize)> {
    let session = active_session()?;
    if !session.state.steer_enabled.load(Ordering::SeqCst) {
        return None;
    }
    if session.state.prompt_active.load(Ordering::SeqCst) {
        return None;
    }
    let text = session.state.steer_buffer.lock().unwrap().clone();
    let queued = session.state.steers.lock().unwrap().len();
    Some((text, queued))
}

/// True when the turn has a live raw-input session with the composer enabled.
pub fn steer_enabled() -> bool {
    active_session()
        .map(|session| session.state.steer_enabled.load(Ordering::SeqCst))
        .unwrap_or(false)
}
