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

/// While a command runs between prompts the terminal is in its normal
/// mode, so keys typed ahead would be echoed into the transcript as raw
/// text (`^[todo`). This keeps them unseen; they stay buffered and reach
/// the composer when it opens. Restores the terminal on drop.
pub struct QuietTypeahead(Option<libc::termios>);

pub fn quiet_typeahead() -> QuietTypeahead {
    if !std::io::stdin().is_terminal() {
        return QuietTypeahead(None);
    }
    let mut original: libc::termios = unsafe { std::mem::zeroed() };
    if unsafe { libc::tcgetattr(libc::STDIN_FILENO, &mut original) } != 0 || original.c_lflag & libc::ECHO == 0 {
        return QuietTypeahead(None);
    }
    let mut quiet = original;
    quiet.c_lflag &= !(libc::ECHO | libc::ECHONL);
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
            echo.c_lflag |= libc::ECHO;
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
    if std::io::stdout().is_terminal() {
        let mut seq = String::new();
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
    /// Alt+D: cut the word after the cursor.
    DeleteWordRight,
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
    let key = decode_key(first, next);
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
                    skip_string_sequence(next);
                    Key::Unknown
                }
                b'\r' | b'\n' => Key::AltEnter,
                b'b' => Key::WordLeft,
                b'f' => Key::WordRight,
                b'd' => Key::DeleteWordRight,
                0x1b => Key::Esc,
                0x7f | 0x08 => Key::Ctrl('w'),
                // Alt + a multi-byte character: consume the whole character.
                b if b >= 0xc0 => {
                    let _ = decode_key(b, next);
                    Key::Unknown
                }
                _ => Key::Unknown,
            }
        }
        b'\r' | b'\n' => Key::Enter,
        b'\t' => Key::Tab,
        0x7f | 0x08 => Key::Backspace,
        0x00 => Key::Unknown,
        0x01..=0x1a => Key::Ctrl((b'a' + first - 1) as char),
        // Ctrl+]: hands a Terminal session back to the agent.
        0x1d => Key::Ctrl(']'),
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

/// Consume an OSC/DCS-style string through its terminator (BEL or `ESC \\`).
fn skip_string_sequence(next: &mut dyn FnMut(i32) -> Option<u8>) {
    let mut prev = 0u8;
    for _ in 0..4096 {
        match next(SEQ_GAP_MS) {
            None | Some(0x07) => return,
            Some(b'\\') if prev == 0x1b => return,
            Some(byte) => prev = byte,
        }
    }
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
    strip_terminal_sequences(&text)
}

/// Remove what a terminal would interpret rather than show: escape
/// sequences (CSI, OSC and other string sequences, two-byte escapes), C0
/// and C1 control characters and DEL. Newlines and tabs stay.
pub fn strip_terminal_sequences(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\x1b' => match chars.next() {
                Some('[') => {
                    // Parameters and intermediates, then one final byte.
                    while let Some(&c) = chars.peek() {
                        chars.next();
                        if ('\u{40}'..='\u{7e}').contains(&c) || !('\u{20}'..='\u{3f}').contains(&c) {
                            break;
                        }
                    }
                }
                Some(']' | 'P' | '_' | '^' | 'X') => {
                    let mut prev = ' ';
                    for c in chars.by_ref() {
                        if c == '\x07' || (prev == '\x1b' && c == '\\') {
                            break;
                        }
                        prev = c;
                    }
                }
                Some('(' | ')' | '*' | '+' | '#' | '%') => {
                    chars.next();
                }
                _ => {}
            },
            '\u{9b}' => {
                while let Some(c) = chars.next() {
                    if ('\u{40}'..='\u{7e}').contains(&c) {
                        break;
                    }
                }
            }
            '\n' | '\t' => out.push(ch),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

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
    /// The live composer's draft, edited with the same [`LineEditor`] as
    /// dialog inputs.
    steer_buffer: Mutex<LineEditor>,
    /// The command menu under the draft (`/` lists commands).
    menu: Mutex<crate::interactive::complete::MenuNav>,
    /// The dictation into the draft, while one runs.
    voice: Mutex<Option<crate::dictate::Dictation>>,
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
        if self.steer_enabled.load(Ordering::SeqCst) && (self.voice_key(&key) || self.panel_key(&key) || self.menu_key(&key)) {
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
            // Ctrl+Z stops Meccha until `fg`, the turn included.
            Key::Ctrl('z') => {
                suspend();
            }
            // Ctrl+L clears the screen; the live region is redrawn at the top.
            Key::Ctrl('l') => clear_screen_live(),
            // Ctrl+G opens the oldest thing that needs the user.
            Key::Ctrl('g') => crate::interactive::supervise_attend_live(crate::panel::color()),
            _ if !self.steer_enabled.load(Ordering::SeqCst) => {}
            Key::Enter => {
                let message = {
                    let mut buffer = self.steer_buffer.lock().unwrap();
                    buffer.take().trim().to_string()
                };
                // `/voice` is for now, not for after the turn.
                if message == "/voice" && crate::dictate::settings().on {
                    crate::dictate::begin(&mut self.voice.lock().unwrap(), &self.steer_buffer.lock().unwrap(), false);
                    return;
                }
                // Queued text keeps its paste chips (they read better in the
                // queue); they expand when the message reaches the model.
                if crate::mission::quick_request(&message).is_some() {
                    // `/quick …` (`/btw …`): a side request, delivered now.
                    self.steers.lock().unwrap().push_back(message);
                    self.steers_notify.notify_one();
                } else if let Some(applied) = crate::mission::live_command(&message) {
                    // `/mission pause|resume|stop|tighten` and `/answer`
                    // reach the running mission at once.
                    // Incomplete ones run after the turn, which prints how
                    // to use them.
                    if applied.is_err() {
                        QUEUED_COMMANDS.lock().unwrap().push(message);
                    }
                } else if message.starts_with('/') {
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
            // Pastes and chip-aware Backspace, as in every composer.
            key @ (Key::Paste(_) | Key::Backspace) => {
                let cwd = std::env::current_dir().unwrap_or_default();
                composer_edit(&mut self.steer_buffer.lock().unwrap(), &key, &cwd);
            }
            // ↑ moves up a line in a multi-line draft; on an empty composer
            // it takes the newest queued message (or queued command) back
            // for editing.
            Key::Up => {
                let mut buffer = self.steer_buffer.lock().unwrap();
                if buffer.move_line(true) {
                } else if buffer.text.is_empty() {
                    if let Some(last) = self.steers.lock().unwrap().pop_back() {
                        buffer.set(last);
                    } else if let Some(last) = QUEUED_COMMANDS.lock().unwrap().pop() {
                        buffer.set(last);
                    }
                }
            }
            Key::Tab => self.steer_buffer.lock().unwrap().next_doubt(),
            key => {
                let _ = self.steer_buffer.lock().unwrap().apply(&key);
            }
        }
    }
}

