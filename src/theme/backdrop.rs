//! Asking the terminal what its background is (OSC 11).
//!
//! Nothing waits for the answer. The question goes out as a session starts,
//! and a thread listens while the session is being prepared, for as long as
//! no one else reads the keyboard. Keys typed meanwhile are kept for the
//! composer. An answer that comes later still is recognized by whoever reads
//! the keyboard then ([`answer`]), so it never lands in the prompt as text.
//!
//! What a terminal answered is remembered (`terminals.json` in the config
//! directory), so the first paint of the next session, and commands that
//! only print and end, have the right colors without asking.

use super::color::{parse_hex, to_hex, Rgb};
use crate::voice::env::var;
use std::collections::BTreeMap;
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const QUESTION: &str = "\x1b]11;?\x1b\\";
/// "What are you" (DA1), which every terminal answers: when that comes back
/// alone, the question will not be answered.
const LAST_WORD: &str = "\x1b[c";
/// How long the listener waits for a terminal that answers neither.
const PATIENCE: Duration = Duration::from_millis(1000);
/// The rest of an answer that has begun.
const REST: Duration = Duration::from_millis(75);

static ANSWERED: Mutex<Option<Rgb>> = Mutex::new(None);
static LISTENER: Mutex<Option<std::thread::JoinHandle<Vec<u8>>>> = Mutex::new(None);
static STOP: AtomicBool = AtomicBool::new(false);
static ORIGINAL: Mutex<Option<libc::termios>> = Mutex::new(None);
static TYPED: Mutex<Vec<u8>> = Mutex::new(Vec::new());

/// The terminal's background: its answer, or the one it gave last time.
pub fn known() -> Option<Rgb> {
    let answered = *ANSWERED.lock().unwrap_or_else(|p| p.into_inner());
    answered.or_else(remembered)
}

/// Take a reply to the question: the text of an OSC sequence without its
/// introducer and terminator. True when the colors changed.
pub fn answer(text: &str) -> bool {
    let Some(rgb) = parse_reply(text) else { return false };
    let before = known();
    *ANSWERED.lock().unwrap_or_else(|p| p.into_inner()) = Some(rgb);
    if before == Some(rgb) {
        return false;
    }
    remember(rgb);
    super::look::terminal_changed();
    true
}

/// `11;rgb:RRRR/GGGG/BBBB` (one to four digits each), `rgba:`, or `#rrggbb`.
fn parse_reply(text: &str) -> Option<Rgb> {
    let color = text.trim().strip_prefix("11;")?;
    if color.starts_with('#') {
        return parse_hex(color);
    }
    let parts = color.strip_prefix("rgba:").or_else(|| color.strip_prefix("rgb:"))?;
    let mut channels = parts.split('/').map(|digits| {
        let most = (1u32 << (4 * digits.len().clamp(1, 4))) - 1;
        let value = u32::from_str_radix(digits, 16).ok().filter(|v| *v <= most)?;
        Some(((value * 255 + most / 2) / most) as u8)
    });
    Some((channels.next()??, channels.next()??, channels.next()??))
}

/// Ask, as the session starts. Reads the keyboard until the answer is there
/// or [`finish`] is called, at the latest when what this returns is dropped.
pub fn ask() -> Listening {
    begin();
    Listening
}

/// See [`ask`].
#[must_use]
pub struct Listening;

impl Drop for Listening {
    fn drop(&mut self) {
        finish();
    }
}

fn begin() {
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() || super::monochrome() {
        return;
    }
    if matches!(var("TERM").as_deref(), None | Some("dumb" | "linux")) {
        return;
    }
    let mut original: libc::termios = unsafe { std::mem::zeroed() };
    // SAFETY: plain termios calls on stdin with a valid struct.
    if unsafe { libc::tcgetattr(libc::STDIN_FILENO, &mut original) } != 0 {
        return;
    }
    // In the background another program owns the keyboard.
    if unsafe { libc::tcgetpgrp(libc::STDIN_FILENO) != libc::getpgrp() } {
        return;
    }
    let mut listening = original;
    listening.c_lflag &= !(libc::ICANON | libc::ECHO);
    listening.c_cc[libc::VMIN] = 1;
    listening.c_cc[libc::VTIME] = 0;
    if unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &listening) } != 0 {
        return;
    }
    STOP.store(false, Ordering::SeqCst);
    *ORIGINAL.lock().unwrap_or_else(|p| p.into_inner()) = Some(original);
    put_question(&format!("{QUESTION}{LAST_WORD}"));
    let listener = std::thread::Builder::new().name("meccha-backdrop".into()).spawn(move || {
        let typed = listen();
        unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &original) };
        typed
    });
    match listener {
        Ok(thread) => *LISTENER.lock().unwrap_or_else(|p| p.into_inner()) = Some(thread),
        Err(_) => unsafe {
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &original);
        },
    }
}

