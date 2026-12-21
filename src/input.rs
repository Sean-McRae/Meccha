//! Raw terminal input for the interactive REPL.
//!
//! While an agent turn runs, a small reader thread keeps stdin in raw mode and
//! decodes keys (arrows, UTF-8, bracketed paste). While a dialog is open every
//! key is routed to it; otherwise lone Esc and Ctrl+C interrupt the turn and
//! typed lines become steering messages without leaving the running turn.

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
    PageUp,
    PageDown,
    /// Ctrl + a lower-case letter, e.g. `Ctrl('c')`.
    Ctrl(char),
    /// Text delivered by a bracketed paste, newlines normalized to `\n`.
    Paste(String),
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
    match first {
        0x1b => {
            let Some(second) = next(SEQ_GAP_MS) else {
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
        if params.len() > 16 {
            return Key::Unknown;
        }
        params.push(byte as char);
    };
    let first_param = params.split(';').next().unwrap_or("");
    match final_byte {
        b'A' => Key::Up,
        b'B' => Key::Down,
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
    steer_buffer: Mutex<String>,
    steers: Mutex<VecDeque<String>>,
    steers_notify: Notify,
}

impl SessionState {
    fn request_interrupt(&self) {
        self.interrupted.store(true, Ordering::SeqCst);
        self.steer_buffer.lock().unwrap().clear();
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
        match key {
            Key::Esc | Key::Ctrl('c') => self.request_interrupt(),
            _ if !self.steer_enabled.load(Ordering::SeqCst) => {}
            Key::Enter => {
                let message = {
                    let mut buffer = self.steer_buffer.lock().unwrap();
                    let trimmed = buffer.trim().to_string();
                    buffer.clear();
                    trimmed
                };
                if !message.is_empty() {
                    self.steers.lock().unwrap().push_back(message);
                    self.steers_notify.notify_one();
                }
            }
            Key::AltEnter => self.steer_buffer.lock().unwrap().push('\n'),
            Key::Backspace => {
                self.steer_buffer.lock().unwrap().pop();
            }
            // Ctrl+U clears the steer line.
            Key::Ctrl('u') => self.steer_buffer.lock().unwrap().clear(),
            Key::Ctrl('w') => {
                let mut buffer = self.steer_buffer.lock().unwrap();
                let cut = delete_word_before(&buffer, buffer.len());
                buffer.truncate(cut);
            }
            Key::Char(ch) => self.steer_buffer.lock().unwrap().push(ch),
            Key::Paste(text) => self.steer_buffer.lock().unwrap().push_str(&text),
            _ => {}
        }
    }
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
                steer_buffer: Mutex::new(String::new()),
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

// ── Dialog state ────────────────────────────────────────────────────────────

/// True while a permission/question dialog is drawn. The live region must not
/// draw, and other output is deferred until the dialog closes.
static DIALOG_ACTIVE: AtomicBool = AtomicBool::new(false);
static PROMPT_READY: AtomicBool = AtomicBool::new(false);

pub fn dialog_active() -> bool {
    DIALOG_ACTIVE.load(Ordering::SeqCst)
}

pub fn set_dialog_active(active: bool) {
    DIALOG_ACTIVE.store(active, Ordering::SeqCst);
}

/// Flush output that was deferred while a dialog was on screen.
/// (Provided by the live-region owner; no-op stub here.)
pub fn flush_deferred_output() {}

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
#[derive(Default)]
pub(crate) struct LineEditor {
    pub(crate) text: String,
    pub(crate) cursor: usize,
}

fn cursor_left(cols: usize) -> String {
    if cols == 0 {
        String::new()
    } else {
        format!("\x1b[{cols}D")
    }
}

impl LineEditor {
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
            Key::Home | Key::Ctrl('a') => {
                let cols = crate::theme::str_width(&self.text[..self.cursor]);
                self.cursor = 0;
                cursor_left(cols)
            }
            Key::End | Key::Ctrl('e') => {
                let echo = self.text[self.cursor..].to_string();
                self.cursor = self.text.len();
                echo
            }
            Key::Ctrl('u') => {
                let removed = crate::theme::str_width(&self.text[..self.cursor]);
                self.text.replace_range(..self.cursor, "");
                self.cursor = 0;
                self.redraw_tail(0, removed, removed)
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
        // Bracketed paste: a multi-line paste arrives as one key instead of
        // submitting each line as a separate steering message.
        if std::io::stdout().is_terminal() {
            let mut out = std::io::stdout().lock();
            let _ = out.write_all(b"\x1b[?2004h");
            let _ = out.flush();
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
        if std::io::stdout().is_terminal() {
            let mut out = std::io::stdout().lock();
            let _ = out.write_all(b"\x1b[?2004l");
            let _ = out.flush();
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
        assert_eq!(decode(b"\x1b[1;5D"), Key::Left);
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
