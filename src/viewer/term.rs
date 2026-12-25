//! Alternate-screen terminal session for the viewer: raw mode, hidden cursor,
//! key decoding, and a guard that restores everything on drop or panic.

use std::io::{IsTerminal, Write};
use std::sync::{Mutex, Once};
use std::time::Duration;

/// Enter the alternate screen, hide the cursor, and disable line wrap.
const ENTER: &str = "\x1b[?1049h\x1b[?25l\x1b[?7l\x1b[H\x1b[2J";
/// Undo `ENTER`: wrap on, cursor on, back to the main screen (restores the
/// cursor position and scrollback saved by 1049h).
const LEAVE: &str = "\x1b[0m\x1b[?7h\x1b[?25h\x1b[?1049l";

/// Saved terminal attributes while a viewer is open; the panic hook restores
/// them before printing the panic message.
static SAVED: Mutex<Option<libc::termios>> = Mutex::new(None);
static HOOK: Once = Once::new();

fn restore(termios: &libc::termios) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(LEAVE.as_bytes());
    let _ = out.flush();
    unsafe {
        libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, termios);
        // Drop keys typed while the viewer was closing so nothing leaks into
        // the next prompt.
        libc::tcflush(libc::STDIN_FILENO, libc::TCIFLUSH);
    }
}

fn install_panic_hook() {
    HOOK.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if let Ok(mut saved) = SAVED.lock() {
                if let Some(termios) = saved.take() {
                    restore(&termios);
                }
            }
            previous(info);
        }));
    });
}

/// True while a viewer holds the alternate screen.
pub fn is_active() -> bool {
    SAVED.lock().map(|saved| saved.is_some()).unwrap_or(false)
}

/// True when the viewer can take over the terminal.
pub fn available() -> bool {
    std::io::stdin().is_terminal()
        && std::io::stdout().is_terminal()
        && std::env::var("TERM").map(|t| t != "dumb").unwrap_or(true)
}

/// RAII guard for the full-screen session.
pub struct Screen {
    _private: (),
}

impl Screen {
    pub fn enter() -> Option<Self> {
        if !available() {
            return None;
        }
        install_panic_hook();
        let fd = libc::STDIN_FILENO;
        let mut original: libc::termios = unsafe { std::mem::zeroed() };
        if unsafe { libc::tcgetattr(fd, &mut original) } != 0 {
            return None;
        }
        let mut raw = original;
        raw.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG | libc::IEXTEN);
        raw.c_iflag &= !(libc::IXON | libc::ICRNL);
        raw.c_cc[libc::VMIN] = 1;
        raw.c_cc[libc::VTIME] = 0;
        if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &raw) } != 0 {
            return None;
        }
        *SAVED.lock().unwrap() = Some(original);
        let mut out = std::io::stdout().lock();
        let _ = out.write_all(ENTER.as_bytes());
        let _ = out.flush();
        Some(Self { _private: () })
    }

    /// Write a full frame in one synchronized update.
    pub fn draw(&self, rows: &[String], color: bool) {
        let mut frame = String::with_capacity(rows.len() * 96 + 32);
        frame.push_str("\x1b[?2026h\x1b[H");
        for (i, row) in rows.iter().enumerate() {
            if i > 0 {
                frame.push_str("\r\n");
            }
            frame.push_str("\x1b[0m");
            // On a canvas the row is painted to its end; erasing again would
            // put the terminal's own background there.
            let row = crate::theme::paint_canvas(&format!("{row}\x1b[0m\x1b[K"), color);
            frame.push_str(&row);
        }
        frame.push_str("\x1b[0m");
        frame.push_str(&crate::theme::paint_canvas("\x1b[J", color));
        frame.push_str("\x1b[0m\x1b[?2026l");
        let mut out = std::io::stdout().lock();
        let _ = out.write_all(frame.as_bytes());
        let _ = out.flush();
    }
}

impl Screen {
    /// Ctrl+Z: give the shell the main screen (mouse reporting off), stop
    /// until `fg`, then take the alternate screen back. The caller redraws
    /// and turns its mouse reporting on again. False when no shell could
    /// resume Meccha (nothing changes then).
    pub fn suspend(&self) -> bool {
        if !crate::input::can_suspend() {
            return false;
        }
        {
            let mut out = std::io::stdout().lock();
            let _ = out.write_all(b"\x1b[?1006l\x1b[?1000l");
            let _ = out.write_all(LEAVE.as_bytes());
            let _ = out.flush();
        }
        crate::input::suspend();
        let mut out = std::io::stdout().lock();
        let _ = out.write_all(ENTER.as_bytes());
        let _ = out.flush();
        true
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        if let Ok(mut saved) = SAVED.lock() {
            if let Some(termios) = saved.take() {
                restore(&termios);
            }
        }
    }
}

/// Terminal size as (columns, rows).
pub fn size() -> (usize, usize) {
    let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
    for fd in [libc::STDOUT_FILENO, libc::STDIN_FILENO] {
        if unsafe { libc::ioctl(fd, libc::TIOCGWINSZ, &mut ws) } == 0 && ws.ws_col > 0 && ws.ws_row > 0 {
            return (ws.ws_col as usize, ws.ws_row as usize);
        }
    }
    (80, 24)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    Left,
    Right,
    PageUp,
    PageDown,
    Home,
    End,
    Enter,
    Esc,
    Tab,
    BackTab,
    Backspace,
    Char(char),
    /// Ctrl + letter, as the lowercase letter.
    Ctrl(char),
    /// An unrecognized escape sequence (ignored).
    Unknown,
    /// Stdin closed.
    Eof,
}

