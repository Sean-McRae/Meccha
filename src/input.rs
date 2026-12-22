//! Raw terminal input for the interactive REPL.
//!
//! While an agent turn runs, a small reader thread keeps stdin in raw mode and
//! decodes keys (arrows, UTF-8, bracketed paste). While a dialog is open every
//! key is routed to it; otherwise lone Esc and Ctrl+C interrupt the turn and
//! typed lines become steering messages without leaving the running turn.

use std::collections::VecDeque;
use std::io::{IsTerminal, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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

// ── Terminal restore on exit signals ────────────────────────────────────────

/// Terminal attributes from before Meccha changed anything.
static STARTUP_TERMIOS: OnceLock<Option<libc::termios>> = OnceLock::new();
/// Bracketed paste is on (a turn is running).
static PASTE_ON: AtomicBool = AtomicBool::new(false);
/// Write end of the pipe the signal handler pokes.
static SIGNAL_PIPE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

/// Put the terminal back the way the user had it: leave the viewer's
/// alternate screen, reset attributes, turn bracketed paste off, show the
/// cursor, restore the startup termios, and end on a fresh line. Safe to
/// call from any exit path.
pub fn restore_terminal() {
    if std::io::stdout().is_terminal() {
        let mut seq = String::new();
        if crate::viewer::term::is_active() {
            seq.push_str("\x1b[?7h\x1b[?1049l");
        }
        seq.push_str("\x1b[0m\x1b[?2026l");
        seq.push_str(crate::panel::mouse_off_sequence());
        if PASTE_ON.load(Ordering::SeqCst) {
            seq.push_str("\x1b[?2004l");
        }
        seq.push_str("\x1b[?25h\r\n");
        let mut out = std::io::stdout().lock();
        let _ = out.write_all(seq.as_bytes());
        let _ = out.flush();
    }
    if let Some(Some(termios)) = STARTUP_TERMIOS.get() {
        unsafe {
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, termios);
        }
    }
}

/// The line to print when Meccha exits on a signal (the resume hint).
static EXIT_NOTE: Mutex<Option<String>> = Mutex::new(None);

/// Set (or clear) what a signal exit prints after restoring the terminal.
pub fn set_exit_note(note: Option<String>) {
    *EXIT_NOTE.lock().unwrap_or_else(|p| p.into_inner()) = note;
}

extern "C" fn on_exit_signal(signal: libc::c_int) {
    // Async-signal-safe: hand the signal to the watcher thread.
    let fd = SIGNAL_PIPE.load(Ordering::SeqCst);
    let byte = signal as u8;
    unsafe {
        libc::write(fd, &byte as *const u8 as *const libc::c_void, 1);
    }
}

/// Restore the terminal and exit with 128 + signal number on SIGTERM,
/// SIGHUP, or SIGQUIT, even while a dialog or turn holds the terminal in raw
/// mode with the cursor hidden. Call once at interactive startup.
pub fn install_exit_handlers() {
    install_exit_handlers_for(&[libc::SIGTERM, libc::SIGHUP, libc::SIGQUIT]);
}

/// Headless runs also stop on Ctrl+C (SIGINT); interactive mode reads Ctrl+C
/// as a key instead.
pub fn install_headless_exit_handlers() {
    install_exit_handlers_for(&[libc::SIGTERM, libc::SIGHUP, libc::SIGQUIT, libc::SIGINT]);
}

fn install_exit_handlers_for(signals: &[libc::c_int]) {
    if STARTUP_TERMIOS.get().is_some() {
        return;
    }
    let saved = std::io::stdin().is_terminal().then(|| {
        let mut termios: libc::termios = unsafe { std::mem::zeroed() };
        (unsafe { libc::tcgetattr(libc::STDIN_FILENO, &mut termios) } == 0).then_some(termios)
    });
    let _ = STARTUP_TERMIOS.set(saved.flatten());
    let mut fds = [0 as libc::c_int; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return;
    }
    SIGNAL_PIPE.store(fds[1], Ordering::SeqCst);
    let read_fd = fds[0];
    std::thread::spawn(move || {
        let mut byte = 0u8;
        loop {
            let n = unsafe { libc::read(read_fd, &mut byte as *mut u8 as *mut libc::c_void, 1) };
            if n == 1 {
                crate::tools::shell::stop_all_commands();
                restore_terminal();
                if let Some(note) = EXIT_NOTE.lock().unwrap_or_else(|p| p.into_inner()).clone() {
                    let mut out = std::io::stdout().lock();
                    let _ = writeln!(out, "{note}");
                    let _ = out.flush();
                }
                std::process::exit(128 + byte as i32);
            }
            if n == 0 || (n < 0 && std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted) {
                return;
            }
        }
    });
    for &signal in signals {
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = on_exit_signal as *const () as usize;
            action.sa_flags = libc::SA_RESTART;
            libc::sigemptyset(&mut action.sa_mask);
            libc::sigaction(signal, &action, std::ptr::null_mut());
        }
    }
}

/// One decoded key press. Escape sequences (arrows, Home/End, Shift+Tab),
/// UTF-8 characters, and bracketed pastes arrive as a single value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Enter,
    AltEnter,
    Tab,
    BackTab,
    Backspace,
    Delete,
    Esc,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    /// Alt/Ctrl+Left (or Alt+B): one word back.
    WordLeft,
    /// Alt/Ctrl+Right (or Alt+F): one word forward.
    WordRight,
    PageUp,
    PageDown,
    /// Ctrl + a lower-case letter, e.g. `Ctrl('c')`.
    Ctrl(char),
    /// Text delivered by a bracketed paste, newlines normalized to `\n`.
    Paste(String),
    /// SGR mouse report (only while the agent panel has focus): button code,
    /// 1-based column and row, press (true) or release.
    Mouse { button: u16, col: usize, row: usize, press: bool },
    /// Cursor position report (`ESC [ row ; col R`), 1-based.
    CursorPos { row: usize, col: usize },
    Unknown,
}

/// The raw-input reader thread's view of a key, including end of input.
enum KeyInput {
    Key(Key),
    Eof,
}

enum RawRead {
    Byte(u8),
    Timeout,
    Eof,
}

/// Read one byte from stdin, waiting at most `timeout_ms` (negative waits forever).
fn read_raw_byte(timeout_ms: i32) -> RawRead {
    loop {
        let mut pfd = libc::pollfd {
            fd: libc::STDIN_FILENO,
            events: libc::POLLIN,
            revents: 0,
        };
        let ready = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
        if ready < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return RawRead::Eof;
        }
        if ready == 0 {
            return RawRead::Timeout;
        }
        if (pfd.revents & libc::POLLIN) == 0 {
            return RawRead::Eof;
        }
        let mut byte = 0u8;
        let n = unsafe { libc::read(libc::STDIN_FILENO, &mut byte as *mut u8 as *mut libc::c_void, 1) };
        if n == 1 {
            return RawRead::Byte(byte);
        }
        if n < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
            continue;
        }
        return RawRead::Eof;
    }
}