/// Ask again (the user may have changed their terminal since). For a dialog
/// that is reading keys itself.
pub fn ask_again() {
    if matches!(var("TERM").as_deref(), None | Some("dumb" | "linux")) {
        return;
    }
    put_question(QUESTION);
}

/// The terminal's settings from before the question, once it was put.
pub fn original_termios() -> Option<libc::termios> {
    *ORIGINAL.lock().unwrap_or_else(|p| p.into_inner())
}

fn put_question(question: &str) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(question.as_bytes());
    let _ = out.flush();
}

/// Stop listening: someone else reads the keyboard now. Returns at once,
/// unless an answer is half there.
pub fn finish() {
    let Some(thread) = LISTENER.lock().unwrap_or_else(|p| p.into_inner()).take() else { return };
    STOP.store(true, Ordering::SeqCst);
    if let Ok(typed) = thread.join() {
        TYPED.lock().unwrap_or_else(|p| p.into_inner()).extend(typed);
    }
}

/// The keys typed while listening, as they came.
pub fn typed() -> Vec<u8> {
    finish();
    std::mem::take(&mut *TYPED.lock().unwrap_or_else(|p| p.into_inner()))
}

fn listen() -> Vec<u8> {
    let started = Instant::now();
    let mut replies = Replies::default();
    loop {
        let stopping = STOP.load(Ordering::SeqCst) || started.elapsed() > PATIENCE;
        if replies.done || (stopping && !replies.halfway()) {
            break;
        }
        let wait = if replies.halfway() { REST } else { Duration::from_millis(5) };
        let mut fd = libc::pollfd { fd: libc::STDIN_FILENO, events: libc::POLLIN, revents: 0 };
        // SAFETY: one valid pollfd, and a buffer of the length given.
        let ready = unsafe { libc::poll(&mut fd, 1, wait.as_millis() as libc::c_int) };
        if ready == 0 && replies.halfway() {
            replies.give_up();
        }
        if ready <= 0 {
            continue;
        }
        let mut buffer = [0u8; 256];
        let n = unsafe { libc::read(libc::STDIN_FILENO, buffer.as_mut_ptr().cast(), buffer.len()) };
        if n <= 0 {
            break;
        }
        for reply in replies.feed(&buffer[..n as usize]) {
            answer(&reply);
        }
    }
    replies.typed
}

/// Tells the terminal's replies from what a person types.
#[derive(Default)]
struct Replies {
    typed: Vec<u8>,
    /// A sequence that may be a reply, from its Esc on.
    open: Vec<u8>,
    /// The answer to the second question is there: no more will come.
    done: bool,
}

impl Replies {
    fn halfway(&self) -> bool {
        !self.open.is_empty()
    }

    /// It was no reply: a key.
    fn give_up(&mut self) {
        self.typed.append(&mut self.open);
    }

    /// The complete OSC replies in `bytes`.
    fn feed(&mut self, bytes: &[u8]) -> Vec<String> {
        let mut found = Vec::new();
        for &byte in bytes {
            if self.open.is_empty() && byte != 0x1b {
                self.typed.push(byte);
                continue;
            }
            self.open.push(byte);
            match self.open.as_slice() {
                [0x1b] | [0x1b, b'[' | b']'] | [0x1b, b'[', b'?'] => {}
                [0x1b, b']', text @ .., 0x07] | [0x1b, b']', text @ .., 0x1b, b'\\'] => {
                    found.push(String::from_utf8_lossy(text).into_owned());
                    self.open.clear();
                }
                [0x1b, b']', ..] if self.open.len() < 80 => {}
                [0x1b, b'[', b'?', .., b'c'] => {
                    self.done = true;
                    self.open.clear();
                }
                [0x1b, b'[', b'?', .., b'0'..=b'9' | b';'] if self.open.len() < 80 => {}
                _ => self.give_up(),
            }
        }
        found
    }
}

