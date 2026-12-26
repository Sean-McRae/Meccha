//! Raw terminal input for the interactive REPL.
//!
//! While an agent turn runs, a small reader thread keeps stdin in raw mode and
//! decodes keys (arrows, UTF-8, bracketed paste). While a dialog is open every
//! key is routed to it; otherwise lone Esc and Ctrl+C interrupt the turn and
//! typed lines become steering messages without leaving the running turn.

use std::collections::VecDeque;
use std::io::{IsTerminal, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::thread::JoinHandle;
use std::time::Duration;
use tokio::sync::Notify;

pub use crate::bottom::{
    begin_live_region, clear_bottom_line, dialog_active, draw_bottom_line, flush_deferred_output, note_scrollback_write, request_cursor_report,
    retract_rows, screen_cols, scrollback_seq, set_bottom_line, set_dialog_active, set_live_region, set_viewer_active, terminal_height, write_stdout,
    CLEAR_BELOW_SEQ,
};
pub(crate) use crate::bottom::write_stdout_raw;
pub(crate) use crate::composer::editor::{composer_edit, LineEditor};
pub(crate) use crate::composer::paste::{self, expand as expand_pastes};
use crate::composer::{Asked, Composer};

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
        if !std::io::stdin().is_terminal() || std::env::var("TERM").is_ok_and(|term| term == "dumb") {
            return None;
        }
        crate::theme::backdrop::finish();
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

/// Raw keys until the guard is dropped (`None` without a terminal).
pub fn raw_keys() -> Option<impl Drop> {
    TermiosGuard::enter()
}

/// Between readers the terminal is in its normal mode, so keys typed ahead
/// would be echoed into the transcript as raw text (`^[todo`), and wait for
/// a whole line. This keeps them unseen and as they were typed (Enter is
/// Enter, not a new line) until the next reader. Ctrl+C still signals.
/// Restores the terminal on drop.
pub struct QuietTypeahead(Option<libc::termios>);

pub fn quiet_typeahead() -> QuietTypeahead {
    if !std::io::stdin().is_terminal() || crate::bottom::plain() {
        return QuietTypeahead(None);
    }
    // It puts back the settings it found.
    crate::theme::backdrop::finish();
    let mut original: libc::termios = unsafe { std::mem::zeroed() };
    if unsafe { libc::tcgetattr(libc::STDIN_FILENO, &mut original) } != 0 || original.c_lflag & libc::ECHO == 0 {
        return QuietTypeahead(None);
    }
    let mut quiet = original;
    quiet.c_lflag &= !(libc::ECHO | libc::ECHONL | libc::ICANON);
    quiet.c_iflag &= !libc::ICRNL;
    if unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &quiet) } != 0 {
        return QuietTypeahead(None);
    }
    QuietTypeahead(Some(original))
}

impl QuietTypeahead {
    /// Run `f` (a program the user talks to, such as an editor) with the
    /// terminal as it was.
    pub fn echoing<T>(f: impl FnOnce() -> T) -> T {
        let mut current: libc::termios = unsafe { std::mem::zeroed() };
        let saved = std::io::stdin().is_terminal() && unsafe { libc::tcgetattr(libc::STDIN_FILENO, &mut current) } == 0;
        if saved {
            let mut echo = current;
            echo.c_lflag |= libc::ECHO | libc::ICANON;
            echo.c_iflag |= libc::ICRNL;
            unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &echo) };
        }
        let out = f();
        if saved {
            unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &current) };
        }
        out
    }
}

impl Drop for QuietTypeahead {
    fn drop(&mut self) {
        if let Some(original) = &self.0 {
            unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, original) };
        }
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
    // The terminal belongs to whatever runs in front of a background job:
    // changing it would disturb that program, and stops the job instead of
    // letting it exit (SIGTTOU).
    if !in_foreground() {
        return;
    }
    crate::oneshot::erase_status();
    if !crate::bottom::plain() {
        crate::bottom::settle();
        // The prompt goes, so the shell's does not stand under a dead one.
        let mut seq = crate::bottom::leave();
        let erased = !seq.is_empty();
        if crate::viewer::term::is_active() {
            seq.push_str("\x1b[?7h\x1b[?1049l");
        }
        seq.push_str("\x1b[0m\x1b[?2026l");
        seq.push_str(crate::dictate::keys_off_sequence());
        seq.push_str(crate::panel::mouse_off_sequence());
        seq.push_str(crate::presence::off_sequence());
        seq.push_str(&crate::term_status::restore_sequence());
        if PASTE_ON.load(Ordering::SeqCst) {
            seq.push_str("\x1b[?2004l");
        }
        seq.push_str(if erased { "\x1b[?25h" } else { "\x1b[?25h\r\n" });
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

/// Whether this process may use its terminal: false for a job the shell put
/// in the background (`mech -p … &`). True without a terminal.
pub fn in_foreground() -> bool {
    let front = [libc::STDIN_FILENO, libc::STDERR_FILENO, libc::STDOUT_FILENO].into_iter().map(|fd| unsafe { libc::tcgetpgrp(fd) }).find(|pgrp| *pgrp > 0);
    front.is_none_or(|pgrp| pgrp == unsafe { libc::getpgrp() })
}

/// The line to print when Meccha exits on a signal (the resume hint).
static EXIT_NOTE: Mutex<Option<String>> = Mutex::new(None);

/// Set (or clear) what a signal exit prints after restoring the terminal.
pub fn set_exit_note(note: Option<String>) {
    *EXIT_NOTE.lock().unwrap_or_else(|p| p.into_inner()) = note;
}

/// An answer still being written, printed when a signal cuts it off and no
/// whole one is there; and how to go on, said on stderr.
static EXIT_PARTIAL: Mutex<String> = Mutex::new(String::new());
static EXIT_HINT: Mutex<Option<String>> = Mutex::new(None);

pub fn add_exit_partial(text: &str) {
    EXIT_PARTIAL.lock().unwrap_or_else(|p| p.into_inner()).push_str(text);
}

pub fn clear_exit_partial() {
    EXIT_PARTIAL.lock().unwrap_or_else(|p| p.into_inner()).clear();
}

pub fn set_exit_hint(hint: Option<String>) {
    *EXIT_HINT.lock().unwrap_or_else(|p| p.into_inner()) = hint;
}

/// What a signal exit prints when there is no such line: worked out then.
static EXIT_REPORT: Mutex<Option<Box<dyn Fn() -> String + Send>>> = Mutex::new(None);

pub fn set_exit_report(report: Option<Box<dyn Fn() -> String + Send>>) {
    *EXIT_REPORT.lock().unwrap_or_else(|p| p.into_inner()) = report;
}

/// An exit signal arrived; the watcher thread is stopping commands.
static EXITING: AtomicBool = AtomicBool::new(false);

/// Never returns once an exit signal arrived. Stopping the commands takes a
/// moment, in which a run whose command just died must not go on to its next
/// step, or finish as if nothing happened.
pub async fn hold_if_exiting() {
    if EXITING.load(Ordering::SeqCst) {
        std::future::pending::<()>().await;
    }
}

extern "C" fn on_exit_signal(signal: libc::c_int) {
    // Async-signal-safe: hand the signal to the watcher thread.
    EXITING.store(true, Ordering::SeqCst);
    let fd = SIGNAL_PIPE.load(Ordering::SeqCst);
    let byte = signal as u8;
    unsafe {
        libc::write(fd, &byte as *const u8 as *const libc::c_void, 1);
    }
}

extern "C" fn on_resize(signal: libc::c_int) {
    let byte = signal as u8;
    unsafe {
        libc::write(SIGNAL_PIPE.load(Ordering::SeqCst), &byte as *const u8 as *const libc::c_void, 1);
    }
}

/// Stop like any program whose reader went away (`… | head`): the commands
/// it started end too, and the exit code is SIGPIPE's (141).
pub fn exit_on_broken_pipe() {
    if SIGNAL_PIPE.load(Ordering::SeqCst) < 0 {
        crate::tools::shell::leave_for_good();
        std::process::exit(128 + libc::SIGPIPE);
    }
    on_exit_signal(libc::SIGPIPE);
}

/// For output that is streamed as the work happens: stop when the pipe's
/// reader leaves, not only at the next write, which may be minutes away.
pub fn exit_when_reader_leaves() {
    static WATCHING: AtomicBool = AtomicBool::new(false);
    let mut stat: libc::stat = unsafe { std::mem::zeroed() };
    let is_pipe = unsafe { libc::fstat(libc::STDOUT_FILENO, &mut stat) } == 0 && stat.st_mode & libc::S_IFMT == libc::S_IFIFO;
    if !is_pipe || WATCHING.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| loop {
        // No events asked for: only an error (no reader left) wakes it.
        let mut fd = libc::pollfd { fd: libc::STDOUT_FILENO, events: 0, revents: 0 };
        let ready = unsafe { libc::poll(&mut fd, 1, -1) };
        if ready > 0 {
            if fd.revents & (libc::POLLERR | libc::POLLHUP) != 0 {
                exit_on_broken_pipe();
            }
            return;
        }
        if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
            return;
        }
    });
}