/// Decode one key whose first byte is `first`. `next(timeout_ms)` returns the
/// following byte, or `None` when nothing arrives in time. A lone Esc is told
/// apart from an escape sequence by the short gap after it.
fn decode_key(first: u8, next: &mut dyn FnMut(i32) -> Option<u8>) -> Key {
    const SEQ_GAP_MS: i32 = 30;
    // A lone Esc interrupts the turn, so be generous before deciding an Esc
    // stands alone: Windows Terminal/ConPTY (WSL) and SSH can deliver an
    // arrow key's `ESC [ A` in pieces, and a split sequence must never read as
    // Esc. 75ms is still well below what a person perceives as lag.
    const ESC_ALONE_MS: i32 = 75;
    match first {
        0x1b => {
            let Some(second) = next(ESC_ALONE_MS) else {
                return Key::Esc;
            };
            match second {
                b'[' => decode_csi(next),
                b'O' => match next(SEQ_GAP_MS) {
                    Some(b'A') => Key::Up,
                    Some(b'B') => Key::Down,
                    Some(b'C') => Key::Right,
                    Some(b'D') => Key::Left,
                    Some(b'H') => Key::Home,
                    Some(b'F') => Key::End,
                    Some(b'M') => Key::Enter,
                    _ => Key::Unknown,
                },
                b'\r' | b'\n' => Key::AltEnter,
                b'b' => Key::WordLeft,
                b'f' => Key::WordRight,
                0x1b => Key::Esc,
                0x7f => Key::Ctrl('w'),
                _ => Key::Unknown,
            }
        }
        b'\r' | b'\n' => Key::Enter,
        b'\t' => Key::Tab,
        0x7f | 0x08 => Key::Backspace,
        0x00 => Key::Unknown,
        0x01..=0x1a => Key::Ctrl((b'a' + first - 1) as char),
        0x1c..=0x1f => Key::Unknown,
        b if b < 0x80 => Key::Char(b as char),
        b => {
            let needed = if b >> 5 == 0b110 {
                2
            } else if b >> 4 == 0b1110 {
                3
            } else if b >> 3 == 0b11110 {
                4
            } else {
                return Key::Unknown;
            };
            let mut bytes = vec![b];
            while bytes.len() < needed {
                match next(SEQ_GAP_MS) {
                    Some(c) if c & 0xc0 == 0x80 => bytes.push(c),
                    _ => return Key::Unknown,
                }
            }
            std::str::from_utf8(&bytes)
                .ok()
                .and_then(|s| s.chars().next())
                .map(Key::Char)
                .unwrap_or(Key::Unknown)
        }
    }
}

fn decode_csi(next: &mut dyn FnMut(i32) -> Option<u8>) -> Key {
    let mut params = String::new();
    let final_byte = loop {
        let Some(byte) = next(30) else {
            return Key::Unknown;
        };
        if (0x40..=0x7e).contains(&byte) {
            break byte;
        }
        if params.len() > 24 {
            return Key::Unknown;
        }
        params.push(byte as char);
    };
    let first_param = params.split(';').next().unwrap_or("");
    if let Some(mouse) = params.strip_prefix('<') {
        let nums: Vec<usize> = mouse.split(';').filter_map(|n| n.parse().ok()).collect();
        return match (nums.as_slice(), final_byte) {
            ([button, col, row], b'M' | b'm') => Key::Mouse {
                button: *button as u16,
                col: *col,
                row: *row,
                press: final_byte == b'M',
            },
            _ => Key::Unknown,
        };
    }
    if final_byte == b'R' {
        let nums: Vec<usize> = params.split(';').filter_map(|n| n.parse().ok()).collect();
        if let [row, col] = nums.as_slice() {
            return Key::CursorPos { row: *row, col: *col };
        }
    }
    // `ESC [ 1 ; m D`: an arrow with modifiers (m - 1 is a bit set: shift 1,
    // alt 2, ctrl 4). Alt or Ctrl with Left/Right moves by word.
    let word_mod = params
        .split(';')
        .nth(1)
        .and_then(|m| m.parse::<u8>().ok())
        .map(|m| m.saturating_sub(1) & 0b110 != 0)
        .unwrap_or(false);
    match final_byte {
        b'A' => Key::Up,
        b'B' => Key::Down,
        b'C' if word_mod => Key::WordRight,
        b'D' if word_mod => Key::WordLeft,
        b'C' => Key::Right,
        b'D' => Key::Left,
        b'H' => Key::Home,
        b'F' => Key::End,
        b'Z' => Key::BackTab,
        b'~' => match first_param {
            "1" | "7" => Key::Home,
            "4" | "8" => Key::End,
            "3" => Key::Delete,
            "5" => Key::PageUp,
            "6" => Key::PageDown,
            "200" => Key::Paste(read_paste(next)),
            _ => Key::Unknown,
        },
        _ => Key::Unknown,
    }
}

/// Collect a bracketed paste up to the closing `ESC [ 201 ~`.
fn read_paste(next: &mut dyn FnMut(i32) -> Option<u8>) -> String {
    const END: &[u8] = b"\x1b[201~";
    let mut bytes: Vec<u8> = Vec::new();
    while let Some(byte) = next(500) {
        bytes.push(byte);
        if bytes.ends_with(END) {
            bytes.truncate(bytes.len() - END.len());
            break;
        }
        if bytes.len() > 1 << 20 {
            break;
        }
    }
    String::from_utf8_lossy(&bytes).replace("\r\n", "\n").replace('\r', "\n")
}

/// Read the next key from the terminal, polling `stop` so the reader thread
/// can exit promptly.
fn read_key_stoppable(stop: Option<&AtomicBool>) -> KeyInput {
    loop {
        if stop.map(|flag| flag.load(Ordering::SeqCst)).unwrap_or(false) {
            return KeyInput::Eof;
        }
        match read_raw_byte(40) {
            RawRead::Timeout => continue,
            RawRead::Eof => return KeyInput::Eof,
            RawRead::Byte(first) => {
                let mut next = |timeout: i32| match read_raw_byte(timeout) {
                    RawRead::Byte(b) => Some(b),
                    _ => None,
                };
                return KeyInput::Key(decode_key(first, &mut next));
            }
        }
    }
}

/// Read one key from a terminal already in raw mode (the full-screen
/// viewer), decoded like the composer's keys: pastes, mouse reports, word
/// moves. `Ok(None)` after `timeout`; `Err(())` when stdin closed.
pub fn read_key(timeout: Duration) -> Result<Option<Key>, ()> {
    read_key_timeout(timeout)
}

/// Read one key directly from the terminal with a timeout (`None` on timeout).
/// `Err(())` means stdin closed.
fn read_key_timeout(timeout: Duration) -> Result<Option<Key>, ()> {
    match read_raw_byte(timeout.as_millis().min(i32::MAX as u128) as i32) {
        RawRead::Timeout => Ok(None),
        RawRead::Eof => Err(()),
        RawRead::Byte(first) => {
            let mut next = |timeout: i32| match read_raw_byte(timeout) {
                RawRead::Byte(b) => Some(b),
                _ => None,
            };
            Ok(Some(decode_key(first, &mut next)))
        }
    }
}

struct SessionState {
    queue: Mutex<VecDeque<Key>>,
    cond: Condvar,
    stop: AtomicBool,
    prompt_active: AtomicBool,
    interrupted: AtomicBool,
    interrupts: Notify,
    steer_enabled: AtomicBool,
    /// The live composer's draft, edited with the same [`LineEditor`] as
    /// dialog inputs.
    steer_buffer: Mutex<LineEditor>,
    steers: Mutex<VecDeque<String>>,
    steers_notify: Notify,
}

impl SessionState {
    /// Stop the turn. The draft and queued messages are kept: they return to
    /// the composer when the turn ends, so nothing typed is ever lost.
    fn request_interrupt(&self) {
        self.interrupted.store(true, Ordering::SeqCst);
        self.interrupts.notify_one();
    }