impl SessionState {
    /// Keys while a dictation runs, and the one that starts it. Returns
    /// true when the key was used.
    fn voice_key(&self, key: &Key) -> bool {
        let fed = {
            let mut voice = self.voice.lock().unwrap();
            crate::dictate::feed(&mut voice, key, &mut self.steer_buffer.lock().unwrap())
        };
        match fed {
            crate::dictate::Fed::Pass => return false,
            crate::dictate::Fed::Used => {
                if self.voice.lock().unwrap().is_some() {
                    crate::panel::unfocus();
                }
            }
            crate::dictate::Fed::Ended(ended) => self.voice_ended(ended),
        }
        true
    }

    /// Move the dictation on (called by the reader thread between keys).
    fn voice_tick(&self) {
        let ended = {
            let mut voice = self.voice.lock().unwrap();
            if voice.is_none() {
                return;
            }
            crate::dictate::tick(&mut voice, &mut self.steer_buffer.lock().unwrap())
        };
        if let Some(ended) = ended {
            self.voice_ended(ended);
        }
    }

    /// The words are in the draft: now the keys that waited for them.
    fn voice_ended(&self, ended: crate::dictate::Ended) {
        let text = || self.steer_buffer.lock().unwrap().text.clone();
        let before = text();
        for key in ended.keys {
            self.handle_key(KeyInput::Key(key));
        }
        crate::dictate::note_follows(&before, &text());
        if ended.send {
            self.handle_key(KeyInput::Key(Key::Enter));
        }
    }

    /// Apply an editing key to the draft as the composer does (chip-aware
    /// Backspace, then the line editor's keys).
    fn edit_draft(&self, key: &Key) {
        if !self.steer_enabled.load(Ordering::SeqCst) {
            return;
        }
        let mut buffer = self.steer_buffer.lock().unwrap();
        let cwd = std::env::current_dir().unwrap_or_default();
        if !composer_edit(&mut buffer, key, &cwd) {
            let _ = buffer.apply(key);
        }
    }

    /// Keys for the command menu under the draft, as in the idle composer:
    /// ↑/↓ select, Tab completes, Esc closes the menu (not the turn), and
    /// Enter completes or picks the command (then sends it as usual). An
    /// unknown `/command` stays in the composer, and Tab takes the
    /// suggested one. Returns true when the key was used.
    fn menu_key(&self, key: &Key) -> bool {
        use crate::interactive::complete::{apply_completion, menu_enter, turn_menu, turn_unknown_command};
        if !matches!(key, Key::Up | Key::Down | Key::Tab | Key::Enter | Key::Esc) {
            return false;
        }
        let mut buffer = self.steer_buffer.lock().unwrap();
        let mut nav = self.menu.lock().unwrap();
        let Some((menu, selected)) = turn_menu(&buffer.text, &mut nav) else {
            return match (key, turn_unknown_command(&buffer.text)) {
                (Key::Tab, Some(Some(guess))) => {
                    buffer.set(format!("{guess} "));
                    true
                }
                (Key::Enter, Some(_)) => true,
                _ => false,
            };
        };
        let completed = apply_completion(&buffer.text, buffer.cursor, &menu, selected).0;
        match key {
            Key::Up | Key::Down => nav.step(&menu, *key == Key::Up),
            Key::Esc => nav.dismiss(&menu),
            Key::Enter => match menu_enter(&buffer.text, &menu, selected) {
                // The usual Enter sends the line.
                Some(text) => {
                    buffer.set(text);
                    return false;
                }
                None => buffer.set(completed),
            },
            _ => buffer.set(completed),
        }
        true
    }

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

/// Run `/command` after the turn ends (a held approval from the panel).
pub fn queue_command(command: &str) {
    QUEUED_COMMANDS.lock().unwrap().push(command.to_string());
}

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
                menu: Mutex::new(Default::default()),
                voice: Mutex::new(None),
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

pub(crate) fn write_stdout_raw(seq: &str) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(seq.as_bytes());
    let _ = out.flush();
}

// ── Suspend (Ctrl+Z) and clear (Ctrl+L) ─────────────────────────────────────