/// Restore the terminal and exit with 128 + signal number on SIGTERM,
/// SIGHUP, or SIGQUIT, even while a dialog or turn holds the terminal in raw
/// mode with the cursor hidden; and lay the prompt out again when the window
/// changes its size. Call once at interactive startup.
pub fn install_exit_handlers() {
    install_exit_handlers_for(&[libc::SIGTERM, libc::SIGHUP, libc::SIGQUIT]);
    handle_signal(libc::SIGWINCH, on_resize);
    // A panic of the main thread ends the program: its message goes to a
    // terminal that works. (One in a task is caught, and the prompt lives.)
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if std::thread::current().name() == Some("main") {
            restore_terminal();
        }
        previous(info);
    }));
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
        if let Some(original) = crate::theme::backdrop::original_termios() {
            return Some(original);
        }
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
            if n == 1 && byte == libc::SIGWINCH as u8 {
                crate::bottom::resized();
            } else if n == 1 {
                crate::sessions::save_replies();
                crate::tools::shell::leave_for_good();
                restore_terminal();
                let partial = crate::render::sanitize(&EXIT_PARTIAL.lock().unwrap_or_else(|p| p.into_inner()));
                let whole = EXIT_NOTE.lock().unwrap_or_else(|p| p.into_inner()).clone();
                let report = EXIT_REPORT.lock().unwrap_or_else(|p| p.into_inner()).as_ref().map(|report| report()).unwrap_or_default();
                let pieces = format!("{}\n\n{report}", partial.trim());
                if let Some(note) = whole.or(Some(pieces.trim().to_string()).filter(|p| !p.is_empty())) {
                    let mut out = std::io::stdout().lock();
                    let _ = writeln!(out, "{note}");
                    let _ = out.flush();
                }
                if let Some(hint) = EXIT_HINT.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
                    eprintln!("{hint}");
                }
                if let Some(note) = crate::tools::shell::kept_note() {
                    let _ = writeln!(std::io::stderr(), "{note}");
                }
                std::process::exit(128 + byte as i32);
            }
            if n == 0 || (n < 0 && std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted) {
                return;
            }
        }
    });
    for &signal in signals {
        handle_signal(signal, on_exit_signal);
    }
}

fn handle_signal(signal: libc::c_int, handler: extern "C" fn(libc::c_int)) {
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = handler as *const () as usize;
        action.sa_flags = libc::SA_RESTART;
        libc::sigemptyset(&mut action.sa_mask);
        libc::sigaction(signal, &action, std::ptr::null_mut());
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
    /// Alt+D: cut the word after the cursor.
    DeleteWordRight,
    PageUp,
    PageDown,
    /// Ctrl + a lower-case letter, e.g. `Ctrl('c')`.
    Ctrl(char),
    /// Alt + a character that has no key of its own here (Alt+B, Alt+F and
    /// Alt+D do).
    Alt(char),
    /// Text delivered by a bracketed paste, newlines normalized to `\n`.
    Paste(String),
    /// SGR mouse report (only while the agent panel has focus): button code,
    /// 1-based column and row, press (true) or release.
    Mouse { button: u16, col: usize, row: usize, press: bool },
    /// Cursor position report (`ESC [ row ; col R`), 1-based.
    CursorPos { row: usize, col: usize },
    /// Ctrl or the letter of the talk key was let go (reported only while a
    /// dictation asks for key releases, see `crate::dictate`).
    Release(char),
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

/// Wait up to `most` for a key, and leave it to be read.
pub fn typed_within(most: Duration) -> bool {
    let mut pfd = libc::pollfd { fd: libc::STDIN_FILENO, events: libc::POLLIN, revents: 0 };
    let ready = unsafe { libc::poll(&mut pfd, 1, most.as_millis().min(i32::MAX as u128) as i32) };
    ready > 0
}

/// Longest wait between the bytes of one escape sequence or UTF-8 character.
/// Windows Terminal/ConPTY (WSL) and SSH can deliver a sequence in pieces;
/// a piece that arrives late must still belong to its sequence, never leak
/// into the draft as text.
const SEQ_GAP_MS: i32 = 75;

/// Decode one key whose first byte is `first`. `next(timeout_ms)` returns the
/// following byte, or `None` when nothing arrives in time. A lone Esc is told
/// apart from an escape sequence by the short gap after it.
/// [`decode_key`], noting a person's key for presence (terminal replies and
/// focus reports are not keys).
fn decode_input(first: u8, next: &mut dyn FnMut(i32) -> Option<u8>) -> Key {
    let key = match decode_key(first, next) {
        Key::CursorPos { col, .. } if crate::bottom::probe_answered(col) => Key::Unknown,
        key => key,
    };
    if !matches!(key, Key::Unknown | Key::CursorPos { .. } | Key::Release(_)) {
        crate::presence::note_key();
        crate::dictate::note_key(&key);
    }
    key
}

fn decode_key(first: u8, next: &mut dyn FnMut(i32) -> Option<u8>) -> Key {
    // A lone Esc interrupts the turn, so be generous before deciding an Esc
    // stands alone (75ms is still well below what a person perceives as lag).
    const ESC_ALONE_MS: i32 = 75;
    match first {
        0x1b => {
            let Some(second) = next(ESC_ALONE_MS) else {
                return Key::Esc;
            };
            match second {
                b'[' => decode_csi(next),
                b'O' => decode_ss3(next),
                // OSC, DCS, APC, PM, SOS: a string up to BEL or ST. Never
                // typed, but consumed whole so none of it reaches the draft.
                b']' | b'P' | b'_' | b'^' | b'X' => {
                    let text = read_string_sequence(next);
                    if second == b']' {
                        crate::theme::backdrop::answer(&text);
                    }
                    Key::Unknown
                }
                b'\r' | b'\n' => Key::AltEnter,
                b'b' => Key::WordLeft,
                b'f' => Key::WordRight,
                b'd' => Key::DeleteWordRight,
                0x1b => Key::Esc,
                0x7f | 0x08 => Key::Ctrl('w'),
                b if (0x21..0x7f).contains(&b) => Key::Alt(b as char),
                // Alt + a multi-byte character: consume the whole character.
                b if b >= 0xc0 => {
                    let _ = decode_key(b, next);
                    Key::Unknown
                }
                _ => Key::Unknown,
            }
        }
        b'\r' => Key::Enter,
        // Ctrl+J, or Shift+Enter in terminals that send a newline for it.
        b'\n' => Key::Ctrl('j'),
        b'\t' => Key::Tab,
        0x7f | 0x08 => Key::Backspace,
        0x00 => Key::Unknown,
        0x01..=0x1a => Key::Ctrl((b'a' + first - 1) as char),
        // Ctrl+]: hands a Terminal session back to the agent.
        0x1d => Key::Ctrl(']'),
        // Ctrl+_ and Ctrl+/.
        0x1f => Key::Ctrl('_'),
        0x1c..=0x1e => Key::Unknown,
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
                .filter(|c| !paste::is_mark(*c))
                .map(Key::Char)
                .unwrap_or(Key::Unknown)
        }
    }
}

/// Consume an OSC/DCS-style string through its terminator (BEL or `ESC \\`);
/// returns how it begins, enough for a short reply.
fn read_string_sequence(next: &mut dyn FnMut(i32) -> Option<u8>) -> String {
    let mut text = String::new();
    let mut prev = 0u8;
    for _ in 0..4096 {
        match next(SEQ_GAP_MS) {
            None | Some(0x07) => break,
            Some(b'\\') if prev == 0x1b => break,
            Some(byte) => {
                if text.len() < 64 && (0x20..0x7f).contains(&byte) {
                    text.push(byte as char);
                }
                prev = byte;
            }
        }
    }
    text
}

/// What was typed while the terminal was asked for its colors, before the
/// composer opened: a line sent with Enter, and the text after it.
pub(crate) fn typed_ahead() -> (Option<String>, String) {
    typed_ahead_in(&crate::theme::backdrop::typed())
}

fn typed_ahead_in(bytes: &[u8]) -> (Option<String>, String) {
    // (Read before Enter was told apart from Ctrl+J.)
    let mut rest = bytes.iter().map(|byte| if *byte == b'\n' { b'\r' } else { *byte });
    let mut editor = LineEditor::multiline();
    let mut sent = None;
    while let Some(first) = rest.next() {
        match decode_key(first, &mut |_| rest.next()) {
            Key::Enter if sent.is_none() && !editor.text.trim().is_empty() => sent = Some(editor.take()),
            Key::Enter if editor.text.is_empty() => {}
            Key::Enter | Key::AltEnter => {
                editor.apply(&Key::Paste("\n".into()));
            }
            key => {
                editor.apply(&key);
            }
        }
    }
    (sent, editor.text)
}

/// `ESC O` sequences (SS3): arrows and Home/End in application mode, F1–F4,
/// keypad Enter. Modifier digits (`ESC O 5 D`) are consumed with the key.
fn decode_ss3(next: &mut dyn FnMut(i32) -> Option<u8>) -> Key {
    let mut modifier = 0u8;
    for _ in 0..8 {
        match next(SEQ_GAP_MS) {
            Some(digit @ b'0'..=b'9') => modifier = modifier.saturating_mul(10).saturating_add(digit - b'0'),
            Some(b';') => {}
            Some(final_byte) => return arrow_key(final_byte, modifier),
            None => return Key::Unknown,
        }
    }
    Key::Unknown
}

/// An arrow or Home/End final byte with an xterm modifier parameter
/// (`m - 1` is a bit set: shift 1, alt 2, ctrl 4). Alt or Ctrl with
/// Left/Right moves by word.
fn arrow_key(final_byte: u8, modifier: u8) -> Key {
    let word = modifier.saturating_sub(1) & 0b110 != 0;
    match final_byte {
        b'A' => Key::Up,
        b'B' => Key::Down,
        b'C' if word => Key::WordRight,
        b'D' if word => Key::WordLeft,
        b'C' => Key::Right,
        b'D' => Key::Left,
        b'H' => Key::Home,
        b'F' => Key::End,
        b'M' => Key::Enter,
        _ => Key::Unknown,
    }
}