    fn handle_key(&self, key: KeyInput) {
        let key = match key {
            KeyInput::Eof => {
                self.stop.store(true, Ordering::SeqCst);
                return;
            }
            KeyInput::Key(key) => key,
        };
        if self.prompt_active.load(Ordering::SeqCst) {
            // A dialog owns the keyboard: hand it every key, including
            // arrows, Esc, and Ctrl+C.
            let mut queue = self.queue.lock().unwrap();
            queue.push_back(key);
            self.cond.notify_all();
            return;
        }
        if self.steer_enabled.load(Ordering::SeqCst) && self.panel_key(&key) {
            return;
        }
        match key {
            Key::Esc => self.request_interrupt(),
            // Ctrl+C clears a draft first, like the idle composer; on an
            // empty composer it stops the turn.
            Key::Ctrl('c') => {
                let mut buffer = self.steer_buffer.lock().unwrap();
                if buffer.text.is_empty() || !self.steer_enabled.load(Ordering::SeqCst) {
                    drop(buffer);
                    self.request_interrupt();
                } else {
                    buffer.clear();
                }
            }
            // Ctrl+O opens the transcript now, live, like the agent panel's
            // `main` row; the turn keeps running underneath.
            Key::Ctrl('o') => {
                crate::panel::open(&crate::panel::Target::Main);
            }
            // Shift+Tab cycles the permission mode of the running agent; the
            // next permission check reads it.
            Key::BackTab => cycle_turn_mode(),
            _ if !self.steer_enabled.load(Ordering::SeqCst) => {}
            Key::Enter => {
                let message = {
                    let mut buffer = self.steer_buffer.lock().unwrap();
                    buffer.take().trim().to_string()
                };
                if message.starts_with('/') {
                    // Slash commands run after the turn; never sent to the model.
                    QUEUED_COMMANDS.lock().unwrap().push(message);
                } else if !message.is_empty() {
                    self.steers.lock().unwrap().push_back(message);
                    self.steers_notify.notify_one();
                }
            }
            Key::AltEnter | Key::Ctrl('j') => {
                self.steer_buffer.lock().unwrap().insert_text("\n");
            }
            // ↑ on an empty composer takes the newest queued message (or
            // queued command) back for editing.
            Key::Up => {
                let mut buffer = self.steer_buffer.lock().unwrap();
                if buffer.text.is_empty() {
                    if let Some(last) = self.steers.lock().unwrap().pop_back() {
                        buffer.set(last);
                    } else if let Some(last) = QUEUED_COMMANDS.lock().unwrap().pop() {
                        buffer.set(last);
                    }
                }
            }
            key => {
                let _ = self.steer_buffer.lock().unwrap().apply(&key);
            }
        }
    }
}

impl SessionState {
    /// Keys for the agent panel. ↓ on an empty composer moves focus into
    /// the panel; there ↑/↓ select, Enter (or a click) opens the agent's
    /// session in the viewer, Esc returns to the composer. Typing returns
    /// to the composer too. Returns true when the key was used.
    fn panel_key(&self, key: &Key) -> bool {
        if !crate::panel::focused() {
            if *key == Key::Down && self.steer_buffer.lock().unwrap().text.is_empty() && crate::panel::has_agents() {
                return crate::panel::focus();
            }
            return false;
        }
        match key {
            Key::Up => {
                crate::panel::step(-1);
            }
            Key::Down => {
                crate::panel::step(1);
            }
            Key::Enter | Key::Right => {
                if let Some(target) = crate::panel::selected() {
                    crate::panel::open(&target);
                }
            }
            Key::Esc | Key::Left => crate::panel::unfocus(),
            Key::Mouse { button, row, press, .. } => match (*button, *press) {
                (0, true) => crate::panel::click(*row),
                (64, _) => {
                    crate::panel::step(-1);
                }
                (65, _) => {
                    crate::panel::step(1);
                }
                _ => {}
            },
            Key::CursorPos { row, .. } => {
                if let Some(target) = crate::panel::cursor_report(*row) {
                    crate::panel::open(&target);
                }
            }
            // Ctrl+O and Ctrl+C keep their meaning; anything typed goes to
            // the composer.
            Key::Ctrl('o') | Key::Ctrl('c') => {
                crate::panel::unfocus();
                return false;
            }
            Key::Unknown => {}
            _ => {
                crate::panel::unfocus();
                return false;
            }
        }
        true
    }
}

/// `/command` lines typed during a turn, in order.
static QUEUED_COMMANDS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Drain the `/command` lines typed during the turn, oldest first.
pub fn take_queued_commands() -> Vec<String> {
    std::mem::take(&mut *QUEUED_COMMANDS.lock().unwrap())
}

/// How many `/command` lines are waiting for the turn to end.
pub fn queued_command_count() -> usize {
    QUEUED_COMMANDS.lock().unwrap().len()
}

/// The `/command` lines waiting for the turn to end, oldest first.
pub fn queued_commands() -> Vec<String> {
    QUEUED_COMMANDS.lock().unwrap().clone()
}

/// Byte index where Ctrl+W should cut when the cursor is at byte `cursor`:
/// skip trailing whitespace, then the word before it.
pub(crate) fn delete_word_before(text: &str, cursor: usize) -> usize {
    let head = &text[..cursor];
    let trimmed = head.trim_end();
    trimmed
        .char_indices()
        .rev()
        .find(|(_, ch)| ch.is_whitespace())
        .map(|(idx, ch)| idx + ch.len_utf8())
        .unwrap_or(0)
}