/// Decode one key from the front of `bytes`. Returns the key and how many
/// bytes it used, or `None` when the bytes are an incomplete sequence.
/// A lone ESC is reported as incomplete; callers time it out into `Esc`.
pub fn parse_key(bytes: &[u8]) -> Option<(Key, usize)> {
    let first = *bytes.first()?;
    match first {
        0x1b => {
            let Some(&second) = bytes.get(1) else { return None };
            match second {
                b'[' => {
                    // CSI: parameters then a final byte in 0x40..=0x7e.
                    let end = bytes[2..].iter().position(|b| (0x40..=0x7e).contains(b))?;
                    let fin = bytes[2 + end];
                    let params = std::str::from_utf8(&bytes[2..2 + end]).unwrap_or("");
                    let used = 3 + end;
                    let key = match (fin, params) {
                        (b'A', _) => Key::Up,
                        (b'B', _) => Key::Down,
                        (b'C', _) => Key::Right,
                        (b'D', _) => Key::Left,
                        (b'H', _) => Key::Home,
                        (b'F', _) => Key::End,
                        (b'Z', _) => Key::BackTab,
                        (b'~', "1") | (b'~', "7") => Key::Home,
                        (b'~', "4") | (b'~', "8") => Key::End,
                        (b'~', "5") => Key::PageUp,
                        (b'~', "6") => Key::PageDown,
                        _ => Key::Unknown,
                    };
                    Some((key, used))
                }
                b'O' => {
                    let &third = bytes.get(2)?;
                    let key = match third {
                        b'A' => Key::Up,
                        b'B' => Key::Down,
                        b'C' => Key::Right,
                        b'D' => Key::Left,
                        b'H' => Key::Home,
                        b'F' => Key::End,
                        _ => Key::Unknown,
                    };
                    Some((key, 3))
                }
                0x1b => Some((Key::Esc, 1)),
                // Alt+key: ignore the modifier.
                _ => Some((Key::Unknown, 2)),
            }
        }
        b'\r' | b'\n' => Some((Key::Enter, 1)),
        b'\t' => Some((Key::Tab, 1)),
        0x7f | 0x08 => Some((Key::Backspace, 1)),
        0x01..=0x1a => Some((Key::Ctrl((b'a' + first - 1) as char), 1)),
        0x00..=0x1f => Some((Key::Unknown, 1)),
        _ => {
            let len = match first {
                0xc0..=0xdf => 2,
                0xe0..=0xef => 3,
                0xf0..=0xf7 => 4,
                _ => 1,
            };
            if bytes.len() < len {
                return None;
            }
            let ch = std::str::from_utf8(&bytes[..len])
                .ok()
                .and_then(|s| s.chars().next())
                .unwrap_or('\u{fffd}');
            Some((Key::Char(ch), len))
        }
    }
}

/// Buffered raw-stdin key reader.
#[derive(Default)]
pub struct Keys {
    pending: Vec<u8>,
}

fn poll_stdin(timeout: Duration) -> bool {
    let mut pfd = libc::pollfd { fd: libc::STDIN_FILENO, events: libc::POLLIN, revents: 0 };
    let ready = unsafe { libc::poll(&mut pfd, 1, timeout.as_millis() as libc::c_int) };
    ready > 0 && (pfd.revents & libc::POLLIN) != 0
}

fn read_some(into: &mut Vec<u8>) -> bool {
    let mut buf = [0u8; 256];
    let n = unsafe { libc::read(libc::STDIN_FILENO, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
    if n > 0 {
        into.extend_from_slice(&buf[..n as usize]);
        true
    } else {
        false
    }
}

impl Keys {
    /// Next key, or `None` if nothing arrived within `timeout` (the caller
    /// uses that tick to notice resizes).
    pub fn next(&mut self, timeout: Duration) -> Option<Key> {
        loop {
            if let Some((key, used)) = parse_key(&self.pending) {
                self.pending.drain(..used);
                return Some(key);
            }
            let waiting_escape = !self.pending.is_empty();
            let wait = if waiting_escape { Duration::from_millis(30) } else { timeout };
            if poll_stdin(wait) {
                if !read_some(&mut self.pending) {
                    return Some(Key::Eof);
                }
                continue;
            }
            if waiting_escape {
                // Timed out mid-sequence: a lone Esc (or garbage) — consume it.
                let lone = self.pending.len() == 1;
                self.pending.clear();
                return Some(if lone { Key::Esc } else { Key::Unknown });
            }
            return None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_keys() {
        assert_eq!(parse_key(b"\x1b[A"), Some((Key::Up, 3)));
        assert_eq!(parse_key(b"\x1bOB"), Some((Key::Down, 3)));
        assert_eq!(parse_key(b"\x1b[5~x"), Some((Key::PageUp, 4)));
        assert_eq!(parse_key(b"\x1b[6~"), Some((Key::PageDown, 4)));
        assert_eq!(parse_key(b"\x1b[1;5C"), Some((Key::Right, 6)));
        assert_eq!(parse_key(b"\x1b[Z"), Some((Key::BackTab, 3)));
        assert_eq!(parse_key(b"\x1b"), None);
        assert_eq!(parse_key(b"\x1b["), None);
        assert_eq!(parse_key(b"\r"), Some((Key::Enter, 1)));
        assert_eq!(parse_key(b"\x03"), Some((Key::Ctrl('c'), 1)));
        assert_eq!(parse_key(b"\x0f"), Some((Key::Ctrl('o'), 1)));
        assert_eq!(parse_key(b"q"), Some((Key::Char('q'), 1)));
        assert_eq!(parse_key("日".as_bytes()), Some((Key::Char('日'), 3)));
        assert_eq!(parse_key(&"日".as_bytes()[..2]), None);
        assert_eq!(parse_key(b"\x7f"), Some((Key::Backspace, 1)));
    }
}