/// A key reported with its code point and modifiers, as terminals do under
/// the kitty keyboard protocol (`CSI code ; mod u`) or xterm's
/// modifyOtherKeys (`CSI 27 ; mod ; code ~`). Shift/Alt/Ctrl+Enter insert a
/// newline, like Alt+Enter.
fn coded_key(code: u32, modifier: u8) -> Key {
    let bits = modifier.saturating_sub(1);
    let (shift, alt, ctrl) = (bits & 1 != 0, bits & 2 != 0, bits & 4 != 0);
    match code {
        13 if shift || alt || ctrl => Key::AltEnter,
        13 => Key::Enter,
        9 if shift => Key::BackTab,
        9 => Key::Tab,
        27 => Key::Esc,
        8 | 127 if alt || ctrl => Key::Ctrl('w'),
        8 | 127 => Key::Backspace,
        _ => match char::from_u32(code) {
            Some(ch) if ctrl && ch.is_ascii_alphabetic() => Key::Ctrl(ch.to_ascii_lowercase()),
            Some('b') if alt => Key::WordLeft,
            Some('f') if alt => Key::WordRight,
            Some('d') if alt => Key::DeleteWordRight,
            Some('_' | '/' | '-') if ctrl && !alt => Key::Ctrl('_'),
            Some(ch) if alt && !ctrl && ch.is_ascii_graphic() => Key::Alt(ch),
            Some(ch) if !ch.is_control() && !ctrl && !alt => Key::Char(ch),
            _ => Key::Unknown,
        },
    }
}

fn decode_csi(next: &mut dyn FnMut(i32) -> Option<u8>) -> Key {
    let mut params = String::new();
    let final_byte = loop {
        let Some(byte) = next(SEQ_GAP_MS) else {
            return Key::Unknown;
        };
        // Linux console F1–F5: `ESC [ [ A`.
        if byte == b'[' && params.is_empty() {
            let _ = next(SEQ_GAP_MS);
            return Key::Unknown;
        }
        if (0x40..=0x7e).contains(&byte) {
            break byte;
        }
        if !(0x20..=0x3f).contains(&byte) {
            // Not part of a CSI sequence: the sequence was cut short.
            return Key::Unknown;
        }
        // An over-long sequence is still consumed to its end, so its tail
        // never reaches the draft as text.
        if params.len() < 64 {
            params.push(byte as char);
        }
    };
    // Focus reports (`CSI I` / `CSI O`, asked for with `CSI ?1004h`).
    if let Some(focused) = crate::presence::focus_report(&params, final_byte) {
        crate::presence::set_focused(focused);
        return Key::Unknown;
    }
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
    match key_event(&params) {
        // Held down: the talk key says so once. Anything else repeats as
        // it always has.
        REPEATED if final_byte == b'u' && coded_csi_key(&params, b'u') == Key::Ctrl(crate::dictate::TALK) => return Key::Unknown,
        RELEASED => {
            const CTRL: [u32; 2] = [57442, 57448];
            let code = csi_numbers(&params)[0];
            let talk = coded_csi_key(&params, b'u') == Key::Ctrl(crate::dictate::TALK) || code == crate::dictate::TALK as u32;
            return if final_byte == b'u' && (talk || CTRL.contains(&code)) { Key::Release(crate::dictate::TALK) } else { Key::Unknown };
        }
        _ => {}
    }
    let modifier = csi_numbers(&params).get(1).copied().unwrap_or(1).min(255) as u8;
    match final_byte {
        b'u' if params.starts_with('?') => {
            crate::dictate::keyboard_flags(params[1..].parse().unwrap_or(0));
            Key::Unknown
        }
        b'A' | b'B' | b'C' | b'D' | b'H' | b'F' => arrow_key(final_byte, modifier),
        b'Z' => Key::BackTab,
        b'u' => coded_csi_key(&params, final_byte),
        b'~' => match first_param {
            "1" | "7" => Key::Home,
            "4" | "8" => Key::End,
            "3" => Key::Delete,
            "5" => Key::PageUp,
            "6" => Key::PageDown,
            "27" => coded_csi_key(&params, final_byte),
            "200" => Key::Paste(read_paste(next)),
            _ => Key::Unknown,
        },
        _ => Key::Unknown,
    }
}

/// Keypad keys that do something other than type.
fn functional_key(code: u32) -> Key {
    match code {
        57414 => Key::Enter,
        57417 => Key::Left,
        57418 => Key::Right,
        57419 => Key::Up,
        57420 => Key::Down,
        57421 => Key::PageUp,
        57422 => Key::PageDown,
        57423 => Key::Home,
        57424 => Key::End,
        57426 => Key::Delete,
        _ => Key::Unknown,
    }
}

fn csi_numbers(params: &str) -> Vec<u32> {
    params.split(';').map(|n| n.split(':').next().unwrap_or("").parse().unwrap_or(0)).collect()
}

const REPEATED: u32 = 2;
const RELEASED: u32 = 3;

/// Press (1), repeat (2) or release (3): the kitty protocol's event type,
/// after the modifiers (`CSI 116 ; 5:3 u`).
fn key_event(params: &str) -> u32 {
    params.split(';').nth(1).and_then(|m| m.split(':').nth(1)).and_then(|e| e.parse().ok()).unwrap_or(1)
}

/// What the kitty protocol adds to a key when asked: the key's code on the
/// base layout (`CSI code : shifted : base ; …`), which is what a Ctrl
/// chord means on a layout without Latin letters, and the text it types
/// (`… ; codepoints u`).
fn key_extras(params: &str) -> (Option<u32>, String) {
    let mut fields = params.split(';');
    let base = fields.next().and_then(|codes| codes.split(':').nth(2)).and_then(|c| c.parse().ok());
    let text = fields.nth(1).unwrap_or("").split(':').filter_map(|c| c.parse().ok().and_then(char::from_u32)).filter(|c| !c.is_control()).collect();
    (base, text)
}

/// A key the terminal reported by code point (`CSI code ; mod u`, or
/// `CSI 27 ; mod ; code ~`), from the sequence's parameter bytes and final
/// byte. Shared with the idle composer, whose line editor cannot parse
/// these sequences itself.
pub(crate) fn coded_csi_key(params: &str, final_byte: u8) -> Key {
    let nums = csi_numbers(params);
    let modifier = nums.get(1).copied().unwrap_or(1).min(255) as u8;
    match final_byte {
        b'u' if !params.starts_with(['?', '>', '=']) => {
            let (base, text) = key_extras(params);
            let bits = modifier.saturating_sub(1);
            // The place on the base layout names a chord only where the key
            // has no Latin letter of its own.
            let latin = char::from_u32(nums[0]).is_some_and(|c| c.is_ascii());
            let code = base.filter(|_| bits & 4 != 0 && !latin).unwrap_or(nums[0]);
            let mut chars = text.chars();
            match (chars.next(), chars.next()) {
                (Some(ch), None) => Key::Char(ch),
                (Some(_), Some(_)) => Key::Paste(text),
                // A key without text on its own code (Shift, Caps Lock, …)
                // is no character.
                _ if (57344..=63743).contains(&nums[0]) => functional_key(nums[0]),
                // Super and the like are the system's.
                _ if bits & 0b11_1000 != 0 => Key::Unknown,
                _ => match coded_key(code, modifier) {
                    Key::Char(ch) if bits & 1 != 0 => Key::Char(ch.to_ascii_uppercase()),
                    key => key,
                },
            }
        }
        b'~' if nums.first() == Some(&27) => coded_key(nums.get(2).copied().unwrap_or(0), modifier),
        _ => Key::Unknown,
    }
}

/// Collect a bracketed paste up to the closing `ESC [ 201 ~`. Text past the
/// size cap is read and dropped, so it never arrives as typed keys (a
/// newline in it would send a message). Escape sequences and control
/// characters inside are removed.
fn read_paste(next: &mut dyn FnMut(i32) -> Option<u8>) -> String {
    const END: &[u8] = b"\x1b[201~";
    const CAP: usize = 4 << 20;
    let mut bytes: Vec<u8> = Vec::new();
    let mut tail: Vec<u8> = Vec::new();
    while let Some(byte) = next(500) {
        if bytes.len() < CAP {
            bytes.push(byte);
            if bytes.ends_with(END) {
                bytes.truncate(bytes.len() - END.len());
                break;
            }
        } else {
            tail.push(byte);
            if tail.len() > END.len() {
                tail.remove(0);
            }
            if tail == END {
                break;
            }
        }
    }
    let text = String::from_utf8_lossy(&bytes).replace("\r\n", "\n").replace('\r', "\n");
    paste::without_marks(&strip_terminal_sequences(&text))
}

pub use meccha_stage::clean::strip as strip_terminal_sequences;