fn input_loop(session: Arc<InputSession>) {
    while !session.state.stop.load(Ordering::SeqCst) {
        let key = read_key_stoppable(Some(&session.state.stop));
        match key {
            KeyInput::Eof => {
                // Either we were asked to stop or stdin closed: stop listening.
                session.state.stop.store(true, Ordering::SeqCst);
                session.state.cond.notify_all();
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
                steer_buffer: Mutex::new(LineEditor::multiline()),
                steers: Mutex::new(VecDeque::new()),
                steers_notify: Notify::new(),
            },
        }
    }

    /// Wait for the next key routed to a dialog. `Ok(None)` on timeout,
    /// `Err(())` when the reader stopped (stdin closed or turn ended).
    fn next_key(&self, timeout: Duration) -> Result<Option<Key>, ()> {
        let deadline = std::time::Instant::now() + timeout;
        let mut queue = self.state.queue.lock().unwrap();
        loop {
            if let Some(key) = queue.pop_front() {
                return Ok(Some(key));
            }
            if self.state.stop.load(Ordering::SeqCst) {
                return Err(());
            }
            let now = std::time::Instant::now();
            if now >= deadline {
                return Ok(None);
            }
            let (guard, _) = self
                .state
                .cond
                .wait_timeout(queue, (deadline - now).min(Duration::from_millis(100)))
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

fn active_slot() -> &'static Mutex<Option<Arc<InputSession>>> {
    ACTIVE.get_or_init(|| Mutex::new(None))
}

pub fn active_session() -> Option<Arc<InputSession>> {
    active_slot().lock().unwrap().clone()
}

// ── Dialog state ────────────────────────────────────────────────────────────

/// True while a permission/question dialog is drawn. The live region must not
/// draw, and other output is deferred until the dialog closes.
static PROMPT_READY: AtomicBool = AtomicBool::new(false);

/// Called by the renderer after it has handled `PromptActive(true)`: pending
/// scrollback (the tool header) is printed and the live region is cleared.
pub fn prompt_ready() {
    PROMPT_READY.store(true, Ordering::SeqCst);
}

/// Wait up to `timeout` for the renderer's [`prompt_ready`] acknowledgement,
/// then consume it. Only meaningful while a turn is running.
pub fn wait_prompt_ready(timeout: Duration) {
    if active_session().is_some() {
        let deadline = std::time::Instant::now() + timeout;
        while !PROMPT_READY.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    PROMPT_READY.store(false, Ordering::SeqCst);
}

/// Exclusive keyboard access for a dialog. While a turn runs, keys come from
/// the reader thread (which stops treating Esc as an interrupt); otherwise the
/// terminal is put in raw mode for the reader's lifetime.
pub struct KeyReader {
    session: Option<Arc<InputSession>>,
    _guard: Option<TermiosGuard>,
}

impl KeyReader {
    /// `None` when stdin is not an interactive terminal.
    pub fn open() -> Option<Self> {
        if let Some(session) = active_session() {
            if !session.state.stop.load(Ordering::SeqCst) {
                session.state.queue.lock().unwrap().clear();
                session.state.prompt_active.store(true, Ordering::SeqCst);
                return Some(Self {
                    session: Some(session),
                    _guard: None,
                });
            }
        }
        let guard = TermiosGuard::enter()?;
        Some(Self {
            session: None,
            _guard: Some(guard),
        })
    }

    /// Next key, `Ok(None)` after `timeout` without input, `Err(())` if input closed.
    pub fn read(&mut self, timeout: Duration) -> Result<Option<Key>, ()> {
        match &self.session {
            Some(session) => session.next_key(timeout),
            None => read_key_timeout(timeout),
        }
    }

    /// Interrupt the running turn (Ctrl+C inside a dialog).
    pub fn interrupt_turn(&self) {
        if let Some(session) = &self.session {
            session.state.request_interrupt();
        }
    }
}

impl Drop for KeyReader {
    fn drop(&mut self) {
        if let Some(session) = &self.session {
            session.state.queue.lock().unwrap().clear();
            session.state.prompt_active.store(false, Ordering::SeqCst);
        }
    }
}

/// Read a dialog or selection line with Esc to cancel and Ctrl+C to interrupt.
pub fn read_line_prompt() -> LineOutcome {
    if active_session().is_none() && !std::io::stdin().is_terminal() {
        let mut line = String::new();
        let _ = std::io::stdin().read_line(&mut line);
        return LineOutcome::Line(line.trim().to_string());
    }
    clear_bottom_line();
    let Some(mut reader) = KeyReader::open() else {
        let mut line = String::new();
        let _ = std::io::stdin().read_line(&mut line);
        return LineOutcome::Line(line.trim().to_string());
    };
    let (outcome, echo) = read_line_from(|| loop {
        match reader.read(Duration::from_millis(250)) {
            Ok(Some(key)) => return Some(key),
            Ok(None) => continue,
            Err(()) => return None,
        }
    });
    write_prompt_echo(&echo);
    if outcome == LineOutcome::Interrupted {
        reader.interrupt_turn();
    }
    outcome
}

/// A single-line editor: insert anywhere, ←/→/Home/End, Backspace/Delete,
/// Ctrl+U/Ctrl+W, and pastes (newlines become spaces). Echo is written
/// incrementally; the final echo chunk (newline or `^C`) is returned so the
/// caller can write it after the outcome is known.
fn read_line_from(mut next: impl FnMut() -> Option<Key>) -> (LineOutcome, String) {
    let mut editor = LineEditor::default();
    loop {
        let Some(key) = next() else {
            return (LineOutcome::Cancelled, "\n".to_string());
        };
        match key {
            Key::Enter => return (LineOutcome::Line(editor.text.trim().to_string()), "\n".to_string()),
            Key::Ctrl('c') => return (LineOutcome::Interrupted, "^C\n".to_string()),
            Key::Ctrl('d') if editor.text.is_empty() => return (LineOutcome::Cancelled, "\n".to_string()),
            Key::Esc => return (LineOutcome::Cancelled, "\n".to_string()),
            other => {
                let echo = editor.apply(&other);
                if !echo.is_empty() {
                    write_prompt_echo(&echo);
                }
            }
        }
    }
}

/// Text buffer with a cursor (byte index) that renders terminal echo for each
/// edit, measuring in display columns so wide characters erase correctly.
///
/// One implementation serves every raw-mode text field: dialog inputs
/// (single line) and the composer that stays live while a turn runs
/// (`multiline`: pastes keep their newlines, Home/End/Ctrl+U/Ctrl+K act on
/// the cursor's line).
#[derive(Default)]
pub(crate) struct LineEditor {
    pub(crate) text: String,
    pub(crate) cursor: usize,
    pub(crate) multiline: bool,
}

/// Byte index of the start of the word before `cursor` (Alt+Left).
pub(crate) fn word_start_before(text: &str, cursor: usize) -> usize {
    delete_word_before(text, cursor)
}

/// Byte index just past the word after `cursor` (Alt+Right): skip
/// whitespace, then the word.
pub(crate) fn word_end_after(text: &str, cursor: usize) -> usize {
    let tail = &text[cursor..];
    let start = tail.len() - tail.trim_start().len();
    tail[start..]
        .char_indices()
        .find(|(_, ch)| ch.is_whitespace())
        .map(|(idx, _)| cursor + start + idx)
        .unwrap_or(text.len())
}

fn cursor_left(cols: usize) -> String {
    if cols == 0 {
        String::new()
    } else {
        format!("\x1b[{cols}D")
    }
}

impl LineEditor {
    pub(crate) fn multiline() -> Self {
        Self { multiline: true, ..Self::default() }
    }

    /// Replace the whole text, cursor at the end.
    pub(crate) fn set(&mut self, text: String) {
        self.cursor = text.len();
        self.text = text;
    }

    pub(crate) fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
    }

    pub(crate) fn take(&mut self) -> String {
        self.cursor = 0;
        std::mem::take(&mut self.text)
    }

    /// Insert at the cursor without producing echo (text from outside the
    /// keyboard, e.g. keys typed while a dialog was open).
    pub(crate) fn insert_text(&mut self, s: &str) {
        self.text.insert_str(self.cursor, s);
        self.cursor += s.len();
    }

    /// Start of the cursor's line (0 unless multiline).
    fn line_start(&self) -> usize {
        self.text[..self.cursor].rfind('\n').map(|i| i + 1).unwrap_or(0)
    }

    /// End of the cursor's line.
    fn line_end(&self) -> usize {
        self.text[self.cursor..].find('\n').map(|i| self.cursor + i).unwrap_or(self.text.len())
    }

    fn prev_boundary(&self) -> Option<usize> {
        self.text[..self.cursor].char_indices().next_back().map(|(i, _)| i)
    }

    fn next_boundary(&self) -> Option<usize> {
        self.text[self.cursor..].chars().next().map(|ch| self.cursor + ch.len_utf8())
    }

    /// Echo that redraws from `from` (byte index, at or before the old cursor)
    /// to the end, erasing `erased_cols` trailing columns, then parks the
    /// terminal cursor at `self.cursor`. `old_cursor_cols` is the width between
    /// `from` and the old cursor position.
    fn redraw_tail(&self, from: usize, old_cursor_cols: usize, erased_cols: usize) -> String {
        let tail = &self.text[from..];
        let mut out = cursor_left(old_cursor_cols);
        out.push_str(tail);
        out.push_str(&" ".repeat(erased_cols));
        let after = crate::theme::str_width(&self.text[self.cursor..]) + erased_cols;
        out.push_str(&cursor_left(after));
        out
    }

    /// Apply an editing key and return the echo to write.
    pub(crate) fn apply(&mut self, key: &Key) -> String {
        match key {
            Key::Char(ch) => self.insert(&ch.to_string()),
            Key::Paste(text) if self.multiline => {
                let clean: String = text.chars().filter(|c| *c == '\n' || *c == '\t' || !c.is_control()).collect();
                self.insert(&clean)
            }
            Key::Paste(text) => {
                let flat: String = text
                    .chars()
                    .map(|c| if c == '\n' || c == '\t' { ' ' } else { c })
                    .filter(|c| !c.is_control())
                    .collect();
                self.insert(&flat)
            }
            Key::Backspace | Key::Ctrl('h') => {
                let Some(prev) = self.prev_boundary() else {
                    return String::new();
                };
                let removed = crate::theme::str_width(&self.text[prev..self.cursor]);
                self.text.replace_range(prev..self.cursor, "");
                self.cursor = prev;
                self.redraw_tail(prev, removed, removed)
            }
            Key::Delete => {
                let Some(next) = self.next_boundary() else {
                    return String::new();
                };
                let removed = crate::theme::str_width(&self.text[self.cursor..next]);
                self.text.replace_range(self.cursor..next, "");
                self.redraw_tail(self.cursor, 0, removed)
            }
            Key::Left | Key::Ctrl('b') => match self.prev_boundary() {
                Some(prev) => {
                    let cols = crate::theme::str_width(&self.text[prev..self.cursor]);
                    self.cursor = prev;
                    cursor_left(cols)
                }
                None => String::new(),
            },
            Key::Right | Key::Ctrl('f') => match self.next_boundary() {
                Some(next) => {
                    let echo = self.text[self.cursor..next].to_string();
                    self.cursor = next;
                    echo
                }
                None => String::new(),
            },
            Key::WordLeft => {
                let to = word_start_before(&self.text, self.cursor);
                let cols = crate::theme::str_width(&self.text[to..self.cursor]);
                self.cursor = to;
                cursor_left(cols)
            }
            Key::WordRight => {
                let to = word_end_after(&self.text, self.cursor);
                let echo = self.text[self.cursor..to].to_string();
                self.cursor = to;
                echo
            }
            Key::Home | Key::Ctrl('a') => {
                let start = self.line_start();
                let cols = crate::theme::str_width(&self.text[start..self.cursor]);
                self.cursor = start;
                cursor_left(cols)
            }
            Key::End | Key::Ctrl('e') => {
                let end = self.line_end();
                let echo = self.text[self.cursor..end].to_string();
                self.cursor = end;
                echo
            }
            Key::Ctrl('u') => {
                let start = self.line_start();
                let removed = crate::theme::str_width(&self.text[start..self.cursor]);
                self.text.replace_range(start..self.cursor, "");
                self.cursor = start;
                self.redraw_tail(start, removed, removed)
            }
            Key::Ctrl('k') => {
                let end = self.line_end();
                let removed = crate::theme::str_width(&self.text[self.cursor..end]);
                self.text.replace_range(self.cursor..end, "");
                self.redraw_tail(self.cursor, 0, removed)
            }
            Key::Ctrl('w') => {
                let cut = delete_word_before(&self.text, self.cursor);
                let removed = crate::theme::str_width(&self.text[cut..self.cursor]);
                self.text.replace_range(cut..self.cursor, "");
                self.cursor = cut;
                self.redraw_tail(cut, removed, removed)
            }
            _ => String::new(),
        }
    }

    fn insert(&mut self, s: &str) -> String {
        if s.is_empty() {
            return String::new();
        }
        let at = self.cursor;
        self.text.insert_str(at, s);
        self.cursor = at + s.len();
        if self.cursor == self.text.len() {
            return s.to_string();
        }
        // Mid-line insert: print the inserted text and the rest, then step back.
        let mut out = self.text[at..].to_string();
        out.push_str(&cursor_left(crate::theme::str_width(&self.text[self.cursor..])));
        out
    }
}

fn write_prompt_echo(text: &str) {
    write_stdout(text);
}

// ---------------------------------------------------------------------------
// Live region
//
// While a turn runs, the bottom of the screen holds a small "live region":
// the spinner, a rolling thinking preview, running tools and subagents, and
// the steering composer. It is redrawn in place: the cursor always rests at
// the end of the region's last row, so redrawing means moving up to its first
// row and overwriting. Text written to scrollback through `write_stdout`
// erases the region first and redraws it below the new text, all in a single
// write, so the screen never flickers or keeps stale rows.
// ---------------------------------------------------------------------------

struct LiveRegion {
    /// Rows to show, already styled. Each is clipped to the terminal width.
    lines: Vec<String>,
    /// Show the terminal cursor at the end of the last row (steering composer).
    show_cursor: bool,
    /// Visible widths of the rows currently on screen; empty when not drawn.
    drawn: Vec<usize>,
}

static LIVE: Mutex<LiveRegion> = Mutex::new(LiveRegion {
    lines: Vec::new(),
    show_cursor: false,
    drawn: Vec::new(),
});
/// True when the last scrollback write ended with a newline, so the region can
/// be drawn on a fresh row without clobbering a half-written line.
static AT_LINE_START: AtomicBool = AtomicBool::new(true);
static DIALOG_ACTIVE: AtomicBool = AtomicBool::new(false);
static DEFERRED: Mutex<String> = Mutex::new(String::new());
/// Set while the cursor is hidden by the live region, so it is always restored.
static CURSOR_HIDDEN: AtomicBool = AtomicBool::new(false);

/// Bumped by every write to scrollback, including text a dialog prints
/// directly. The renderer compares it to tell whether a line it printed is
/// still the last one in scrollback (and so can be repainted or retracted).
static SCROLLBACK_SEQ: AtomicU64 = AtomicU64::new(0);

/// Erase from the cursor's row (at column 0) to the end of the screen. Plain
/// `\x1b[J` at the top-left corner makes tmux push the whole screen into
/// scrollback, so clear the row, then everything below it.
const CLEAR_BELOW: &str = "\x1b[2K\x1b7\x1b[1B\x1b[J\x1b8";
const SYNC_BEGIN: &str = "\x1b[?2026h";
const SYNC_END: &str = "\x1b[?2026l";

/// Start a turn's live region on a fresh line. Call when the renderer starts;
/// the composer leaves the cursor at the start of a line.
pub fn begin_live_region() {
    AT_LINE_START.store(true, Ordering::SeqCst);
}

/// True while a permission or question dialog, or the agent panel's
/// full-screen viewer, owns the screen.
pub fn dialog_active() -> bool {
    DIALOG_ACTIVE.load(Ordering::SeqCst) || VIEWER_ACTIVE.load(Ordering::SeqCst)
}

/// The agent panel opened the full-screen viewer mid-turn: like a dialog,
/// output is deferred and the live region is not drawn until it closes.
static VIEWER_ACTIVE: AtomicBool = AtomicBool::new(false);

pub fn set_viewer_active(active: bool) {
    VIEWER_ACTIVE.store(active, Ordering::SeqCst);
}

/// Ask the terminal where the cursor is (it answers on stdin with a
/// `CursorPos` key). Written in step with the live region, so the cursor
/// rests at the end of the region's last row. Returns the region's geometry
/// at that moment: (line index of its first visible row, visible rows).
pub fn request_cursor_report() -> Option<(usize, usize)> {
    if !can_draw() {
        return None;
    }
    let mut out = std::io::stdout().lock();
    let live = LIVE.lock().unwrap();
    if live.drawn.is_empty() {
        return None;
    }
    let visible = live.drawn.len();
    let first = live.lines.len().saturating_sub(visible);
    let _ = out.write_all(b"\x1b[6n");
    let _ = out.flush();
    Some((first, visible))
}

/// Mark a dialog as on screen. While set, `write_stdout` queues its text and
/// the live region is not drawn; call `flush_deferred_output` after clearing.
pub fn set_dialog_active(active: bool) {
    DIALOG_ACTIVE.store(active, Ordering::SeqCst);
}


/// See [`CLEAR_BELOW`].
pub const CLEAR_BELOW_SEQ: &str = CLEAR_BELOW;

/// Current scrollback sequence number (see [`note_scrollback_write`]).
pub fn scrollback_seq() -> u64 {
    SCROLLBACK_SEQ.load(Ordering::SeqCst)
}

/// Record that text was written to scrollback outside [`write_stdout`]
/// (dialogs printing their one-line outcome).
pub fn note_scrollback_write() {
    SCROLLBACK_SEQ.fetch_add(1, Ordering::SeqCst);
}

/// Erase the last `rows` rows of scrollback (directly above the live region)
/// and redraw the region in their place. Used to take back a tool header
/// that was shown above a dialog once the dialog left nothing under it.
pub fn retract_rows(rows: usize) -> bool {
    if rows == 0 || !can_draw() {
        return false;
    }
    let mut out = std::io::stdout().lock();
    let mut live = LIVE.lock().unwrap();
    let width = screen_width();
    let mut buf = String::from(SYNC_BEGIN);
    if !live.drawn.is_empty() {
        buf.push_str(&to_region_top(&live, width));
        live.drawn.clear();
    } else {
        buf.push('\r');
    }
    buf.push_str(&format!("\x1b[{rows}A"));
    buf.push_str(CLEAR_BELOW);
    SCROLLBACK_SEQ.fetch_add(1, Ordering::SeqCst);
    if !live.lines.is_empty() {
        paint_region(&mut live, width, &mut buf);
    }
    buf.push_str(SYNC_END);
    let _ = out.write_all(buf.as_bytes());
    let _ = out.flush();
    true
}

/// Write output that was queued while a dialog was open, then redraw the live
/// region below it.
pub fn flush_deferred_output() {
    let pending = std::mem::take(&mut *DEFERRED.lock().unwrap());
    if pending.is_empty() {
        draw_bottom_line();
    } else {
        write_stdout(&pending);
    }
}

/// Terminal height in rows (24 when unknown).
pub fn terminal_height() -> usize {
    for fd in [libc::STDOUT_FILENO, libc::STDERR_FILENO, libc::STDIN_FILENO] {
        let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
        if unsafe { libc::ioctl(fd, libc::TIOCGWINSZ, &mut ws) } == 0 && ws.ws_row > 0 {
            return ws.ws_row as usize;
        }
    }
    24
}

/// Terminal width in columns, asked of the kernel on every call. The live
/// region must never use a cached width: right after a resize, a stale width
/// moves the cursor up by the wrong number of rows and strands old frames in
/// scrollback.
fn screen_width() -> usize {
    for fd in [libc::STDOUT_FILENO, libc::STDERR_FILENO, libc::STDIN_FILENO] {
        let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
        if unsafe { libc::ioctl(fd, libc::TIOCGWINSZ, &mut ws) } == 0 && ws.ws_col > 0 {
            return ws.ws_col as usize;
        }
    }
    crate::theme::terminal_width()
}

/// Rows the region currently occupies at terminal width `width`, accounting
/// for rows that re-wrapped after the terminal narrowed.
fn drawn_rows(drawn: &[usize], width: usize) -> usize {
    let width = width.max(1);
    drawn.iter().map(|w| (*w).div_ceil(width).max(1)).sum()
}

/// Escape sequence that moves from the end of the drawn region to the start of
/// its first row.
fn to_region_top(live: &LiveRegion, width: usize) -> String {
    let rows = drawn_rows(&live.drawn, width);
    if rows > 1 {
        format!("\r\x1b[{}A", rows - 1)
    } else {
        "\r".to_string()
    }
}

/// Terminal width in columns, asked of the kernel.
pub fn screen_cols() -> usize {
    screen_width()
}

/// Clip and lay out the region's rows for the current terminal size. Rows
/// stop one column short of the edge, so they are never clipped with `…`,
/// never left in the pending-wrap state, and never joined with the next row
/// when the terminal reflows after a resize.
fn region_rows(live: &LiveRegion, width: usize) -> Vec<String> {
    let max_rows = terminal_height().saturating_sub(2).max(1);
    let skip = live.lines.len().saturating_sub(max_rows);
    live.lines
        .iter()
        .skip(skip)
        .map(|line| crate::theme::truncate_visible(line, width.saturating_sub(1).max(1)))
        .collect()
}

/// Append the drawing of the region (starting at the cursor's row) to `buf`.
fn paint_region(live: &mut LiveRegion, width: usize, buf: &mut String) {
    let rows = region_rows(live, width);
    live.drawn.clear();
    if rows.is_empty() {
        buf.push_str(CLEAR_BELOW);
        if CURSOR_HIDDEN.swap(false, Ordering::SeqCst) {
            buf.push_str("\x1b[?25h");
        }
        return;
    }
    if !CURSOR_HIDDEN.swap(true, Ordering::SeqCst) {
        buf.push_str("\x1b[?25l");
    }
    for (index, row) in rows.iter().enumerate() {
        // Erase the whole row before drawing it. Some terminals (tmux among
        // them) remember the widest text a row ever held when `\x1b[K` runs
        // mid-row, and reflow the row by that width after a resize; a row
        // erased from column 0 reflows by its visible text only.
        buf.push_str("\x1b[2K");
        buf.push_str(&crate::theme::paint_canvas(row, true));
        if index + 1 < rows.len() {
            buf.push_str("\r\n");
        }
        live.drawn.push(crate::theme::visible_width(row));
    }
    buf.push_str("\x1b[J");
    if live.show_cursor && CURSOR_HIDDEN.swap(false, Ordering::SeqCst) {
        buf.push_str("\x1b[?25h");
    }
}

fn can_draw() -> bool {
    !dialog_active() && AT_LINE_START.load(Ordering::SeqCst)
}

/// Write text to stdout above the live region, keeping the region intact.
/// While a dialog is open the text is queued instead.
pub fn write_stdout(text: &str) {
    if text.is_empty() {
        return;
    }
    if dialog_active() {
        DEFERRED.lock().unwrap().push_str(text);
        return;
    }
    SCROLLBACK_SEQ.fetch_add(1, Ordering::SeqCst);
    let rendered = crate::theme::paint_canvas(text, true);
    let mut out = std::io::stdout().lock();
    let mut live = LIVE.lock().unwrap();
    let width = screen_width();
    let mut buf = String::with_capacity(rendered.len() + 256);
    let redraw = !live.drawn.is_empty() || !live.lines.is_empty();
    if redraw {
        buf.push_str(SYNC_BEGIN);
    }
    if !live.drawn.is_empty() {
        buf.push_str(&to_region_top(&live, width));
        buf.push_str(CLEAR_BELOW);
        live.drawn.clear();
    }
    // Start every scrollback line on a fully erased row (see `paint_region`).
    if AT_LINE_START.load(Ordering::SeqCst) {
        buf.push_str("\x1b[2K");
    }
    let body = rendered.strip_suffix('\n').unwrap_or(&rendered);
    buf.push_str(&body.replace('\n', "\n\x1b[2K"));
    buf.push_str(&rendered[body.len()..]);
    let at_start = text.ends_with('\n');
    AT_LINE_START.store(at_start, Ordering::SeqCst);
    if at_start && !live.lines.is_empty() {
        paint_region(&mut live, width, &mut buf);
    } else if CURSOR_HIDDEN.swap(false, Ordering::SeqCst) {
        buf.push_str("\x1b[?25h");
    }
    if redraw {
        buf.push_str(SYNC_END);
    }
    let _ = out.write_all(buf.as_bytes());
    let _ = out.flush();
}

/// Replace the live region's rows. Returns true when they changed. Call
/// `draw_bottom_line` to put the change on screen.
pub fn set_live_region(lines: Vec<String>, show_cursor: bool) -> bool {
    let mut live = LIVE.lock().unwrap();
    if live.lines == lines && live.show_cursor == show_cursor {
        return false;
    }
    live.lines = lines;
    live.show_cursor = show_cursor;
    true
}

/// Store a single-row live region (or none). Returns true when it changed.
pub fn set_bottom_line(line: Option<String>) -> bool {
    set_live_region(line.into_iter().collect(), false)
}

/// Redraw the live region in place.
pub fn draw_bottom_line() {
    if !can_draw() {
        return;
    }
    let mut out = std::io::stdout().lock();
    let mut live = LIVE.lock().unwrap();
    if live.lines.is_empty() && live.drawn.is_empty() {
        return;
    }
    let width = screen_width();
    let mut buf = String::from(SYNC_BEGIN);
    if !live.drawn.is_empty() {
        buf.push_str(&to_region_top(&live, width));
    } else {
        buf.push('\r');
    }
    paint_region(&mut live, width, &mut buf);
    buf.push_str(SYNC_END);
    let _ = out.write_all(buf.as_bytes());
    let _ = out.flush();
}

/// Erase the live region and forget its rows. Dialogs call this before they
/// draw; the renderer refills the region when the turn continues.
pub fn clear_bottom_line() {
    let mut out = std::io::stdout().lock();
    let mut live = LIVE.lock().unwrap();
    live.lines.clear();
    live.show_cursor = false;
    let mut buf = String::new();
    if !live.drawn.is_empty() {
        let width = screen_width();
        buf.push_str(&to_region_top(&live, width));
        buf.push_str(CLEAR_BELOW);
        live.drawn.clear();
    }
    if CURSOR_HIDDEN.swap(false, Ordering::SeqCst) {
        buf.push_str("\x1b[?25h");
    }
    if !buf.is_empty() {
        let _ = out.write_all(buf.as_bytes());
        let _ = out.flush();
    }
}

#[cfg(test)]
mod live_tests {
    use super::*;

    #[test]
    fn slash_lines_typed_mid_turn_are_queued_as_commands() {
        let session = InputSession::new(true);
        for ch in "/checkpoints".chars() {
            session.state.handle_key(KeyInput::Key(Key::Char(ch)));
        }
        session.state.handle_key(KeyInput::Key(Key::Enter));
        assert!(!session.has_pending_steer());
        assert_eq!(queued_command_count(), 1);
        assert_eq!(take_queued_commands(), vec!["/checkpoints".to_string()]);
        assert_eq!(queued_command_count(), 0);
    }

    fn type_keys(session: &InputSession, keys: &[Key]) {
        for key in keys {
            session.state.handle_key(KeyInput::Key(key.clone()));
        }
    }

    fn draft(session: &InputSession) -> (String, usize) {
        let editor = session.state.steer_buffer.lock().unwrap();
        (editor.text.clone(), editor.cursor)
    }

    #[test]
    fn mid_turn_composer_edits_at_the_cursor() {
        let session = InputSession::new(true);
        for ch in "fix teh typo".chars() {
            type_keys(&session, &[Key::Char(ch)]);
        }
        type_keys(&session, &[Key::WordLeft, Key::WordLeft, Key::Right, Key::Right, Key::Right, Key::Backspace, Key::Backspace]);
        type_keys(&session, &[Key::Char('h'), Key::Char('e')]);
        assert_eq!(draft(&session).0, "fix the typo");
        type_keys(&session, &[Key::Home, Key::Delete, Key::Char('F'), Key::End, Key::Char('!')]);
        assert_eq!(draft(&session), ("Fix the typo!".to_string(), 13));
        type_keys(&session, &[Key::WordLeft, Key::Ctrl('w')]);
        assert_eq!(draft(&session), ("Fix typo!".to_string(), 4));
        type_keys(&session, &[Key::Ctrl('u')]);
        assert_eq!(draft(&session), ("typo!".to_string(), 0));
        // A multi-line paste keeps its lines.
        type_keys(&session, &[Key::End, Key::Paste("\na\nb".into())]);
        assert_eq!(draft(&session).0, "typo!\na\nb");
        type_keys(&session, &[Key::Home]);
        assert_eq!(draft(&session).1, "typo!\na\n".len());
    }

    #[test]
    fn shift_tab_mid_turn_changes_the_running_agents_mode() {
        use crate::config::PermissionMode;
        let engine = Arc::new(crate::permissions::PermissionEngine::new(
            std::env::temp_dir(),
            Vec::new(),
            PermissionMode::Default,
            true,
            &Default::default(),
            &[],
            &[],
        ));
        set_turn_mode(engine.clone(), false, |mode| Some((mode.to_string(), "")));
        let session = InputSession::new(true);
        type_keys(&session, &[Key::BackTab]);
        assert_eq!(engine.current_mode(), PermissionMode::AcceptEdits);
        assert_eq!(turn_mode().unwrap().0, PermissionMode::AcceptEdits.to_string());
        // A change made elsewhere (a plan dialog) shows on the next frame.
        engine.set_mode(PermissionMode::Plan);
        assert_eq!(turn_mode().unwrap().0, PermissionMode::Plan.to_string());
    }

    #[test]
    fn clear_below_never_erases_from_the_corner() {
        // Row cleared on its own; erase-below runs one row down.
        assert!(CLEAR_BELOW.starts_with("\x1b[2K"));
        assert!(!CLEAR_BELOW.starts_with("\x1b[J"));
    }

    #[test]
    fn drawn_rows_account_for_rewrap() {
        assert_eq!(drawn_rows(&[10, 0, 5], 80), 3);
        assert_eq!(drawn_rows(&[100], 40), 3);
        assert_eq!(drawn_rows(&[], 40), 0);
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
        // Bracketed paste: a multi-line paste arrives as one key instead of
        // submitting each line as a separate steering message.
        if std::io::stdout().is_terminal() {
            let mut out = std::io::stdout().lock();
            let _ = out.write_all(b"\x1b[?2004h");
            let _ = out.flush();
            PASTE_ON.store(true, Ordering::SeqCst);
        }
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
        crate::panel::unfocus();
        crate::panel::publish(Vec::new());
        if std::io::stdout().is_terminal() {
            let mut out = std::io::stdout().lock();
            let _ = out.write_all(b"\x1b[?2004l");
            let _ = out.flush();
            PASTE_ON.store(false, Ordering::SeqCst);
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
        // Hand unsent text back to the composer (see `take_leftover`).
        let draft = self.session.state.steer_buffer.lock().unwrap().take();
        let queued: Vec<String> = self.session.state.steers.lock().unwrap().drain(..).collect();
        if !draft.trim().is_empty() || !queued.is_empty() {
            *LEFTOVER.lock().unwrap() = (queued, draft);
        }
        clear_bottom_line();
    }
}

/// Append text to the running turn's composer draft (keys typed while a
/// dialog was open that were meant for the composer).
pub fn append_to_draft(text: &str) {
    if let Some(session) = active_session() {
        if session.state.steer_enabled.load(Ordering::SeqCst) {
            session.state.steer_buffer.lock().unwrap().insert_text(text);
        }
    }
}

/// Messages queued and text typed during the last turn that never reached the
/// model: (queued messages, unsent draft).
static LEFTOVER: Mutex<(Vec<String>, String)> = Mutex::new((Vec::new(), String::new()));

/// Take what the last turn left unsent. Queued messages run as the next turn
/// (or return to the composer after an interrupt); the draft is restored.
pub fn take_leftover() -> (Vec<String>, String) {
    std::mem::take(&mut *LEFTOVER.lock().unwrap())
}

/// Footer label for a permission mode: (text, color), or None for default.
pub type ModeLabel = fn(crate::config::PermissionMode) -> Option<(String, &'static str)>;

/// The running agent's permission engine, whether Shift+Tab may reach
/// bypass, and how the footer labels a mode. Read every frame, so a mode
/// changed by a dialog or by Shift+Tab shows at once.
struct TurnMode {
    permissions: Arc<crate::permissions::PermissionEngine>,
    bypass_allowed: bool,
    label: ModeLabel,
}

static TURN_MODE: Mutex<Option<TurnMode>> = Mutex::new(None);

pub fn set_turn_mode(permissions: Arc<crate::permissions::PermissionEngine>, bypass_allowed: bool, label: ModeLabel) {
    *TURN_MODE.lock().unwrap() = Some(TurnMode { permissions, bypass_allowed, label });
}

/// The footer label for the running agent's current permission mode.
pub fn turn_mode() -> Option<(String, &'static str)> {
    let guard = TURN_MODE.lock().unwrap();
    let mode = guard.as_ref()?;
    (mode.label)(mode.permissions.current_mode())
}

/// Shift+Tab during a turn: switch the running agent to the next mode.
fn cycle_turn_mode() {
    let guard = TURN_MODE.lock().unwrap();
    if let Some(mode) = guard.as_ref() {
        let next = mode.permissions.current_mode().next(mode.bypass_allowed);
        mode.permissions.set_mode(next);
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

/// Snapshot of the live composer for the renderer: (typed text, cursor byte
/// index, queued count).
pub fn steer_snapshot() -> Option<(String, usize, usize)> {
    let session = active_session()?;
    if !session.state.steer_enabled.load(Ordering::SeqCst) {
        return None;
    }
    if session.state.prompt_active.load(Ordering::SeqCst) {
        return None;
    }
    let (text, cursor) = {
        let editor = session.state.steer_buffer.lock().unwrap();
        (editor.text.clone(), editor.cursor)
    };
    let queued = session.state.steers.lock().unwrap().len();
    Some((text, cursor, queued))
}

/// Steering messages queued but not yet applied, oldest first.
pub fn queued_steers() -> Vec<String> {
    active_session()
        .map(|session| session.state.steers.lock().unwrap().iter().cloned().collect())
        .unwrap_or_default()
}

/// True when the turn has a live raw-input session with the composer enabled.
pub fn steer_enabled() -> bool {
    active_session()
        .map(|session| session.state.steer_enabled.load(Ordering::SeqCst))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(bytes: &[u8]) -> Key {
        let mut rest: VecDeque<u8> = bytes[1..].iter().copied().collect();
        let mut next = |_: i32| rest.pop_front();
        decode_key(bytes[0], &mut next)
    }

    #[test]
    fn decodes_arrows_and_specials() {
        assert_eq!(decode(b"\x1b[A"), Key::Up);
        assert_eq!(decode(b"\x1b[B"), Key::Down);
        assert_eq!(decode(b"\x1bOC"), Key::Right);
        assert_eq!(decode(b"\x1b[1;5D"), Key::WordLeft);
        assert_eq!(decode(b"\x1b[1;3C"), Key::WordRight);
        assert_eq!(decode(b"\x1bb"), Key::WordLeft);
        assert_eq!(decode(b"\x1b[1;2D"), Key::Left);
        assert_eq!(decode(b"\x1b[Z"), Key::BackTab);
        assert_eq!(decode(b"\x1b[3~"), Key::Delete);
        assert_eq!(decode(b"\x1b"), Key::Esc);
        assert_eq!(decode(b"\x1b\r"), Key::AltEnter);
        assert_eq!(decode(b"\r"), Key::Enter);
        assert_eq!(decode(b"\x7f"), Key::Backspace);
        assert_eq!(decode(b"\x03"), Key::Ctrl('c'));
        assert_eq!(decode("é".as_bytes()), Key::Char('é'));
        assert_eq!(decode("日".as_bytes()), Key::Char('日'));
    }

    #[test]
    fn decodes_mouse_and_cursor_reports() {
        assert_eq!(decode(b"\x1b[<0;10;30M"), Key::Mouse { button: 0, col: 10, row: 30, press: true });
        assert_eq!(decode(b"\x1b[<0;10;30m"), Key::Mouse { button: 0, col: 10, row: 30, press: false });
        assert_eq!(decode(b"\x1b[<65;200;120M"), Key::Mouse { button: 65, col: 200, row: 120, press: true });
        assert_eq!(decode(b"\x1b[31;1R"), Key::CursorPos { row: 31, col: 1 });
    }

    #[test]
    fn decodes_bracketed_paste() {
        assert_eq!(
            decode(b"\x1b[200~a\r\nb\x1b[201~"),
            Key::Paste("a\nb".to_string())
        );
    }

    #[test]
    fn line_editor_handles_wide_chars_and_cursor() {
        let mut e = LineEditor::default();
        e.apply(&Key::Char('a'));
        e.apply(&Key::Char('日'));
        assert_eq!(e.text, "a日");
        // Backspace over a wide char erases two columns.
        assert_eq!(e.apply(&Key::Backspace), "\x1b[2D  \x1b[2D");
        assert_eq!(e.text, "a");
        e.apply(&Key::Char('c'));
        e.apply(&Key::Left);
        e.apply(&Key::Char('b'));
        assert_eq!(e.text, "abc");
        e.apply(&Key::Home);
        e.apply(&Key::Delete);
        assert_eq!(e.text, "bc");
        e.apply(&Key::End);
        e.apply(&Key::Paste("x\ny".into()));
        assert_eq!(e.text, "bcx y");
        e.apply(&Key::Ctrl('w'));
        assert_eq!(e.text, "bcx ");
    }

    #[test]
    fn word_delete_respects_utf8() {
        assert_eq!(delete_word_before("héllo wörld", "héllo wörld".len()), "héllo ".len());
        assert_eq!(delete_word_before("one  ", 5), 0);
    }
}