// ── Remembered answers ──────────────────────────────────────────────────────

fn file() -> Option<PathBuf> {
    // Not the developer's own, in tests.
    (!cfg!(test)).then(|| crate::voice::env::config_file().with_file_name("terminals.json"))
}

/// What tells one terminal (and its profile) from another.
fn this_terminal() -> String {
    const NAMES: [&str; 9] = [
        "TERM", "TERM_PROGRAM", "COLORFGBG", "VTE_VERSION", "WT_PROFILE_ID", "ITERM_PROFILE", "KONSOLE_PROFILE_NAME", "TMUX", "SSH_CONNECTION",
    ];
    // Only of the far end and the socket: ports and session numbers change.
    let part = |name: &str| var(name).unwrap_or_default().split([' ', ',']).next().unwrap_or("").to_string();
    let hash = NAMES.iter().map(|n| part(n)).collect::<Vec<_>>().join("\n").bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ b as u64).wrapping_mul(0x0100_0000_01b3)
    });
    format!("{hash:016x}")
}

fn read_file() -> BTreeMap<String, String> {
    file().and_then(|path| std::fs::read_to_string(path).ok()).and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
}

fn remembered() -> Option<Rgb> {
    static FOUND: OnceLock<Option<Rgb>> = OnceLock::new();
    *FOUND.get_or_init(|| read_file().get(&this_terminal()).and_then(|hex| parse_hex(hex)))
}

fn remember(rgb: Rgb) {
    /// Enough for anyone's terminals.
    const MOST: usize = 32;
    let Some(path) = file() else { return };
    let mut all = read_file();
    if all.len() >= MOST {
        all.clear();
    }
    all.insert(this_terminal(), to_hex(rgb));
    if let Ok(text) = serde_json::to_string_pretty(&all) {
        let _ = crate::durable::write_atomic(&path, format!("{text}\n").as_bytes(), Some(0o600));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_form_of_answer_is_read() {
        assert_eq!(parse_reply("11;rgb:ffff/ffff/ffff"), Some((255, 255, 255)));
        assert_eq!(parse_reply("11;rgb:1e/1e/2e"), Some((0x1e, 0x1e, 0x2e)));
        assert_eq!(parse_reply("11;rgb:f/0/8"), Some((255, 0, 0x88)));
        assert_eq!(parse_reply("11;rgba:fdfd/f6f6/e3e3/ffff"), Some((0xfd, 0xf6, 0xe3)));
        assert_eq!(parse_reply("11;#282c34"), Some((0x28, 0x2c, 0x34)));
        for text in ["10;rgb:ff/ff/ff", "11;rgb:ff/ff", "11;rgb:zz/00/00", "11;?", ""] {
            assert_eq!(parse_reply(text), None, "{text:?}");
        }
    }

    #[test]
    fn typed_keys_are_told_from_replies_however_they_are_cut() {
        let bytes = b"fix \x1b[Athe\x1b]11;rgb:ffff/ffff/ffff\x1b\\ bug\x1b[?62;22c\r";
        for size in [1, 2, 7, 200] {
            let mut replies = Replies::default();
            let found: Vec<String> = bytes.chunks(size).flat_map(|chunk| replies.feed(chunk)).collect();
            assert_eq!(found, ["11;rgb:ffff/ffff/ffff"], "in pieces of {size}");
            assert!(replies.done && !replies.halfway());
            assert_eq!(replies.typed, b"fix \x1b[Athe bug\r");
        }
        // A lone Esc is a key once nothing follows it.
        let mut replies = Replies::default();
        replies.feed(b"\x1b");
        assert!(replies.halfway());
        replies.give_up();
        assert_eq!(replies.typed, b"\x1b");
    }
}