/// Read the next key from the terminal, polling `stop` so the reader thread
/// can exit promptly, and calling `idle` about 25 times a second meanwhile.
fn read_key_stoppable(stop: Option<&AtomicBool>, idle: &dyn Fn()) -> KeyInput {
    loop {
        if stop.map(|flag| flag.load(Ordering::SeqCst)).unwrap_or(false) {
            return KeyInput::Eof;
        }
        match read_raw_byte(40) {
            RawRead::Timeout => idle(),
            RawRead::Eof => return KeyInput::Eof,
            RawRead::Byte(first) => {
                let mut next = |timeout: i32| match read_raw_byte(timeout) {
                    RawRead::Byte(b) => Some(b),
                    _ => None,
                };
                return KeyInput::Key(decode_input(first, &mut next));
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
            Ok(Some(decode_input(first, &mut next)))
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
    /// The prompt, live while the turn runs. Its owner is the session: it
    /// was there before and stays after.
    composer: Arc<Mutex<Composer>>,
    /// That prompt is the one on screen (not in tests).
    on_screen: bool,
    steers_notify: Notify,
}

impl SessionState {
    /// Stop the turn. The draft and what waits in the queue stay where they
    /// are.
    fn request_interrupt(&self) {
        self.interrupted.store(true, Ordering::SeqCst);
        self.interrupts.notify_one();
    }

    fn composer(&self) -> MutexGuard<'_, Composer> {
        crate::composer::lock(&self.composer)
    }

    /// Do something with the prompt, show it, and see to what it asks for.
    fn with_composer(&self, f: impl FnOnce(&mut Composer)) {
        let asked = {
            let mut composer = self.composer();
            f(&mut composer);
            if self.on_screen {
                crate::composer::refresh(&composer);
            }
            composer.take_asked()
        };
        for asked in asked {
            self.answer(asked);
        }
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
        if !self.steer_enabled.load(Ordering::SeqCst) {
            return self.key_without_prompt(&key);
        }
        // While someone speaks, every key is for their dictation.
        let speaks = |composer: &Composer| composer.voice.is_some();
        if !speaks(&self.composer()) && self.panel_key(&key) {
            return self.with_composer(|composer| composer.away = crate::panel::focused());
        }
        self.with_composer(|composer| composer.key(&key));
        if speaks(&self.composer()) {
            crate::panel::unfocus();
        }
    }

    /// Something runs that shows no prompt: the keys that act still do, and
    /// what is typed waits in the draft.
    fn key_without_prompt(&self, key: &Key) {
        match key {
            Key::Esc | Key::Ctrl('c') => self.answer(Asked::Stop),
            Key::Ctrl('o') => self.answer(Asked::Transcript),
            Key::Ctrl('z') => self.answer(Asked::Suspend),
            Key::Ctrl('l') => self.answer(Asked::ClearScreen),
            Key::Ctrl('g') => self.answer(Asked::Attention),
            Key::BackTab => cycle_turn_mode(),
            Key::AltEnter | Key::Ctrl('j') => self.composer().editor.insert_text("\n"),
            Key::Char(_) | Key::Paste(_) => self.edit_draft(key),
            key if is_draft_edit(key) => self.edit_draft(key),
            _ => {}
        }
    }

    /// What the prompt asks for, while a turn runs.
    fn answer(&self, asked: Asked) {
        match asked {
            Asked::Stop => self.request_interrupt(),
            // The transcript opens now, live, like the agent panel's `main`
            // row; the turn keeps running underneath.
            Asked::Transcript => {
                crate::panel::open(&crate::panel::Target::Main);
            }
            Asked::Suspend => {
                suspend();
            }
            Asked::ClearScreen => crate::bottom::clear_screen(),
            Asked::Attention => crate::interactive::supervise_attend_live(crate::panel::color()),
            Asked::Edit => {
                crate::composer::edit_draft(&self.composer);
                self.with_composer(|_| {});
            }
            Asked::Send(message) => self.send(message),
            Asked::Exit | Asked::Agents | Asked::CatchUp => {}
        }
    }

    /// A line sent while the turn runs. Pastes stay folded while it waits;
    /// they expand when the message reaches the model.
    fn send(&self, message: String) {
        let after = |message: String| queue_command(&message);
        if crate::mission::quick_request(&message).is_some() {
            // `/quick …` (`/btw …`): a side request, delivered now.
            self.composer().messages.push_back(message);
            self.steers_notify.notify_one();
        } else if let Some(applied) = crate::mission::live_command(&expand_pastes(&message)) {
            // `/mission pause|resume|stop|tighten` and `/answer` reach the
            // running mission at once. Incomplete ones run after the turn,
            // which prints how to use them.
            if applied.is_err() {
                after(message);
            }
        } else if crate::interactive::overlay::open_live(&message) {
            // `/mission`, `/inbox` and `/digest` opened over it.
        } else if names_command(&message) || message.starts_with(['!', '#']) {
            // Commands, shell lines and lessons are the person's own, never
            // sent to the model: they run after the turn, or at its next
            // step ([`take_setup_command`]).
            after(message);
        } else {
            sent(&message);
            self.composer().messages.push_back(message);
            self.steers_notify.notify_one();
        }
        self.with_composer(|_| {});
    }

    /// Move the dictation on (called by the reader thread between keys).
    fn voice_tick(&self) {
        if self.composer().voice.is_some() {
            self.with_composer(Composer::tick);
        }
    }

    /// Apply an editing key to the draft and nothing else.
    fn edit_draft(&self, key: &Key) {
        let cwd = std::env::current_dir().unwrap_or_default();
        composer_edit(&mut self.composer().editor, key, &cwd);
    }

    /// Keys for the agent panel. ↓ on an empty composer moves focus into
    /// the panel; there ↑/↓ select, Enter (or a click) opens the agent's
    /// session in the viewer, Esc returns to the composer. Typing returns
    /// to the composer too. Returns true when the key was used.
    fn panel_key(&self, key: &Key) -> bool {
        if !crate::panel::focused() {
            if *key == Key::Down && self.composer().editor.text.is_empty() && crate::panel::has_agents() {
                return crate::panel::focus();
            }
            return false;
        }
        let color = crate::panel::color();
        match key {
            Key::Up => {
                crate::panel::step(-1);
            }
            Key::Down => {
                crate::panel::step(1);
            }
            // Peek at the selected row; in a question's peek digits answer,
            // in a held action's `y`/`n` decide.
            Key::Char(' ') => crate::panel::toggle_peek(),
            Key::Char(d @ '1'..='9') if crate::panel::peek_target().is_some() => {
                crate::interactive::supervise_peek_answer(*d as usize - '0' as usize, color);
            }
            Key::Char(c @ ('y' | 'n')) if crate::panel::peek_target().is_some() => {
                if !crate::interactive::supervise_peek_decide(*c == 'y', color) {
                    crate::panel::unfocus();
                    return false;
                }
            }
            // Ctrl+X twice stops the selected agent.
            Key::Ctrl('x') => {
                crate::panel::stop_key();
            }
            Key::Ctrl('g') => crate::interactive::supervise_attend_live(color),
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

static COMMAND_QUEUED: Notify = Notify::const_new();

/// Run `/command` after the turn ends (a held approval from the panel).
pub fn queue_command(command: &str) {
    QUEUED_COMMANDS.lock().unwrap().push(command.to_string());
    COMMAND_QUEUED.notify_waiters();
}

/// The oldest line that sets Meccha up, for a turn that is between two steps.
pub(crate) fn take_setup_command() -> Option<String> {
    let mut commands = QUEUED_COMMANDS.lock().unwrap();
    let at = commands.iter().position(|c| crate::interactive::sets_up(c))?;
    Some(commands.remove(at))
}

/// What a waiting line may do has changed: see [`command_waits`].
pub(crate) fn look_again() {
    COMMAND_QUEUED.notify_waiters();
}

/// Until a line waits that `wanted` picks.
pub(crate) async fn command_waits(wanted: impl Fn(&str) -> bool) {
    loop {
        let queued = COMMAND_QUEUED.notified();
        tokio::pin!(queued);
        queued.as_mut().enable();
        if QUEUED_COMMANDS.lock().unwrap().iter().any(|c| wanted(c)) {
            return;
        }
        queued.await;
    }
}

/// Drain the `/command` lines typed during the turn, oldest first.
pub fn take_queued_commands() -> Vec<String> {
    std::mem::take(&mut *QUEUED_COMMANDS.lock().unwrap())
}

/// The oldest line that waits for the end of the turn.
pub(crate) fn take_first_command() -> Option<String> {
    let mut commands = QUEUED_COMMANDS.lock().unwrap();
    (!commands.is_empty()).then(|| commands.remove(0))
}

/// Take the newest `/command` line back, for editing.
pub(crate) fn take_last_command() -> Option<String> {
    QUEUED_COMMANDS.lock().unwrap().pop()
}

/// How many `/command` lines are waiting for the turn to end.
pub fn queued_command_count() -> usize {
    QUEUED_COMMANDS.lock().unwrap().len()
}

/// The `/command` lines waiting for the turn to end, oldest first.
pub fn queued_commands() -> Vec<String> {
    QUEUED_COMMANDS.lock().unwrap().clone()
}

fn input_loop(session: Arc<InputSession>) {
    while !session.state.stop.load(Ordering::SeqCst) {
        let key = read_key_stoppable(Some(&session.state.stop), &|| session.state.voice_tick());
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
    fn new(steer_enabled: bool, composer: Arc<Mutex<Composer>>, on_screen: bool) -> Self {
        Self {
            state: SessionState {
                queue: Mutex::new(VecDeque::new()),
                cond: Condvar::new(),
                stop: AtomicBool::new(false),
                prompt_active: AtomicBool::new(false),
                interrupted: AtomicBool::new(false),
                interrupts: Notify::new(),
                steer_enabled: AtomicBool::new(steer_enabled),
                composer,
                on_screen,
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
        !self.state.composer().messages.is_empty()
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

/// Is a turn running with the composer live under it?
pub fn turn_running() -> bool {
    active_session().is_some()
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
    /// Bracketed paste was turned on for this reader (no turn running), so
    /// a pasted newline never confirms a choice.
    paste: bool,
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
                    paste: false,
                });
            }
        }
        let guard = TermiosGuard::enter()?;
        let paste = std::io::stdout().is_terminal() && !PASTE_ON.swap(true, Ordering::SeqCst);
        if paste {
            write_stdout_raw("\x1b[?2004h");
        }
        Some(Self {
            session: None,
            _guard: Some(guard),
            paste,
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
        if self.paste {
            write_stdout_raw("\x1b[?2004l");
            PASTE_ON.store(false, Ordering::SeqCst);
        }
    }
}

// ── Suspend (Ctrl+Z) and clear (Ctrl+L) ─────────────────────────────────────

/// Whether a shell with job control can bring Meccha back after it stops:
/// Meccha's process group owns the terminal, and its parent (the shell)
/// sits in another group of the same session. Stopping otherwise would
/// leave nobody to send `fg`.
pub(crate) fn can_suspend() -> bool {
    if !std::io::stdin().is_terminal() {
        return false;
    }
    unsafe {
        let group = libc::getpgrp();
        let parent = libc::getppid();
        libc::tcgetpgrp(libc::STDIN_FILENO) == group
            && libc::getpgid(parent) != group
            && libc::getsid(parent) == libc::getsid(0)
    }
}

/// Ctrl+Z: hand the terminal back to the shell in the state Meccha found it
/// (cooked mode, cursor shown, bracketed paste and mouse off), stop until
/// `fg`, then take it back and draw the prompt again. Does nothing (returns
/// false) when no shell could resume Meccha.
pub fn suspend() -> bool {
    let farewell = crate::theme::paint_hex(crate::theme::MUTED, "Meccha is suspended · run fg to bring it back", true);
    can_suspend() && lend_terminal(&format!("{farewell}\x1b[0m\r\n"), || unsafe { stop_group() }).is_some()
}

/// Run `f`, which takes over the terminal (the person's text editor), and
/// draw the prompt again afterwards. No dialog opens meanwhile.
pub(crate) fn with_screen<T>(f: impl FnOnce() -> std::io::Result<T>) -> std::io::Result<T> {
    let _dialogs = crate::select::hold_dialogs();
    lend_terminal("", f).unwrap_or_else(|| Err(std::io::Error::other("the terminal is in use")))
}

/// The terminal as the shell had it while `f` runs, with `farewell` where
/// the prompt was. `None` when it is lent already.
fn lend_terminal<T>(farewell: &str, f: impl FnOnce() -> T) -> Option<T> {
    crate::panel::unfocus();
    let focus_was_on = crate::presence::reporting();
    let mut seq = String::from("\x1b[0m");
    seq.push_str(crate::dictate::keys_off_sequence());
    seq.push_str(crate::panel::mouse_off_sequence());
    if focus_was_on {
        seq.push_str(crate::presence::off_sequence());
    }
    seq.push_str(&crate::term_status::restore_sequence());
    if PASTE_ON.load(Ordering::SeqCst) {
        seq.push_str("\x1b[?2004l");
    }
    seq.push_str("\x1b[?25h");
    seq.push_str(farewell);
    if !crate::bottom::hand_over(&seq) {
        return None;
    }
    let mut current: libc::termios = unsafe { std::mem::zeroed() };
    let have_current = unsafe { libc::tcgetattr(libc::STDIN_FILENO, &mut current) } == 0;
    let cooked = match STARTUP_TERMIOS.get() {
        Some(Some(startup)) => Some(*startup),
        _ => have_current.then(|| {
            let mut cooked = current;
            cooked.c_lflag |= libc::ICANON | libc::ECHO | libc::ISIG | libc::IEXTEN;
            cooked.c_iflag |= libc::IXON | libc::ICRNL;
            cooked
        }),
    };
    if let Some(cooked) = cooked {
        unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &cooked) };
    }
    let out = f();
    if have_current {
        unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &current) };
    }
    if PASTE_ON.load(Ordering::SeqCst) {
        write_stdout_raw("\x1b[?2004h");
    }
    if focus_was_on {
        crate::presence::enable_reporting();
    }
    crate::bottom::take_back();
    Some(out)
}

/// Stop the whole process group, once, and return when it runs again. The
/// group's signal reaches this process on any thread, maybe after this one
/// has run on (writing the frame and raw mode meant for after `fg`), so
/// this process ignores that one and stops by a signal raised on this
/// thread, which takes effect before the next instruction. Two stops would
/// make `fg` stop again at once.
#[cfg(unix)]
unsafe fn stop_group() {
    let before = libc::signal(libc::SIGTSTP, libc::SIG_IGN);
    libc::kill(0, libc::SIGTSTP);
    libc::signal(libc::SIGTSTP, if before == libc::SIG_ERR { libc::SIG_DFL } else { before });
    libc::raise(libc::SIGTSTP);
}

// ── Pastes ──────────────────────────────────────────────────────────────────

/// Whether a message calls a slash command. A first word with another `/`
/// in it is a path (`/tmp/build.log shows an error`): a message.
pub fn names_command(message: &str) -> bool {
    message.strip_prefix('/').is_some_and(|rest| !rest.split_whitespace().next().unwrap_or("").contains('/'))
}

/// What a bracketed paste puts in a composer: dragged-in files become
/// mentions, a large paste becomes one mark, anything else is inserted as is
/// (minus terminal sequences and the newline a copied line drags along).
pub fn paste_insert(text: &str, cwd: &std::path::Path) -> String {
    let text = strip_terminal_sequences(&text.replace("\r\n", "\n").replace('\r', "\n"));
    if let Some(mentions) = dropped_paths(&text, cwd) {
        return mentions;
    }
    if paste::is_large(&text) {
        return paste::store(text);
    }
    text.strip_suffix('\n').unwrap_or(&text).to_string()
}

/// Split a paste the way a shell would (quotes, backslash escapes), for
/// paths dropped onto the terminal.
fn shell_words(text: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut chars = text.trim().chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\'' => {
                in_word = true;
                loop {
                    match chars.next()? {
                        '\'' => break,
                        c => word.push(c),
                    }
                }
            }
            '"' => {
                in_word = true;
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' => word.push(chars.next()?),
                        c => word.push(c),
                    }
                }
            }
            '\\' => {
                in_word = true;
                word.push(chars.next()?);
            }
            c if c.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            c => {
                in_word = true;
                word.push(c);
            }
        }
    }
    if in_word {
        words.push(word);
    }
    Some(words)
}