/// Set while Meccha is stopped by Ctrl+Z: output is deferred, nothing draws.
static SUSPENDED: AtomicBool = AtomicBool::new(false);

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
/// `fg`, then take it back. Callers redraw what they own afterwards. Does
/// nothing (returns false) when no shell could resume Meccha.
pub fn suspend() -> bool {
    if !can_suspend() || SUSPENDED.swap(true, Ordering::SeqCst) {
        return false;
    }
    crate::panel::unfocus();
    let mut focus_was_on = false;
    {
        let mut out = std::io::stdout().lock();
        let mut live = LIVE.lock().unwrap();
        let mut buf = String::new();
        if !live.drawn.is_empty() {
            buf.push_str(&to_region_top(&live, screen_width()));
            buf.push_str(CLEAR_BELOW);
            live.drawn.clear();
        } else if !AT_LINE_START.load(Ordering::SeqCst) {
            buf.push_str("\r\n");
        }
        buf.push_str("\x1b[0m");
        buf.push_str(crate::dictate::keys_off_sequence());
        buf.push_str(crate::panel::mouse_off_sequence());
        if crate::presence::reporting() {
            focus_was_on = true;
            buf.push_str(crate::presence::off_sequence());
        }
        buf.push_str(&crate::term_status::restore_sequence());
        if PASTE_ON.load(Ordering::SeqCst) {
            buf.push_str("\x1b[?2004l");
        }
        buf.push_str("\x1b[?25h");
        buf.push_str(&crate::theme::paint_hex(crate::theme::MUTED, "Meccha is suspended · run fg to bring it back", true));
        buf.push_str("\x1b[0m\r\n");
        CURSOR_HIDDEN.store(false, Ordering::SeqCst);
        let _ = out.write_all(buf.as_bytes());
        let _ = out.flush();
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
    unsafe {
        if let Some(cooked) = cooked {
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &cooked);
        }
        stop_group();
        // Running again (`fg`).
        if have_current {
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &current);
        }
    }
    if PASTE_ON.load(Ordering::SeqCst) {
        write_stdout_raw("\x1b[?2004h");
    }
    if focus_was_on {
        crate::presence::enable_reporting();
    }
    AT_LINE_START.store(true, Ordering::SeqCst);
    SUSPENDED.store(false, Ordering::SeqCst);
    flush_deferred_output();
    true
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

/// Ctrl+L during a turn: clear the screen (scrollback keeps everything) and
/// redraw the live region at the top, as the idle composer does.
fn clear_screen_live() {
    if dialog_active() || !std::io::stdout().is_terminal() {
        return;
    }
    {
        let mut live = LIVE.lock().unwrap();
        if !live.drawn.is_empty() {
            let mut buf = to_region_top(&live, screen_width());
            buf.push_str(CLEAR_BELOW);
            write_stdout_raw(&buf);
            live.drawn.clear();
        }
    }
    crate::theme::clear_screen(true);
    AT_LINE_START.store(true, Ordering::SeqCst);
    draw_bottom_line();
}

// ── Pastes ──────────────────────────────────────────────────────────────────

/// Texts behind `[Pasted text #N …]` chips, for the whole session, shared by
/// the idle composer and the one live during a turn (a chip typed in one
/// can be sent from the other). `#1` is index 0.
static PASTES: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Pastes over 8 lines or 800 characters collapse to a chip.
pub fn is_large_paste(text: &str) -> bool {
    text.lines().count() > 8 || text.chars().count() > 800
}

/// `[Pasted text #1 +150 lines]`.
pub fn paste_chip(id: usize, text: &str) -> String {
    let lines = text.trim_end_matches('\n').lines().count();
    if lines <= 1 {
        format!("[Pasted text #{id}]")
    } else {
        format!("[Pasted text #{id} +{lines} lines]")
    }
}

/// Keep `text` behind a new chip and return the chip.
pub fn store_paste(text: String) -> String {
    let mut pastes = PASTES.lock().unwrap_or_else(|p| p.into_inner());
    pastes.push(text);
    paste_chip(pastes.len(), &pastes[pastes.len() - 1])
}

/// Replace paste chips with the text they stand for.
pub fn expand_pastes(line: &str) -> String {
    let pastes = PASTES.lock().unwrap_or_else(|p| p.into_inner());
    let mut out = line.to_string();
    for (index, text) in pastes.iter().enumerate().rev() {
        let chip = paste_chip(index + 1, text);
        if out.contains(&chip) {
            out = out.replace(&chip, text.trim_end_matches('\n'));
        }
    }
    out
}

/// Byte length of a paste chip that ends exactly at `pos`, for deleting it
/// with one Backspace (chips are ASCII, so bytes and chars agree).
pub fn chip_before(line: &str, pos: usize) -> Option<usize> {
    let before = line.get(..pos)?;
    if !before.ends_with(']') {
        return None;
    }
    let pastes = PASTES.lock().unwrap_or_else(|p| p.into_inner());
    pastes
        .iter()
        .enumerate()
        .map(|(index, text)| paste_chip(index + 1, text))
        .find(|chip| before.ends_with(chip.as_str()))
        .map(|chip| chip.len())
}

/// What a bracketed paste puts in a composer: dragged-in files become
/// mentions, a large paste becomes a chip, anything else is inserted as is
/// (minus terminal sequences and the newline a copied line drags along).
pub fn paste_insert(text: &str, cwd: &std::path::Path) -> String {
    let text = strip_terminal_sequences(&text.replace("\r\n", "\n").replace('\r', "\n"));
    if let Some(mentions) = dropped_paths(&text, cwd) {
        return mentions;
    }
    if is_large_paste(&text) {
        return store_paste(text);
    }
    text.strip_suffix('\n').unwrap_or(&text).to_string()
}