/// A path as a terminal drops it: absolute, `~/…`, a `file://` URI, or a
/// Windows path (Windows Terminal on WSL) reachable under `/mnt`.
fn dropped_path(word: &str) -> Option<std::path::PathBuf> {
    use std::path::PathBuf;
    let path = if let Some(uri) = word.strip_prefix("file://") {
        let uri = uri.strip_prefix("localhost").unwrap_or(uri);
        PathBuf::from(percent_decode(uri)?)
    } else if let Some(rest) = word.strip_prefix("~/") {
        dirs::home_dir()?.join(rest)
    } else if word.starts_with('/') {
        PathBuf::from(word)
    } else {
        let bytes = word.as_bytes();
        if bytes.len() > 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && (bytes[2] == b'\\' || bytes[2] == b'/') {
            let drive = (bytes[0] as char).to_ascii_lowercase();
            PathBuf::from(format!("/mnt/{drive}/{}", word[3..].replace('\\', "/")))
        } else {
            return None;
        }
    };
    path.exists().then_some(path)
}

fn percent_decode(text: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut iter = text.bytes();
    while let Some(byte) = iter.next() {
        if byte == b'%' {
            let hex = [iter.next()?, iter.next()?];
            bytes.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
        } else {
            bytes.push(byte);
        }
    }
    String::from_utf8(bytes).ok()
}

/// When a paste is nothing but existing files dropped onto the terminal,
/// the text to insert instead: each file as an `@`-mention (relative to the
/// project when inside it), or a quoted path when it contains spaces, then
/// a space so typing can go on.
pub fn dropped_paths(text: &str, cwd: &std::path::Path) -> Option<String> {
    if text.trim().is_empty() || text.trim().contains('\n') {
        return None;
    }
    let words = shell_words(text)?;
    if words.is_empty() || words.len() > 32 {
        return None;
    }
    let mut out = Vec::new();
    for word in &words {
        let path = dropped_path(word)?;
        let shown = match path.strip_prefix(cwd) {
            Ok(rel) if !rel.as_os_str().is_empty() => rel.to_string_lossy().to_string(),
            _ => path.to_string_lossy().to_string(),
        };
        let shown = if path.is_dir() && !shown.ends_with('/') { format!("{shown}/") } else { shown };
        out.push(if shown.chars().any(char::is_whitespace) {
            format!("\"{}\"", shown.replace('"', "\\\""))
        } else {
            format!("@{shown}")
        });
    }
    Some(format!("{} ", out.join(" ")))
}

/// Read a dialog or selection line with Esc to cancel and Ctrl+C to interrupt.
pub fn read_line_prompt() -> LineOutcome {
    read_line_prompt_unless(None).unwrap_or(LineOutcome::Cancelled)
}

/// The same; `None` once `gone` says nobody will answer.
pub fn read_line_prompt_unless(gone: Option<&dyn Fn() -> bool>) -> Option<LineOutcome> {
    if active_session().is_none() && !std::io::stdin().is_terminal() {
        let mut line = String::new();
        let _ = std::io::stdin().read_line(&mut line);
        return Some(LineOutcome::Line(line.trim().to_string()));
    }
    clear_bottom_line();
    let Some(mut reader) = KeyReader::open() else {
        let mut line = String::new();
        let _ = std::io::stdin().read_line(&mut line);
        return Some(LineOutcome::Line(line.trim().to_string()));
    };
    let mut left = false;
    let (outcome, echo) = read_line_from(|| loop {
        match reader.read(Duration::from_millis(250)) {
            Ok(Some(key)) => return Some(key),
            Ok(None) if gone.is_some_and(|gone| gone()) => {
                left = true;
                return None;
            }
            Ok(None) => continue,
            Err(()) => return None,
        }
    });
    write_prompt_echo(&echo);
    if outcome == LineOutcome::Interrupted {
        reader.interrupt_turn();
    }
    (!left).then_some(outcome)
}

/// A single-line editor: insert anywhere, ←/→/Home/End, Backspace/Delete,
/// Ctrl+U/K/W/Y, and pastes (newlines become spaces). Echo is written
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

fn write_prompt_echo(text: &str) {
    write_stdout(text);
}

#[cfg(test)]
mod live_tests {
    use super::*;

    /// A turn with a prompt of its own, on no screen.
    pub(super) fn session() -> InputSession {
        let mut composer = Composer::new();
        composer.busy = true;
        InputSession::new(true, Arc::new(Mutex::new(composer)), false)
    }

    #[test]
    fn slash_lines_typed_mid_turn_are_queued_as_commands() {
        let session = session();
        for ch in "/checkpoints".chars() {
            session.state.handle_key(KeyInput::Key(Key::Char(ch)));
        }
        session.state.handle_key(KeyInput::Key(Key::Enter));
        assert!(!session.has_pending_steer());
        assert_eq!(queued_command_count(), 1);
        assert_eq!(take_queued_commands(), vec!["/checkpoints".to_string()]);
        assert_eq!(queued_command_count(), 0);
    }

    #[test]
    fn a_turn_keeps_the_draft_and_what_waits_apart() {
        let session = session();
        let line = |text: &str| type_keys(&session, &text.chars().map(Key::Char).chain([Key::Enter]).collect::<Vec<_>>());
        line("first");
        line("second");
        type_keys(&session, &[Key::Char('x')]);
        session.state.request_interrupt();
        let mut composer = session.state.composer();
        composer.busy = false;
        assert_eq!(composer.editor.text, "x");
        assert_eq!(composer.messages, ["first", "second"]);
        // The newest comes back for editing; Enter on nothing sends the oldest.
        composer.key(&Key::Ctrl('c'));
        composer.key(&Key::Enter);
        assert_eq!(composer.take_asked(), [Asked::Send("first".into())]);
        composer.key(&Key::Up);
        assert_eq!(composer.editor.text, "second");
        assert!(composer.messages.is_empty());
    }