/// The editing every composer shares beyond plain keys (the mid-turn one
/// and a subagent's session view; the idle one does the same through its
/// line editor): a large paste becomes a `[Pasted text #N +M lines]` chip,
/// a dragged-in file becomes an @-mention, and one Backspace removes a whole
/// chip. Returns false for any other key.
pub(crate) fn composer_edit(editor: &mut LineEditor, key: &Key, cwd: &std::path::Path) -> bool {
    if editor.replace_picked(key) {
        return true;
    }
    match key {
        Key::Paste(text) => {
            let insert = paste_insert(text, cwd);
            editor.insert_text(&insert);
            true
        }
        Key::Backspace => {
            let cursor = editor.cursor;
            match chip_before(&editor.text, cursor) {
                Some(len) => {
                    editor.text.replace_range(cursor - len..cursor, "");
                    editor.cursor = cursor - len;
                }
                None => {
                    let _ = editor.apply(&Key::Backspace);
                }
            }
            true
        }
        _ => false,
    }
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

/// Text buffer with a cursor (byte index) that renders terminal echo for each
/// edit, measuring in display columns so wide characters erase correctly.
///
/// One implementation serves every raw-mode text field: dialog inputs
/// (single line) and the composer that stays live while a turn runs
/// (`multiline`: pastes keep their newlines, Home/End/Ctrl+U/Ctrl+K act on
/// the cursor's line, ↑/↓ move between lines).
///
/// The keys are the readline ones the idle composer has: Ctrl+A/E, Ctrl+B/F,
/// Alt+B/F, Ctrl+D (delete forward), Ctrl+W/U/K cut and Ctrl+Y pastes the
/// last cut back.
#[derive(Default)]
pub(crate) struct LineEditor {
    pub(crate) text: String,
    pub(crate) cursor: usize,
    pub(crate) multiline: bool,
    /// The last text cut with Ctrl+W/U/K, for Ctrl+Y.
    killed: String,
    /// Spoken words the engine was unsure of.
    pub(crate) doubts: crate::dictate::words::Doubts,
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

    /// Text for Ctrl+Y that was never in the draft (a cancelled dictation).
    pub(crate) fn keep_cut(&mut self, text: String) {
        self.killed = text;
    }

    /// Tab: go to the next word marked as doubtful, which typing replaces.
    pub(crate) fn next_doubt(&mut self) {
        if let Some(cursor) = self.doubts.pick_next(&self.text, self.cursor) {
            self.cursor = cursor;
        }
    }

    /// A key while a doubtful word is picked: text replaces the word,
    /// Backspace removes it (true: the key is used up), anything else
    /// leaves it as it is.
    pub(crate) fn replace_picked(&mut self, key: &Key) -> bool {
        self.doubts.follow(&self.text);
        let Some(range) = self.doubts.picked() else { return false };
        self.doubts.unpick();
        let removes = matches!(key, Key::Backspace | Key::Delete);
        if self.cursor != range.end || !(removes || matches!(key, Key::Char(_) | Key::Paste(_))) {
            return false;
        }
        self.cursor = range.start;
        self.cut(range);
        removes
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

    /// Move the cursor to the previous (`up`) or next line of a multi-line
    /// draft, keeping its column where the line is long enough. False on
    /// the first (last) line, so the caller can give ↑/↓ their other use.
    pub(crate) fn move_line(&mut self, up: bool) -> bool {
        if !self.multiline {
            return false;
        }
        let start = self.line_start();
        let column = crate::theme::str_width(&self.text[start..self.cursor]);
        let (from, to) = if up {
            if start == 0 {
                return false;
            }
            let end = start - 1;
            (self.text[..end].rfind('\n').map(|i| i + 1).unwrap_or(0), end)
        } else {
            let end = self.line_end();
            if end == self.text.len() {
                return false;
            }
            let from = end + 1;
            (from, self.text[from..].find('\n').map(|i| from + i).unwrap_or(self.text.len()))
        };
        let mut at = from;
        let mut width = 0;
        for (index, ch) in self.text[from..to].char_indices() {
            let w = crate::theme::str_width(ch.encode_utf8(&mut [0; 4]));
            if width + w > column {
                break;
            }
            width += w;
            at = from + index + ch.len_utf8();
        }
        self.cursor = at;
        true
    }

    /// Cut `range` (Ctrl+W/U/K), remembering it for Ctrl+Y.
    fn cut(&mut self, range: std::ops::Range<usize>) {
        if !range.is_empty() {
            self.killed = self.text[range.clone()].to_string();
        }
        self.text.replace_range(range, "");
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
        // (Its echo is only right without a picked word; fields that can
        // pick one draw their own rows.)
        if self.replace_picked(key) {
            return String::new();
        }
        match key {
            Key::Char(ch) => self.insert(&ch.to_string()),
            Key::Paste(text) if self.multiline => self.insert(&strip_terminal_sequences(text)),
            Key::Paste(text) => {
                let flat: String = strip_terminal_sequences(text)
                    .chars()
                    .map(|c| if c == '\n' || c == '\t' { ' ' } else { c })
                    .collect();
                self.insert(&flat)
            }
            Key::Ctrl('y') => {
                let killed = if self.killed.is_empty() { crate::dictate::cut_words(&self.text[..self.cursor], &self.text[self.cursor..]).unwrap_or_default() } else { self.killed.clone() };
                self.insert(&killed)
            }
            Key::Up if self.move_line(true) => String::new(),
            Key::Down if self.move_line(false) => String::new(),
            Key::Backspace | Key::Ctrl('h') => {
                let Some(prev) = self.prev_boundary() else {
                    return String::new();
                };
                let removed = crate::theme::str_width(&self.text[prev..self.cursor]);
                self.text.replace_range(prev..self.cursor, "");
                self.cursor = prev;
                self.redraw_tail(prev, removed, removed)
            }
            Key::Delete | Key::Ctrl('d') => {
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
                self.cut(start..self.cursor);
                self.cursor = start;
                self.redraw_tail(start, removed, removed)
            }
            Key::Ctrl('k') => {
                let end = self.line_end();
                let removed = crate::theme::str_width(&self.text[self.cursor..end]);
                self.cut(self.cursor..end);
                self.redraw_tail(self.cursor, 0, removed)
            }
            Key::DeleteWordRight => {
                let end = word_end_after(&self.text, self.cursor);
                let removed = crate::theme::str_width(&self.text[self.cursor..end]);
                self.cut(self.cursor..end);
                self.redraw_tail(self.cursor, 0, removed)
            }
            Key::Ctrl('w') => {
                let cut = delete_word_before(&self.text, self.cursor);
                let removed = crate::theme::str_width(&self.text[cut..self.cursor]);
                self.cut(cut..self.cursor);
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
    /// Which of them the terminal wraps instead, as it wraps the text of
    /// the idle prompt (see [`set_wrapped_region`]).
    wrapped: std::ops::Range<usize>,
    /// Show the terminal cursor at the end of the last row (steering composer).
    show_cursor: bool,
    /// Visible widths of the rows currently on screen; empty when not drawn.
    drawn: Vec<usize>,
    /// The rows `drawn` measures, as written (canvas colors applied), and
    /// the terminal width then: a redraw rewrites only the rows that changed.
    painted: Vec<String>,
    painted_width: usize,
}

static LIVE: Mutex<LiveRegion> = Mutex::new(LiveRegion {
    lines: Vec::new(),
    wrapped: 0..0,
    show_cursor: false,
    drawn: Vec::new(),
    painted: Vec::new(),
    painted_width: 0,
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
    DIALOG_ACTIVE.load(Ordering::SeqCst) || VIEWER_ACTIVE.load(Ordering::SeqCst) || SUSPENDED.load(Ordering::SeqCst)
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
    if !can_draw() {
        return false;
    }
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

/// One line of the region, laid out: what to write, its visible width and
/// how many screen rows it takes.
struct RegionRow {
    text: String,
    width: usize,
    height: usize,
}

impl RegionRow {
    /// The bytes that draw it from the start of its first row, leaving the
    /// cursor in its last one.
    ///
    /// Whole rows are erased before drawing. Some terminals (tmux among
    /// them) remember the widest text a row ever held when `\x1b[K` runs
    /// mid-row, and reflow the row by that width after a resize; a row
    /// erased from column 0 reflows by its visible text only.
    fn draw(&self) -> String {
        if self.height == 1 {
            return format!("\x1b[2K{}", self.painted());
        }
        let mut out = crate::theme::paint_prompt_canvas("\x1b[2K".to_string(), true);
        for _ in 1..self.height {
            out.push_str("\r\n\x1b[2K");
        }
        out.push_str(&format!("\r\x1b[{}A", self.height - 1));
        out.push_str(&self.painted());
        out
    }

    fn painted(&self) -> String {
        if self.height == 1 {
            crate::theme::paint_canvas(&self.text, true)
        } else {
            // Nothing may follow the text here: it can end at the edge,
            // where erasing to the end of the line takes its last cell.
            crate::theme::paint_prompt_canvas(self.text.clone(), true)
        }
    }
}

/// Clip and lay out the region's rows for the current terminal size. Rows
/// stop one column short of the edge, so they are never clipped with `…`,
/// never left in the pending-wrap state, and never joined with the next row
/// when the terminal reflows after a resize.
fn region_rows(live: &LiveRegion, width: usize) -> Vec<RegionRow> {
    let max_rows = terminal_height().saturating_sub(2).max(1);
    let skip = live.lines.len().saturating_sub(max_rows);
    live.lines
        .iter()
        .enumerate()
        .skip(skip)
        .map(|(index, line)| {
            if live.wrapped.contains(&index) && crate::theme::visible_width(line) >= width {
                let height = crate::interactive::complete::layout_rows(line, width);
                // A wide character that does not fit leaves its cell empty:
                // count those too, so the width says how many rows it takes.
                let text_width = crate::theme::visible_width(line).max((height - 1) * width + 1);
                return RegionRow { text: line.clone(), width: text_width, height };
            }
            let text = crate::theme::truncate_visible(line, width.saturating_sub(1).max(1));
            RegionRow { width: crate::theme::visible_width(&text), text, height: 1 }
        })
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
    live.painted.clear();
    for (index, row) in rows.iter().enumerate() {
        buf.push_str(&row.draw());
        if index + 1 < rows.len() {
            buf.push_str("\r\n");
        }
        live.drawn.push(row.width);
        live.painted.push(row.painted());
    }
    buf.push_str("\x1b[J");
    if live.show_cursor && CURSOR_HIDDEN.swap(false, Ordering::SeqCst) {
        buf.push_str("\x1b[?25h");
    }
    live.painted_width = width;
}

/// Redraw the region where it stands, rewriting only the rows that differ
/// from the ones on screen (while a reply streams, the text being written
/// and the status line change on every frame; the composer and the agent
/// panel rarely do). The last row is always rewritten, so the cursor rests
/// at its end as after a full paint. False, with nothing written, when the
/// region must be painted in full: nothing is on screen, the width changed
/// since, or a wrapped line takes more or fewer rows than it did.
fn repaint_changed(live: &mut LiveRegion, width: usize, buf: &mut String) -> bool {
    let height_of = |drawn: usize| drawn.div_ceil(width.max(1)).max(1);
    if live.drawn.is_empty() || live.painted.len() != live.drawn.len() || live.painted_width != width {
        return false;
    }
    let rows = region_rows(live, width);
    if rows.is_empty() {
        return false;
    }
    let on_screen = drawn_rows(&live.drawn, width);
    let plain = on_screen == live.drawn.len() && rows.iter().all(|row| row.height == 1);
    if !plain && (rows.len() != live.drawn.len() || rows.iter().zip(&live.drawn).any(|(row, drawn)| row.height != height_of(*drawn))) {
        return false;
    }
    let painted: Vec<String> = rows.iter().map(RegionRow::painted).collect();
    if !CURSOR_HIDDEN.swap(true, Ordering::SeqCst) {
        buf.push_str("\x1b[?25l");
    }
    // The cursor is at the end of the last row on screen.
    let mut at = on_screen - 1;
    let mut top = 0;
    for (index, row) in rows.iter().enumerate() {
        let first = top;
        top += row.height;
        if index + 1 < rows.len() && live.painted.get(index) == Some(&painted[index]) {
            continue;
        }
        if first < at {
            buf.push_str(&format!("\r\x1b[{}A", at - first));
        } else if first > at {
            // Down over rows already on screen, then onto new ones.
            let over = if at < on_screen - 1 { (on_screen - 1).min(first) - at } else { 0 };
            if over > 0 {
                buf.push_str(&format!("\x1b[{over}B"));
            }
            for _ in at + over..first {
                buf.push_str("\r\n");
            }
        }
        buf.push('\r');
        buf.push_str(&row.draw());
        at = top - 1;
    }
    buf.push_str("\x1b[J");
    if live.show_cursor && CURSOR_HIDDEN.swap(false, Ordering::SeqCst) {
        buf.push_str("\x1b[?25h");
    }
    live.drawn = rows.iter().map(|row| row.width).collect();
    live.painted = painted;
    live.painted_width = width;
    true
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
    let rendered = crate::theme::paint_canvas(text, true);
    let mut out = std::io::stdout().lock();
    let mut live = LIVE.lock().unwrap();
    // Checked again under the locks: a dialog or Ctrl+Z may have taken the
    // screen while this thread waited for them.
    if dialog_active() {
        DEFERRED.lock().unwrap().push_str(text);
        return;
    }
    SCROLLBACK_SEQ.fetch_add(1, Ordering::SeqCst);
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
    if live.lines == lines && live.show_cursor == show_cursor && live.wrapped.is_empty() {
        return false;
    }
    live.lines = lines;
    live.wrapped = 0..0;
    live.show_cursor = show_cursor;
    true
}

/// A live region whose lines in `wrapped` may be wider than the terminal,
/// which wraps them at its edge. The idle prompt's line editor lays text out
/// that way, so the same text in the live region and in the prompt stands in
/// the same cells. The region must fit the screen.
pub(crate) fn set_wrapped_region(lines: Vec<String>, wrapped: std::ops::Range<usize>) {
    {
        let mut live = LIVE.lock().unwrap();
        // Nothing changed (someone pauses to think): nothing to send.
        if live.lines == lines && live.wrapped == wrapped && !live.drawn.is_empty() && live.painted_width == screen_width() {
            return;
        }
        live.lines = lines;
        live.wrapped = wrapped;
        live.show_cursor = false;
    }
    draw_bottom_line();
}

/// Leave the region's last frame on screen until the next output takes its
/// place, so nothing goes blank in between.
pub(crate) fn release_live_region() {
    let mut live = LIVE.lock().unwrap();
    live.lines.clear();
    live.wrapped = 0..0;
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
    if (live.lines.is_empty() && live.drawn.is_empty()) || !can_draw() {
        return;
    }
    let width = screen_width();
    let mut buf = String::from(SYNC_BEGIN);
    if !repaint_changed(&mut live, width, &mut buf) {
        if !live.drawn.is_empty() {
            buf.push_str(&to_region_top(&live, width));
        } else {
            buf.push('\r');
        }
        paint_region(&mut live, width, &mut buf);
    }
    buf.push_str(SYNC_END);
    let _ = out.write_all(buf.as_bytes());
    let _ = out.flush();
}

#[cfg(test)]
mod repaint_tests {
    use super::*;

    /// Just enough of a terminal for the live region's output: printable
    /// text wrapped at [`WIDTH`], CR/LF (scrolling at the bottom), cursor
    /// up/down, erase row and erase below; other sequences are ignored.
    struct Term {
        rows: Vec<Vec<char>>,
        at: (usize, usize),
    }

    const WIDTH: usize = 40;

    impl Term {
        fn new(height: usize) -> Self {
            Self { rows: vec![Vec::new(); height], at: (0, 0) }
        }

        fn feed(&mut self, text: &str) {
            let mut chars = text.chars().peekable();
            while let Some(ch) = chars.next() {
                match ch {
                    '\r' => self.at.1 = 0,
                    '\n' => {
                        if self.at.0 + 1 == self.rows.len() {
                            self.rows.remove(0);
                            self.rows.push(Vec::new());
                        } else {
                            self.at.0 += 1;
                        }
                    }
                    '\x1b' => {
                        if chars.next() != Some('[') {
                            continue;
                        }
                        let mut params = String::new();
                        let mut last = ' ';
                        for next in chars.by_ref() {
                            if next.is_ascii_alphabetic() {
                                last = next;
                                break;
                            }
                            params.push(next);
                        }
                        let n = params.parse::<usize>().unwrap_or(1).max(1);
                        match (last, params.as_str()) {
                            ('A', _) => self.at.0 = self.at.0.saturating_sub(n),
                            ('B', _) => self.at.0 = (self.at.0 + n).min(self.rows.len() - 1),
                            ('K', "2") => self.rows[self.at.0].clear(),
                            ('J', "") => {
                                self.rows[self.at.0].truncate(self.at.1);
                                for row in &mut self.rows[self.at.0 + 1..] {
                                    row.clear();
                                }
                            }
                            _ => {}
                        }
                    }
                    ch => {
                        if self.at.1 == WIDTH {
                            self.at.1 = 0;
                            if self.at.0 + 1 == self.rows.len() {
                                self.rows.remove(0);
                                self.rows.push(Vec::new());
                            } else {
                                self.at.0 += 1;
                            }
                        }
                        let row = &mut self.rows[self.at.0];
                        if row.len() <= self.at.1 {
                            row.resize(self.at.1 + 1, ' ');
                        }
                        row[self.at.1] = ch;
                        self.at.1 += 1;
                    }
                }
            }
        }

        fn text(&self) -> Vec<String> {
            self.rows.iter().map(|r| r.iter().collect::<String>().trim_end().to_string()).collect()
        }
    }

    fn region(lines: &[&str]) -> LiveRegion {
        LiveRegion {
            lines: lines.iter().map(|l| l.to_string()).collect(),
            wrapped: 0..0,
            show_cursor: false,
            drawn: Vec::new(),
            painted: Vec::new(),
            painted_width: 0,
        }
    }

    fn rows(lines: &[&str]) -> Vec<String> {
        lines.iter().map(|l| l.to_string()).collect()
    }

    /// Paint `before` in full, then `after` by changed rows only: the screen
    /// must read exactly as a full paint of `after` does, cursor included.
    fn check(before: &[&str], after: &[&str]) -> String {
        check_wrapped(before, after, 0..0)
    }

    fn check_wrapped(before: &[&str], after: &[&str], wrapped: std::ops::Range<usize>) -> String {
        let width = WIDTH;
        let mut term = Term::new(12);
        term.feed("scrollback\r\n");
        let mut full = Term::new(12);
        full.feed("scrollback\r\n");
        let mut live = region(before);
        live.wrapped = wrapped.clone();
        let mut buf = String::new();
        paint_region(&mut live, width, &mut buf);
        term.feed(&buf);
        live.lines = rows(after);
        let mut diff = String::new();
        assert!(repaint_changed(&mut live, width, &mut diff));
        term.feed(&diff);
        let mut fresh = region(after);
        fresh.wrapped = wrapped;
        let mut buf = String::new();
        paint_region(&mut fresh, width, &mut buf);
        full.feed(&buf);
        assert_eq!(term.text(), full.text(), "after {diff:?}");
        assert_eq!(term.at, full.at, "the cursor rests at the end of the last row");
        assert_eq!(live.drawn, fresh.drawn);
        diff
    }

    #[test]
    fn only_changed_rows_are_rewritten() {
        let diff = check(
            &["streamed text", "", "✻ Working… (1s)", "────", "❯ draft", "────", "  footer"],
            &["streamed text and more", "", "✻ Working… (2s)", "────", "❯ draft", "────", "  footer"],
        );
        assert!(diff.contains("and more") && diff.contains("(2s)"));
        assert!(!diff.contains("❯ draft"), "an unchanged row is not written again: {diff:?}");
    }

    #[test]
    fn rows_added_and_removed_land_where_a_full_paint_puts_them() {
        check(&["a", "b"], &["a", "b changed", "c", "d"]);
        check(&["a", "b", "c", "d", "e"], &["a", "x"]);
        check(&["a", "b", "c"], &["a", "b", "c"]);
        check(&["one"], &["two", "three"]);
    }

    #[test]
    fn a_line_the_terminal_wraps_keeps_every_row_in_place() {
        let long = |n: usize| "abcdefghij".repeat(12)[..n].to_string();
        for n in [39, 40, 41, 79, 80, 81] {
            // As a full paint, on a clean screen and over an older frame.
            let mut live = region(&["", "rule", &long(n), "rule", "status"]);
            live.wrapped = 2..3;
            let mut term = Term::new(12);
            for _ in 0..2 {
                let mut buf = to_region_top(&live, WIDTH);
                paint_region(&mut live, WIDTH, &mut buf);
                term.feed(&buf);
            }
            let text = term.text();
            let rows = n.div_ceil(WIDTH);
            assert_eq!(text[2..2 + rows].concat(), long(n));
            assert_eq!(&text[2 + rows..4 + rows], ["rule", "status"], "{n}");
            assert_eq!(term.at, (3 + rows, 6));
        }
        // Rows below a wrapped line change alone; the line itself is left.
        let diff = check_wrapped(&["", &long(90), "rule", "one"], &["", &long(90), "rule", "two"], 1..2);
        assert!(!diff.contains("abc"), "{diff:?}");
        check_wrapped(&["", &long(85), "rule", "one"], &["", &long(90), "rule", "one"], 1..2);
        check_wrapped(&["", &long(120), "x", "one"], &["a", &long(81), "rule", "two"], 1..2);
        // More rows than before: a full paint.
        let mut live = region(&["", &long(40), "one"]);
        live.wrapped = 1..2;
        paint_region(&mut live, WIDTH, &mut String::new());
        live.lines[1] = long(41);
        assert!(!repaint_changed(&mut live, WIDTH, &mut String::new()));
    }

    #[test]
    fn a_new_width_or_nothing_on_screen_paints_in_full() {
        let mut live = region(&["a", "b"]);
        let mut buf = String::new();
        assert!(!repaint_changed(&mut live, 40, &mut buf), "nothing on screen yet");
        paint_region(&mut live, 40, &mut buf);
        assert!(!repaint_changed(&mut live, 30, &mut String::new()), "the width changed");
        live.drawn.clear();
        assert!(!repaint_changed(&mut live, 40, &mut String::new()), "the region was erased");
    }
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

    #[test]
    fn speech_goes_into_the_draft_and_the_turn_goes_on() {
        use crate::voice::script::Script;
        let session = InputSession::new(true);
        let state = &session.state;
        let settle = || {
            while state.voice.lock().unwrap().is_some() {
                state.voice_tick();
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        let speak = || {
            *state.voice.lock().unwrap() = Some(crate::dictate::Dictation::scripted(Script::saying("check the header").at_speed(30.0)));
            while state.voice.lock().unwrap().as_ref().is_some_and(|v| v.words_so_far() != "check the header") {
                state.voice_tick();
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        speak();
        // Enter finishes and sends nothing; the next one steers.
        state.handle_key(KeyInput::Key(Key::Enter));
        settle();
        assert!(!session.has_pending_steer());
        assert_eq!(state.steer_buffer.lock().unwrap().text, "check the header");
        state.handle_key(KeyInput::Key(Key::Enter));
        assert!(session.has_pending_steer());
        // Typing takes over: the words first, then the keys as pressed.
        speak();
        for key in [Key::Char(' '), Key::Char('x')] {
            state.handle_key(KeyInput::Key(key));
        }
        settle();
        assert_eq!(state.steer_buffer.lock().unwrap().text, "check the header x");
        // Esc ends the dictation, not the turn.
        speak();
        state.handle_key(KeyInput::Key(Key::Esc));
        assert!(state.voice.lock().unwrap().is_none());
        assert!(!state.interrupted.load(Ordering::SeqCst));
        assert_eq!(state.steer_buffer.lock().unwrap().text, "check the header x");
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
        let session = InputSession::new(true);
        let chars = |text: &str| text.chars().map(Key::Char).collect::<Vec<_>>();
        type_keys(&session, &chars("/re"));
        // ↓ moves the selection (not history), Tab completes it.
        type_keys(&session, &[Key::Down, Key::Tab]);
        assert_eq!(draft(&session).0, "/resume ");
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
        // Someone is still speaking: their dictation goes on in this turn.
        if let Some((voice, draft)) = steer_enabled.then(take_dictation).flatten() {
            *session.state.voice.lock().unwrap() = Some(voice);
            *session.state.steer_buffer.lock().unwrap() = draft;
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
        // Someone is still speaking: the dictation goes on, with its draft,
        // in the prompt or the next turn.
        if let Some(voice) = self.session.state.voice.lock().unwrap().take() {
            let draft = std::mem::replace(&mut *self.session.state.steer_buffer.lock().unwrap(), LineEditor::multiline());
            *SPEAKING.lock().unwrap_or_else(|p| p.into_inner()) = Some((voice, draft));
        }
        // Hand unsent text back to the composer (see `take_leftover`).
        let draft = {
            let mut buffer = self.session.state.steer_buffer.lock().unwrap();
            *LEFTOVER_DOUBTS.lock().unwrap() = std::mem::take(&mut buffer.doubts);
            buffer.take()
        };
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
    if let Some(session) = active_session() {
        session.state.edit_draft(key);
    }
}

/// A dictation that outlived its turn, and the draft it goes into.
static SPEAKING: Mutex<Option<(crate::dictate::Dictation, LineEditor)>> = Mutex::new(None);

/// Take over a dictation that outlived its turn.
pub(crate) fn take_dictation() -> Option<(crate::dictate::Dictation, LineEditor)> {
    SPEAKING.lock().unwrap_or_else(|p| p.into_inner()).take()
}

/// Messages queued and text typed during the last turn that never reached the
/// model: (queued messages, unsent draft).
static LEFTOVER: Mutex<(Vec<String>, String)> = Mutex::new((Vec::new(), String::new()));

/// Take what the last turn left unsent. Queued messages run as the next turn
/// (or return to the composer after an interrupt); the draft is restored.
pub fn take_leftover() -> (Vec<String>, String) {
    std::mem::take(&mut *LEFTOVER.lock().unwrap())
}

/// The spoken words to check in that draft.
static LEFTOVER_DOUBTS: Mutex<crate::dictate::words::Doubts> = Mutex::new(crate::dictate::words::Doubts::new());

pub(crate) fn take_leftover_doubts() -> crate::dictate::words::Doubts {
    std::mem::take(&mut *LEFTOVER_DOUBTS.lock().unwrap())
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
        out.push(expand_pastes(&message));
    }
    out
}

/// The live composer as the renderer draws it.
pub(crate) struct SteerView {
    pub shown: crate::dictate::words::Shown,
    pub queued: usize,
    /// A dictation runs.
    pub speaking: bool,
    /// Rows in place of the footer: a running dictation's, or what the last
    /// one left to say.
    pub voice: Option<Vec<String>>,
    /// The microphone is open.
    pub open: bool,
    /// Rows the draft takes at least.
    pub least_rows: usize,
}

/// Snapshot of the live composer for the renderer, `width` columns wide.
pub(crate) fn steer_snapshot(width: usize, color: bool) -> Option<SteerView> {
    let session = active_session()?;
    if !session.state.steer_enabled.load(Ordering::SeqCst) {
        return None;
    }
    if session.state.prompt_active.load(Ordering::SeqCst) {
        return None;
    }
    let queued = session.state.steers.lock().unwrap().len();
    let voice = session.state.voice.lock().unwrap();
    let editor = session.state.steer_buffer.lock().unwrap();
    let mode = turn_mode().map(|(text, hex)| crate::theme::paint_hex(hex, &text, color));
    Some(match voice.as_ref() {
        Some(voice) => {
            let shown = voice.shown(&editor);
            let rows = crate::render::draft_rows(&shown.text, shown.cursor, width);
            SteerView {
                least_rows: voice.steady_rows(rows, width),
                voice: Some(voice.rows(width, mode.as_deref(), color)),
                open: voice.open(),
                speaking: true,
                shown,
                queued,
            }
        }
        None => SteerView {
            voice: crate::dictate::status::after_rows(&editor.text, &editor.doubts, mode.as_deref(), width, color),
            shown: crate::dictate::words::Shown::of(&editor),
            open: false,
            speaking: false,
            least_rows: 0,
            queued,
        },
    })
}

/// What replaces the live composer's footer while a `/command` is being
/// typed: the command menu, or the line saying nothing matches.
pub fn steer_menu_rows(width: usize, color: bool) -> Option<Vec<String>> {
    let session = active_session()?;
    let state = &session.state;
    if !state.steer_enabled.load(Ordering::SeqCst) || state.prompt_active.load(Ordering::SeqCst) {
        return None;
    }
    use crate::interactive::complete as composer;
    let text = state.steer_buffer.lock().unwrap().text.clone();
    if let Some((menu, selected)) = composer::turn_menu(&text, &mut state.menu.lock().unwrap()) {
        return Some(composer::render_menu(&menu, selected, width, color));
    }
    let guess = composer::turn_unknown_command(&text)?;
    Some(vec![composer::no_command_row(guess.as_deref(), width, color)])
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
    use super::live_tests::{draft, type_keys};
    use super::*;

    fn decode(bytes: &[u8]) -> Key {
        let mut rest: VecDeque<u8> = bytes[1..].iter().copied().collect();
        let mut next = |_: i32| rest.pop_front();
        decode_key(bytes[0], &mut next)
    }

    #[cfg(unix)]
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
        let session = InputSession::new(true);
        let big: String = (1..=20).map(|i| format!("line {i}\n")).collect();
        type_keys(&session, &[Key::Char('x'), Key::Char(' '), Key::Paste(big.clone())]);
        let (text, cursor) = draft(&session);
        assert!(text.starts_with("x [Pasted text #") && text.ends_with(" +20 lines]"), "{text}");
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
        let session = InputSession::new(true);
        type_keys(&session, &[Key::Char('/'), Key::Char('m'), Key::Char('i'), Key::Ctrl('u')]);
        assert_eq!(draft(&session), (String::new(), 0));
        assert!(crate::interactive::complete::turn_menu("", &mut session.state.menu.lock().unwrap()).is_none());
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
        let session = InputSession::new(true);
        session.state.steer_buffer.lock().unwrap().insert_text("/mi");
        session.state.edit_draft(&Key::Ctrl('u'));
        assert_eq!(draft(&session).0, "");
        session.state.steer_buffer.lock().unwrap().insert_text("abc");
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
        let session = InputSession::new(true);
        type_keys(&session, &[Key::Paste("ab\ncd".into()), Key::Up, Key::Char('X')]);
        assert_eq!(draft(&session).0, "abX\ncd");
    }

    #[test]
    fn word_delete_respects_utf8() {
        assert_eq!(delete_word_before("héllo wörld", "héllo wörld".len()), "héllo ".len());
        assert_eq!(delete_word_before("one  ", 5), 0);
    }
}