    #[test]
    fn speech_goes_into_the_draft_and_the_turn_goes_on() {
        use crate::voice::script::Script;
        let session = session();
        let state = &session.state;
        let settle = || {
            while state.composer().voice.is_some() {
                state.voice_tick();
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        let speak = || {
            state.composer().voice = Some(crate::dictate::Dictation::scripted(Script::saying("check the header").at_speed(30.0)));
            while state.composer().voice.as_ref().is_some_and(|v| v.words_so_far() != "check the header") {
                state.voice_tick();
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        speak();
        // Enter finishes and sends nothing; the next one steers.
        state.handle_key(KeyInput::Key(Key::Enter));
        settle();
        assert!(!session.has_pending_steer());
        assert_eq!(state.composer().editor.text, "check the header");
        state.handle_key(KeyInput::Key(Key::Enter));
        assert!(session.has_pending_steer());
        // Typing takes over: the words first, then the keys as pressed.
        speak();
        for key in [Key::Char(' '), Key::Char('x')] {
            state.handle_key(KeyInput::Key(key));
        }
        settle();
        assert_eq!(state.composer().editor.text, "check the header x");
        // Esc ends the dictation, not the turn.
        speak();
        state.handle_key(KeyInput::Key(Key::Esc));
        assert!(state.composer().voice.is_none());
        assert!(!state.interrupted.load(Ordering::SeqCst));
        assert_eq!(state.composer().editor.text, "check the header x");
    }

    #[test]
    fn slash_opens_the_command_menu_mid_turn() {
        use crate::interactive::complete::{self as composer, SlashEntry};
        let entries: Vec<SlashEntry> = composer::BUILTIN_COMMANDS
            .iter()
            .map(|(g, n, d)| SlashEntry {
                name: n.to_string(),
                description: d.to_string(),
                group: g.to_string(),
                subcommands: composer::builtin_subcommands(n.split_whitespace().next().unwrap()),
            })
            .collect();
        composer::publish_commands(&entries);
        let session = session();
        let chars = |text: &str| text.chars().map(Key::Char).collect::<Vec<_>>();
        type_keys(&session, &chars("/re"));
        // ↓ moves the selection (not history), Tab completes it.
        type_keys(&session, &[Key::Down, Key::Tab]);
        assert_eq!(draft(&session).0, "/rewind ");
        // Esc closes the menu, not the turn; the next Esc stops the turn.
        type_keys(&session, &[Key::Ctrl('u')]);
        type_keys(&session, &chars("/mission pa"));
        type_keys(&session, &[Key::Esc]);
        assert!(!session.is_interrupted());
        type_keys(&session, &[Key::Tab]);
        assert_eq!(draft(&session).0, "/mission pa", "a dismissed menu completes nothing");
        type_keys(&session, &[Key::Backspace, Key::Tab]);
        assert_eq!(draft(&session).0, "/mission pause ");
        // Enter on a command that needs an argument completes it.
        type_keys(&session, &[Key::Ctrl('u')]);
        type_keys(&session, &chars("/ren"));
        type_keys(&session, &[Key::Enter]);
        assert_eq!(draft(&session).0, "/rename ");
        // An unknown command stays put; Tab takes the suggestion.
        type_keys(&session, &[Key::Ctrl('u')]);
        type_keys(&session, &chars("/hepl"));
        type_keys(&session, &[Key::Enter]);
        assert_eq!(draft(&session).0, "/hepl");
        type_keys(&session, &[Key::Tab]);
        assert_eq!(draft(&session).0, "/help ");
        type_keys(&session, &[Key::Ctrl('u'), Key::Esc]);
        assert!(session.is_interrupted());
    }

    pub(super) fn type_keys(session: &InputSession, keys: &[Key]) {
        for key in keys {
            session.state.handle_key(KeyInput::Key(key.clone()));
        }
    }

    pub(super) fn draft(session: &InputSession) -> (String, usize) {
        let editor = &session.state.composer().editor;
        (editor.text.clone(), editor.cursor)
    }

    #[test]
    fn mid_turn_composer_edits_at_the_cursor() {
        let session = session();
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
        let session = session();
        type_keys(&session, &[Key::BackTab]);
        assert_eq!(engine.current_mode(), PermissionMode::AcceptEdits);
        assert_eq!(turn_mode().unwrap().0, PermissionMode::AcceptEdits.to_string());
        // A change made elsewhere (a plan dialog) shows on the next frame.
        engine.set_mode(PermissionMode::Plan);
        assert_eq!(turn_mode().unwrap().0, PermissionMode::Plan.to_string());
    }
}

/// A live input session for one interactive turn.
pub struct TurnInput {
    session: Arc<InputSession>,
    guard: Option<TermiosGuard>,
    handle: Option<JoinHandle<()>>,
    /// The prompt was on screen before.
    shown_before: bool,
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
        let composer = crate::composer::session();
        let session = Arc::new(InputSession::new(steer_enabled, composer.clone(), steer_enabled));
        let shown_before = crate::composer::on_screen();
        if steer_enabled {
            {
                let mut composer = crate::composer::lock(&composer);
                composer.busy = true;
                composer.away = false;
                composer.hint = None;
            }
            crate::bottom::begin_live_region();
            crate::bottom::hold(true);
            crate::composer::show(true);
        }
        // The turn is the answer to what was sent.
        crate::dictate::reviewed();
        *active_slot().lock().unwrap() = Some(session.clone());
        let thread_session = session.clone();
        let handle = std::thread::spawn(move || {
            input_loop(thread_session);
        });
        Some(Self {
            session,
            guard: Some(guard),
            handle: Some(handle),
            shown_before,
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
        // The prompt goes on as it is: its draft, its queue, and whoever is
        // still speaking into it.
        crate::composer::rest();
        // The height the turn has taken is given back.
        crate::bottom::hold(false);
        crate::bottom::set_live_region(Vec::new());
        crate::bottom::set_below(Vec::new());
        if self.shown_before {
            crate::composer::redraw();
        } else {
            crate::composer::show(false);
        }
    }
}

/// Append text to the running turn's composer draft (keys typed while a
/// dialog was open that were meant for the composer).
pub fn append_to_draft(text: &str) {
    if let Some(session) = active_session() {
        if session.state.steer_enabled.load(Ordering::SeqCst) {
            session.state.composer().editor.insert_text(text);
        }
    }
}

/// Is there no half-written message under the running turn?
pub fn draft_is_empty() -> bool {
    active_session().is_none_or(|session| session.state.composer().editor.text.trim().is_empty())
}

/// Keys that edit a draft (delete, cut, put back, move within the line)
/// and mean nothing to a list of choices.
pub fn is_draft_edit(key: &Key) -> bool {
    matches!(
        key,
        Key::Backspace
            | Key::Delete
            | Key::Left
            | Key::Right
            | Key::WordLeft
            | Key::WordRight
            | Key::DeleteWordRight
            | Key::Ctrl('u' | 'w' | 'k' | 'y' | 'h' | 'a' | 'e' | 'b' | 'f')
    )
}

/// Apply an editing key to the running turn's composer draft, exactly as
/// the composer would (keys typed while a dialog opened, mid-word: a
/// Ctrl+U right after `/mi` clears the line instead of being lost).
pub fn edit_draft(key: &Key) {
    if let Some(session) = active_session().filter(|s| s.state.steer_enabled.load(Ordering::SeqCst)) {
        session.state.edit_draft(key);
    }
}

/// What the line above the prompt calls a permission mode: (text, color), or
/// None for the default.
pub type ModeLabel = fn(crate::config::PermissionMode) -> Option<(String, &'static str)>;

/// The agent's permission engine, whether Shift+Tab may reach
/// bypass, and how a mode is labelled. Read every frame, so a mode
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

/// The label for the agent's current permission mode.
pub fn turn_mode() -> Option<(String, &'static str)> {
    let guard = TURN_MODE.lock().unwrap();
    let mode = guard.as_ref()?;
    (mode.label)(mode.permissions.current_mode())
}

/// Shift+Tab: switch the agent to the next mode.
pub(crate) fn cycle_turn_mode() {
    let guard = TURN_MODE.lock().unwrap();
    if let Some(mode) = guard.as_ref() {
        let next = mode.permissions.current_mode().next(mode.bypass_allowed, || mode.permissions.sandbox_available());
        mode.permissions.set_users_mode(next);
    }
}

type OnSteer = Box<dyn Fn(&str) + Send>;

/// Hears each message the moment it is sent under the running turn.
static ON_STEER: Mutex<Option<OnSteer>> = Mutex::new(None);

pub fn on_steer(hear: Option<OnSteer>) {
    *ON_STEER.lock().unwrap_or_else(|p| p.into_inner()) = hear;
}

/// Tell whoever listens (see [`on_steer`]) what was sent, pastes expanded as
/// they are on delivery.
fn sent(message: &str) {
    if let Some(hear) = ON_STEER.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
        hear(&expand_pastes(message));
    }
}

/// Send `text` to the running turn, as if typed under it. False when no
/// turn runs.
pub fn steer(text: &str) -> bool {
    let Some(session) = active_session() else { return false };
    sent(text);
    session.state.composer().messages.push_back(text.to_string());
    session.state.steers_notify.notify_one();
    session.state.with_composer(|_| {});
    true
}

/// The messages typed while the turn runs, for the model's next step.
pub fn drain_steers() -> Vec<String> {
    let Some(session) = active_session() else {
        return Vec::new();
    };
    let messages: Vec<String> = session.state.composer().messages.drain(..).collect();
    if !messages.is_empty() && session.state.on_screen {
        crate::composer::delivered();
    }
    messages.iter().map(|m| expand_pastes(m)).collect()
}

/// Steering messages queued but not yet applied, oldest first.
pub fn queued_steers() -> Vec<String> {
    active_session().map(|session| session.state.composer().messages.iter().cloned().collect()).unwrap_or_default()
}

/// True when the turn has a live raw-input session with the composer enabled.
pub fn steer_enabled() -> bool {
    active_session()
        .map(|session| session.state.steer_enabled.load(Ordering::SeqCst))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::live_tests::{draft, session, type_keys};
    use super::*;

    fn decode(bytes: &[u8]) -> Key {
        let mut rest: VecDeque<u8> = bytes[1..].iter().copied().collect();
        let mut next = |_: i32| rest.pop_front();
        decode_key(bytes[0], &mut next)
    }

    #[cfg(unix)]
    #[test]
    fn keys_typed_before_the_composer_reach_it() {
        let typed = |text: &str| typed_ahead_in(text.as_bytes());
        assert_eq!(typed("fix the bug"), (None, "fix the bug".into()));
        assert_eq!(typed("fixx\x7f it\nand\ntest"), (Some("fix it".into()), "and\ntest".into()));
        assert_eq!(typed("é日\x1b[D!"), (None, "é!日".into()));
        assert_eq!(typed("\n\n"), (None, String::new()));
    }

    #[test]
    fn a_suspended_meccha_runs_again_after_one_fg() {
        for _ in 0..20 {
            unsafe {
                let pid = libc::fork();
                assert!(pid >= 0);
                if pid == 0 {
                    // Only async-signal-safe calls in the child.
                    libc::setpgid(0, 0);
                    stop_group();
                    libc::_exit(7);
                }
                let mut status = 0;
                assert_eq!(libc::waitpid(pid, &mut status, libc::WUNTRACED), pid);
                assert!(libc::WIFSTOPPED(status), "it stops: {status:#x}");
                libc::kill(pid, libc::SIGCONT);
                assert_eq!(libc::waitpid(pid, &mut status, libc::WUNTRACED), pid);
                let again = libc::WIFSTOPPED(status);
                if again {
                    libc::kill(pid, libc::SIGKILL);
                    libc::waitpid(pid, &mut status, 0);
                }
                assert!(!again, "it stopped a second time");
                assert_eq!(libc::WEXITSTATUS(status), 7);
            }
        }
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

    /// Decode every key in `bytes`, as the reader thread would.
    fn decode_all(bytes: &[u8]) -> Vec<Key> {
        let mut rest: VecDeque<u8> = bytes.iter().copied().collect();
        let mut keys = Vec::new();
        while let Some(first) = rest.pop_front() {
            let mut next = |_: i32| rest.pop_front();
            keys.push(decode_key(first, &mut next));
        }
        keys
    }

    #[test]
    fn unknown_sequences_never_leak_as_text() {
        // F-keys (xterm, rxvt, Linux console), focus reports, an SGR
        // sequence, an OSC title, DCS, over-long CSI, Alt+multi-byte.
        for seq in [
            &b"\x1b[15~"[..],
            b"\x1b[24;5~",
            b"\x1bOP",
            b"\x1b[[A",
            b"\x1b[[E",
            b"\x1b[I",
            b"\x1b[O",
            b"\x1b[0m",
            b"\x1b[38;5;196m",
            b"\x1b]0;title\x07",
            b"\x1b]11;rgb:0000/0000/0000\x1b\\",
            b"\x1bPq#0;2;0;0;0\x1b\\",
            b"\x1b[1;2;3;4;5;6;7;8;9;10;11;12;13;14;15;16;17;18;19;20;21;22;23;24;25;26;27;28;29;30m",
            "\x1bé".as_bytes(),
        ] {
            let keys = decode_all(seq);
            assert!(
                keys.iter().all(|k| !matches!(k, Key::Char(_) | Key::Paste(_))),
                "{:?} decoded to {keys:?}",
                String::from_utf8_lossy(seq)
            );
        }
        // Typing goes on normally right after.
        assert_eq!(decode_all(b"\x1b[[Ax"), vec![Key::Unknown, Key::Char('x')]);
    }

    #[test]
    fn decodes_modified_and_alternate_encodings() {
        // Application-mode arrows, with modifiers too.
        assert_eq!(decode(b"\x1bOA"), Key::Up);
        assert_eq!(decode(b"\x1bOH"), Key::Home);
        assert_eq!(decode(b"\x1bO5D"), Key::WordLeft);
        assert_eq!(decode(b"\x1b[1;3D"), Key::WordLeft);
        assert_eq!(decode(b"\x1b[1;5C"), Key::WordRight);
        assert_eq!(decode(b"\x1b[1;5A"), Key::Up);
        assert_eq!(decode(b"\x1b[7~"), Key::Home);
        assert_eq!(decode(b"\x1b[8~"), Key::End);
        assert_eq!(decode(b"\x1b[5~"), Key::PageUp);
        // Kitty keyboard protocol and xterm modifyOtherKeys.
        assert_eq!(decode(b"\x1b[13;2u"), Key::AltEnter);
        // While someone speaks, terminals that can report every press,
        // repeat and release, with the text a key types.
        assert_eq!(decode(b"\x1b[116;5u"), Key::Ctrl('t'));
        assert_eq!(decode(b"\x1b[116;5:2u"), Key::Unknown, "a held key says so once");
        assert_eq!(decode(b"\x1b[116;5:3u"), Key::Release('t'));
        assert_eq!(decode(b"\x1b[57442;5:3u"), Key::Release('t'), "ctrl let go first");
        assert_eq!(decode(b"\x1b[116;1:3u"), Key::Release('t'));
        assert_eq!(decode(b"\x1b[1077::116;5u"), Key::Ctrl('t'), "the same key on a Cyrillic layout");
        assert_eq!(decode(b"\x1b[116::107;5u"), Key::Ctrl('t'), "and on Dvorak, where it is elsewhere");
        assert_eq!(decode(b"\x1b[116;133:3u"), Key::Release('t'), "with Num Lock on");
        assert_eq!(decode(b"\x1b[99;9u"), Key::Unknown, "Super+C");
        assert_eq!(decode(b"\x1b[97;2u"), Key::Char('A'));
        assert_eq!(decode(b"\x1b[97;1:1;97u"), Key::Char('a'));
        assert_eq!(decode(b"\x1b[97;2;65u"), Key::Char('A'));
        assert_eq!(decode(b"\x1b[97;1:3u"), Key::Unknown);
        assert_eq!(decode(b"\x1b[127;1:2u"), Key::Backspace);
        assert_eq!(decode(b"\x1b[27u"), Key::Esc);
        assert_eq!(decode(b"\x1b[13;1:3u"), Key::Unknown);
        assert_eq!(decode(b"\x1b[57441;2u"), Key::Unknown, "Shift alone types nothing");
        assert_eq!(decode(b"\x1b[1;1:3D"), Key::Unknown);
        assert_eq!(decode(b"\x1b[1;5:1D"), decode(b"\x1b[1;5D"));
        assert_eq!(decode(b"\x1b[13u"), Key::Enter);
        assert_eq!(decode(b"\x1b[27;2;13~"), Key::AltEnter);
        assert_eq!(decode(b"\x1b[99;5u"), Key::Ctrl('c'));
        assert_eq!(decode(b"\x1b[9;2u"), Key::BackTab);
        assert_eq!(decode(b"\x1b[27u"), Key::Esc);
        assert_eq!(decode(b"\x1b[97u"), Key::Char('a'));
        // Alt+Backspace cuts a word; Ctrl+H is Backspace.
        assert_eq!(decode(b"\x1b\x7f"), Key::Ctrl('w'));
        assert_eq!(decode(b"\x08"), Key::Backspace);
        assert_eq!(decode(b"\x1a"), Key::Ctrl('z'));
        assert_eq!(decode(b"\x0c"), Key::Ctrl('l'));
        assert_eq!(decode(b"\x19"), Key::Ctrl('y'));
    }

    #[test]
    fn pastes_keep_indentation_and_drop_terminal_sequences() {
        let code = "fn main() {\r\n    if x {\r\n\ty();\r\n    }\r\n}";
        let mut bytes = b"\x1b[200~".to_vec();
        bytes.extend_from_slice(code.as_bytes());
        bytes.extend_from_slice(b"\x1b[201~");
        assert_eq!(decode(&bytes), Key::Paste("fn main() {\n    if x {\n\ty();\n    }\n}".into()));
        let dirty = b"\x1b[200~red \x1b[31mRED\x1b[0m bell\x07 \x1b]0;t\x07ok\x1b[201~";
        assert_eq!(decode(dirty), Key::Paste("red RED bell ok".into()));
        // A paste is one key: nothing after it is lost or doubled.
        assert_eq!(decode_all(b"\x1b[200~a\nb\x1b[201~c"), vec![Key::Paste("a\nb".into()), Key::Char('c')]);
    }

    #[test]
    fn strips_terminal_sequences() {
        assert_eq!(strip_terminal_sequences("a\x1b[1;31mb\x1b[mc"), "abc");
        assert_eq!(strip_terminal_sequences("x\x1b]8;;http://e\x1b\\link\x1b]8;;\x1b\\y"), "xlinky");
        assert_eq!(strip_terminal_sequences("\x1b(Bplain\u{9b}2Jtext\x7f"), "plaintext");
        assert_eq!(strip_terminal_sequences("tab\tnew\nline"), "tab\tnew\nline");
        assert_eq!(strip_terminal_sequences("日本 ✓"), "日本 ✓");
    }

    #[test]
    fn editor_cuts_yanks_and_deletes_forward() {
        let mut e = LineEditor::default();
        e.set("one two three".into());
        e.apply(&Key::Ctrl('w'));
        assert_eq!(e.text, "one two ");
        e.apply(&Key::Ctrl('a'));
        e.apply(&Key::Ctrl('y'));
        assert_eq!(e.text, "threeone two ");
        e.apply(&Key::Ctrl('a'));
        e.apply(&Key::Ctrl('d'));
        assert_eq!(e.text, "hreeone two ");
        e.apply(&Key::Ctrl('k'));
        assert_eq!(e.text, "");
        e.apply(&Key::Ctrl('y'));
        assert_eq!(e.text, "hreeone two ");
    }

    #[test]
    fn multiline_editor_moves_between_lines() {
        let mut e = LineEditor::multiline();
        e.set("first line\nab\nthird".into());
        // From the end of `third` (column 5) up to `ab` (shorter: its end).
        assert!(e.move_line(true));
        assert_eq!(e.cursor, "first line\nab".len());
        assert!(e.move_line(true));
        assert_eq!(e.cursor, 2);
        assert!(!e.move_line(true));
        assert!(e.move_line(false));
        assert_eq!(e.cursor, "first line\nab".len());
        assert!(e.move_line(false));
        assert!(!e.move_line(false));
        // A single-line editor never moves this way.
        let mut single = LineEditor::default();
        single.set("a\nb".into());
        assert!(!single.move_line(true));
    }

    #[test]
    fn dropped_files_become_mentions() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path();
        std::fs::create_dir_all(cwd.join("src")).unwrap();
        std::fs::write(cwd.join("src/main.rs"), "").unwrap();
        std::fs::write(cwd.join("my notes.md"), "").unwrap();
        let main = cwd.join("src/main.rs").display().to_string();
        let notes = cwd.join("my notes.md").display().to_string();
        assert_eq!(dropped_paths(&main, cwd).as_deref(), Some("@src/main.rs "));
        assert_eq!(dropped_paths(&format!("'{main}' "), cwd).as_deref(), Some("@src/main.rs "));
        assert_eq!(dropped_paths(&notes.replace(' ', "\\ "), cwd).as_deref(), Some("\"my notes.md\" "));
        assert_eq!(dropped_paths(&format!("file://{}", notes.replace(' ', "%20")), cwd).as_deref(), Some("\"my notes.md\" "));
        assert_eq!(
            dropped_paths(&format!("{main} '{notes}'"), cwd).as_deref(),
            Some("@src/main.rs \"my notes.md\" ")
        );
        assert_eq!(dropped_paths(&cwd.join("src").display().to_string(), cwd).as_deref(), Some("@src/ "));
        // Text that merely mentions a path, or a missing file, stays text.
        assert_eq!(dropped_paths(&format!("see {main}"), cwd), None);
        assert_eq!(dropped_paths("/no/such/file.rs", cwd), None);
        assert_eq!(dropped_paths(&format!("{main}\n{main}"), cwd), None);
    }

    #[test]
    fn large_pastes_mid_turn_become_chips() {
        let session = session();
        let big: String = (1..=20).map(|i| format!("line {i}\n")).collect();
        type_keys(&session, &[Key::Char('x'), Key::Char(' '), Key::Paste(big.clone())]);
        let (text, cursor) = draft(&session);
        let shown = paste::shown(&text);
        assert!(shown.starts_with("x [Pasted text #") && shown.ends_with(" +20 lines]"), "{shown}");
        assert_eq!(cursor, text.len());
        assert_eq!(expand_pastes(&text), format!("x {}", big.trim_end()));
        // One Backspace removes the whole chip.
        type_keys(&session, &[Key::Backspace]);
        assert_eq!(draft(&session).0, "x ");
        // Small pastes go in as typed, without the trailing newline.
        type_keys(&session, &[Key::Paste("short\n".into())]);
        assert_eq!(draft(&session).0, "x short");
    }

    #[test]
    fn line_editing_keys_work_in_the_live_composer_as_in_the_idle_one() {
        // Typed one by one or arriving in one burst, every readline key
        // edits the draft: `/mi` then Ctrl+U leaves nothing (and no menu).
        let session = session();
        type_keys(&session, &[Key::Char('/'), Key::Char('m'), Key::Char('i'), Key::Ctrl('u')]);
        assert_eq!(draft(&session), (String::new(), 0));
        assert!(session.state.composer().open_menu().is_none());
        type_keys(&session, &[Key::Char('a'), Key::Char(' '), Key::Char('b'), Key::Ctrl('w')]);
        assert_eq!(draft(&session).0, "a ");
        type_keys(&session, &[Key::Ctrl('a'), Key::Char('X'), Key::Ctrl('e'), Key::Char('Y'), Key::Ctrl('a'), Key::Ctrl('k')]);
        assert_eq!(draft(&session).0, "");
        type_keys(&session, &[Key::Ctrl('y')]);
        assert_eq!(draft(&session).0, "Xa Y");
        // Alt+D cuts the word after the cursor, as readline does.
        type_keys(&session, &[Key::Ctrl('a'), Key::DeleteWordRight]);
        assert_eq!(draft(&session).0, " Y");
        assert_eq!(decode_all(b"\x1bd"), vec![Key::DeleteWordRight]);
    }

    #[test]
    fn editing_keys_typed_while_a_dialog_opens_edit_the_draft() {
        // The dialog hands keys typed for the composer to its draft: text
        // goes in, and Ctrl+U / Backspace edit it the same way.
        let session = session();
        session.state.composer().editor.insert_text("/mi");
        session.state.edit_draft(&Key::Ctrl('u'));
        assert_eq!(draft(&session).0, "");
        session.state.composer().editor.insert_text("abc");
        session.state.edit_draft(&Key::Backspace);
        assert_eq!(draft(&session).0, "ab");
        // Keys a choice list uses are not draft edits.
        for key in [Key::Up, Key::Down, Key::Enter, Key::Esc, Key::Tab, Key::Ctrl('c'), Key::Ctrl('o')] {
            assert!(!is_draft_edit(&key), "{key:?}");
        }
        for key in [Key::Ctrl('u'), Key::Ctrl('w'), Key::Ctrl('k'), Key::Backspace, Key::Delete, Key::Left] {
            assert!(is_draft_edit(&key), "{key:?}");
        }
    }

    #[test]
    fn mid_turn_arrows_move_inside_a_multiline_draft() {
        let session = session();
        type_keys(&session, &[Key::Paste("ab\ncd".into()), Key::Up, Key::Char('X')]);
        assert_eq!(draft(&session).0, "abX\ncd");
    }

    #[test]
    fn a_path_at_the_start_is_a_message() {
        for command in ["/", "/help", "/model a/b", "/project:deploy now", "/mission pause"] {
            assert!(names_command(command), "{command}");
        }
        for message in ["/etc/hosts", "/tmp/build.log shows an error, why?", "/usr/ is full", "hello", "", "a /help"] {
            assert!(!names_command(message), "{message}");
        }
    }

    #[test]
    fn word_delete_respects_utf8() {
        assert_eq!(crate::composer::editor::delete_word_before("héllo wörld", "héllo wörld".len()), "héllo ".len());
        assert_eq!(crate::composer::editor::delete_word_before("one  ", 5), 0);
    }
}
