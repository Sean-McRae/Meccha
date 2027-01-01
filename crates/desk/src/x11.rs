//! An X11 desktop: the X protocol spoken over the display's socket. Windows by
//! the hints window managers keep, input by XTEST, pictures by GetImage, the
//! clipboard as X programs pass it to each other. Controls come from AT-SPI.

mod beside;
mod keeper;
#[cfg(target_os = "linux")]
mod manager;
#[cfg(target_os = "linux")]
mod sole;

#[cfg(target_os = "linux")]
pub(crate) use manager::Manager;

use crate::atspi::Atspi;
use crate::{nix, Act, Button, Desk, Focus, Node, Person, Picture, Pointer, Rect, Result, Screen, Sent, Step, Stirred, Tree, Window, WindowDo};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::{Duration, Instant};

trait Stream: Read + Write + Send + AsRawFd {}
impl<T: Read + Write + Send + AsRawFd> Stream for T {}

struct Conn {
    stream: Box<dyn Stream>,
    seq: u16,
    root: u32,
    width: u16,
    height: u16,
    depth: u8,
    bpp: u8,
    masks: (u32, u32, u32),
    min_keycode: u8,
    max_keycode: u8,
    /// First and mask of the numbers this client gives its own things.
    ids: u32,
    atoms: HashMap<String, u32>,
    names: HashMap<u32, String>,
    /// Events that came while an answer was awaited.
    events: Vec<[u8; 32]>,
    /// Told of what is sent as the person's mouse and keyboard.
    sent: Option<Arc<beside::Ours>>,
}

fn le16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}
fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}
fn pad(n: usize) -> usize {
    (4 - n % 4) % 4
}

/// (host, display number) from ":1", ":1.0", "host:1".
fn parse_display(display: &str) -> Result<(String, u32)> {
    let (host, rest) = display.rsplit_once(':').ok_or_else(|| format!("'{display}' is not an X display like :0"))?;
    let number = rest.split('.').next().unwrap_or("").parse().map_err(|_| format!("'{display}' is not an X display like :0"))?;
    Ok((host.trim_start_matches("unix").to_string(), number))
}

/// The MIT-MAGIC-COOKIE-1 for display `number`, from the Xauthority file.
fn cookie(number: u32) -> Option<Vec<u8>> {
    let path = std::env::var_os("XAUTHORITY").map(std::path::PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".Xauthority")))?;
    let data = std::fs::read(path).ok()?;
    let mut at = 0;
    let field = |at: &mut usize| -> Option<Vec<u8>> {
        let len = u16::from_be_bytes([*data.get(*at)?, *data.get(*at + 1)?]) as usize;
        let v = data.get(*at + 2..*at + 2 + len)?.to_vec();
        *at += 2 + len;
        Some(v)
    };
    while at + 2 <= data.len() {
        at += 2; // family
        let _address = field(&mut at)?;
        let num = field(&mut at)?;
        let name = field(&mut at)?;
        let value = field(&mut at)?;
        let matches = num.is_empty() || String::from_utf8_lossy(&num) == number.to_string();
        if matches && name == b"MIT-MAGIC-COOKIE-1" {
            return Some(value);
        }
    }
    None
}

impl Conn {
    fn open(display: &str) -> Result<Conn> {
        Self::open_with(display, None)
    }

    /// `key`: that of the display, where the person's file does not have it.
    fn open_with(display: &str, key: Option<&[u8]>) -> Result<Conn> {
        // An X server resetting after its last client left closes new
        // connections mid-setup for a moment: try again briefly.
        let mut tries = 0;
        loop {
            match Self::open_once(display, key) {
                Err(e) if e.starts_with("X setup:") && tries < 5 => {
                    tries += 1;
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                other => return other,
            }
        }
    }

    fn open_once(display: &str, key: Option<&[u8]>) -> Result<Conn> {
        if display.is_empty() {
            return Err("No X display: DISPLAY is not set.".into());
        }
        let (host, number) = parse_display(display)?;
        let stream: Box<dyn Stream> = if host.is_empty() {
            {
                let path = format!("/tmp/.X11-unix/X{number}");
                match UnixStream::connect(&path) {
                    Ok(s) => Box::new(s),
                    Err(first) => {
                        #[cfg(target_os = "linux")]
                        {
                            use std::os::linux::net::SocketAddrExt;
                            let addr = std::os::unix::net::SocketAddr::from_abstract_name(path.as_bytes()).map_err(|e| e.to_string())?;
                            Box::new(UnixStream::connect_addr(&addr).map_err(|_| format!("cannot connect to X display {display}: {first}"))?)
                        }
                        #[cfg(not(target_os = "linux"))]
                        return Err(format!("cannot connect to X display {display}: {first}"));
                    }
                }
            }
        } else {
            Box::new(std::net::TcpStream::connect((host.as_str(), 6000 + number as u16)).map_err(|e| format!("cannot connect to X display {display}: {e}"))?)
        };
        let mut conn = Conn { stream, seq: 0, root: 0, width: 0, height: 0, depth: 0, bpp: 32, masks: (0xff0000, 0xff00, 0xff), min_keycode: 8, max_keycode: 255, ids: 0, atoms: HashMap::new(), names: HashMap::new(), events: Vec::new(), sent: None };
        conn.setup(key.map(<[u8]>::to_vec).or_else(|| cookie(number)))?;
        Ok(conn)
    }

    fn setup(&mut self, auth: Option<Vec<u8>>) -> Result<()> {
        let name: &[u8] = if auth.is_some() { b"MIT-MAGIC-COOKIE-1" } else { b"" };
        let data = auth.unwrap_or_default();
        let mut req = vec![b'l', 0];
        req.extend(11u16.to_le_bytes());
        req.extend(0u16.to_le_bytes());
        req.extend((name.len() as u16).to_le_bytes());
        req.extend((data.len() as u16).to_le_bytes());
        req.extend([0, 0]);
        req.extend(name);
        req.extend(vec![0; pad(name.len())]);
        req.extend(&data);
        req.extend(vec![0; pad(data.len())]);
        self.stream.write_all(&req).map_err(|e| e.to_string())?;
        let mut head = [0u8; 8];
        self.stream.read_exact(&mut head).map_err(|e| format!("X setup: {e}"))?;
        let extra = le16(&head, 6) as usize * 4;
        let mut body = vec![0u8; extra];
        self.stream.read_exact(&mut body).map_err(|e| format!("X setup: {e}"))?;
        if head[0] != 1 {
            let reason = String::from_utf8_lossy(&body[..(head[1] as usize).min(body.len())]).to_string();
            return Err(format!("the X server refused the connection: {reason}"));
        }
        // `body` starts at byte 8 of the reply.
        let vendor_len = le16(&body, 16) as usize;
        let screens = body[20];
        let formats = body[21] as usize;
        self.ids = le32(&body, 4);
        self.min_keycode = body[26];
        self.max_keycode = body[27];
        let mut at = 32 + vendor_len + pad(vendor_len);
        let mut pixmap_formats = Vec::new();
        for _ in 0..formats {
            pixmap_formats.push((body[at], body[at + 1]));
            at += 8;
        }
        if screens == 0 {
            return Err("the X server has no screens".into());
        }
        self.root = le32(&body, at);
        self.width = le16(&body, at + 20);
        self.height = le16(&body, at + 22);
        let root_visual = le32(&body, at + 32);
        self.depth = body[at + 38];
        let depths = body[at + 39];
        at += 40;
        for _ in 0..depths {
            let visuals = le16(&body, at + 2) as usize;
            at += 8;
            for _ in 0..visuals {
                if le32(&body, at) == root_visual {
                    self.masks = (le32(&body, at + 8), le32(&body, at + 12), le32(&body, at + 16));
                }
                at += 24;
            }
        }
        self.bpp = pixmap_formats.iter().find(|(d, _)| *d == self.depth).map(|(_, b)| *b).unwrap_or(32);
        Ok(())
    }

    fn send(&mut self, req: &[u8]) -> Result<u16> {
        self.stream.write_all(req).map_err(|e| e.to_string())?;
        self.seq = self.seq.wrapping_add(1);
        Ok(self.seq)
    }

    /// Read until the reply (or error) for `seq`; events are kept.
    fn reply(&mut self, seq: u16) -> Result<Vec<u8>> {
        loop {
            let mut head = [0u8; 32];
            self.stream.read_exact(&mut head).map_err(|e| e.to_string())?;
            match head[0] {
                0 => {
                    let code = head[1];
                    if le16(&head, 2) == seq || seq == 0 {
                        return Err(format!("X error {code} (request {})", head[10]));
                    }
                }
                1 => {
                    let extra = le32(&head, 4) as usize * 4;
                    let mut out = head.to_vec();
                    let mut more = vec![0u8; extra];
                    self.stream.read_exact(&mut more).map_err(|e| e.to_string())?;
                    out.extend(more);
                    if le16(&head, 2) == seq {
                        return Ok(out);
                    }
                }
                _ => self.events.push(head),
            }
        }
    }

    fn sync(&mut self) -> Result<()> {
        let seq = self.send(&[43, 0, 1, 0])?; // GetInputFocus
        self.reply(seq).map(|_| ())
    }

    fn extension(&mut self, name: &str) -> Result<Option<u8>> {
        Ok(self.extension_at(name)?.map(|e| e.0))
    }

    /// Its number and that of its first event.
    fn extension_at(&mut self, name: &str) -> Result<Option<(u8, u8)>> {
        let mut req = vec![98, 0];
        req.extend(((8 + name.len() + pad(name.len())) as u16 / 4).to_le_bytes());
        req.extend((name.len() as u16).to_le_bytes());
        req.extend([0, 0]);
        req.extend(name.as_bytes());
        req.extend(vec![0; pad(name.len())]);
        let seq = self.send(&req)?;
        let r = self.reply(seq)?;
        Ok((r[8] != 0).then_some((r[9], r[10])))
    }

    /// A request of words after its first four bytes.
    fn words(&mut self, op: u8, detail: u8, words: &[u32]) -> Result<u16> {
        self.send(&request(op, detail, words))
    }

    fn ask(&mut self, op: u8, detail: u8, words: &[u32]) -> Result<Vec<u8>> {
        let seq = self.words(op, detail, words)?;
        self.reply(seq)
    }

    fn atom(&mut self, name: &str) -> Result<u32> {
        if let Some(a) = self.atoms.get(name) {
            return Ok(*a);
        }
        let mut req = vec![16, 0];
        req.extend(((8 + name.len() + pad(name.len())) as u16 / 4).to_le_bytes());
        req.extend((name.len() as u16).to_le_bytes());
        req.extend([0, 0]);
        req.extend(name.as_bytes());
        req.extend(vec![0; pad(name.len())]);
        let seq = self.send(&req)?;
        let a = le32(&self.reply(seq)?, 8);
        self.atoms.insert(name.into(), a);
        Ok(a)
    }

    fn atom_name(&mut self, atom: u32) -> String {
        if let Some(n) = self.names.get(&atom) {
            return n.clone();
        }
        let name = self.ask(17, 0, &[atom]).map(|r| String::from_utf8_lossy(&r[32..32 + le16(&r, 8) as usize]).into_owned()).unwrap_or_default();
        self.names.insert(atom, name.clone());
        name
    }

    /// (its type, its bytes)
    fn property(&mut self, window: u32, name: &str) -> Option<(u32, Vec<u8>)> {
        let atom = self.atom(name).ok()?;
        self.take(window, atom, false)
    }

    fn take(&mut self, window: u32, atom: u32, delete: bool) -> Option<(u32, Vec<u8>)> {
        let r = self.ask(20, delete as u8, &[window, atom, 0, 0, 4_000_000]).ok()?;
        let n = le32(&r, 16) as usize * (r[1] as usize / 8);
        (le32(&r, 8) != 0).then(|| (le32(&r, 8), r[32..32 + n].to_vec()))
    }

    fn numbers(&mut self, window: u32, name: &str) -> Vec<u32> {
        self.property(window, name).map(|(_, b)| b.chunks_exact(4).map(|c| le32(c, 0)).collect()).unwrap_or_default()
    }

    fn text(&mut self, window: u32, name: &str) -> String {
        self.property(window, name).map(|(_, b)| String::from_utf8_lossy(&b).trim_end_matches('\0').to_string()).unwrap_or_default()
    }

    /// (its parent, what is in it, the topmost last)
    fn family(&mut self, window: u32) -> Option<(u32, Vec<u32>)> {
        let r = self.ask(15, 0, &[window]).ok()?;
        let n = le16(&r, 16) as usize;
        Some((le32(&r, 12), (0..n).map(|i| le32(&r, 32 + i * 4)).collect()))
    }

    fn place(&mut self, window: u32) -> Option<Rect> {
        let g = self.ask(14, 0, &[window]).ok()?;
        let t = self.ask(40, 0, &[window, self.root, 0]).ok()?;
        Some(Rect::new(le16(&t, 12) as i16 as i32, le16(&t, 14) as i16 as i32, le16(&g, 16) as i32, le16(&g, 18) as i32))
    }

    /// Ask the window manager.
    fn message(&mut self, window: u32, what: &str, data: [u32; 5]) -> Result<()> {
        let what = self.atom(what)?;
        let mut req = vec![25, 0];
        req.extend(11u16.to_le_bytes());
        req.extend(self.root.to_le_bytes());
        // To whoever manages the root window.
        req.extend(0x0018_0000u32.to_le_bytes());
        req.extend([33, 32, 0, 0]);
        req.extend(window.to_le_bytes());
        req.extend(what.to_le_bytes());
        data.iter().for_each(|d| req.extend(d.to_le_bytes()));
        self.send(&req)?;
        self.sync()
    }

    fn picture(&mut self, area: Rect) -> Result<Picture> {
        self.part_of(self.root, Rect::new(0, 0, self.width as i32, self.height as i32), area)
    }

    /// A part of a window or of what is drawn apart, as large as `whole`.
    fn part_of(&mut self, drawable: u32, whole: Rect, area: Rect) -> Result<Picture> {
        let part = area.meet(&whole);
        if part.empty() {
            return Ok(Picture::new(area.w.max(0) as u32, area.h.max(0) as u32));
        }
        let mut req = vec![73, 2];
        req.extend(5u16.to_le_bytes());
        req.extend(drawable.to_le_bytes());
        for n in [part.x, part.y, part.w, part.h] {
            req.extend((n as u16).to_le_bytes());
        }
        req.extend(u32::MAX.to_le_bytes());
        let seq = self.send(&req)?;
        let reply = self.reply(seq)?;
        let data = &reply[32..];
        let (w, h) = (part.w as usize, part.h as usize);
        let stride = (w * self.bpp as usize).div_ceil(32) * 4;
        let shot = if self.bpp == 32 && self.masks == (0xff0000, 0xff00, 0xff) {
            Picture::from_bgra(w as u32, h as u32, stride, data)
        } else {
            let each = (self.bpp as usize / 8).max(1);
            let channel = |p: u32, m: u32| -> u8 {
                if m == 0 {
                    return 0;
                }
                let max = m >> m.trailing_zeros();
                (((p & m) >> m.trailing_zeros()) as u64 * 255 / max.max(1) as u64) as u8
            };
            let mut out = Picture::new(w as u32, h as u32);
            for y in 0..h {
                for x in 0..w {
                    let Some(b) = data.get(y * stride + x * each..y * stride + (x + 1) * each) else { break };
                    let p = b.iter().take(4).enumerate().fold(0u32, |p, (i, b)| p | (*b as u32) << (8 * i));
                    let at = (y * w + x) * 3;
                    out.rgb[at..at + 3].copy_from_slice(&[channel(p, self.masks.0), channel(p, self.masks.1), channel(p, self.masks.2)]);
                }
            }
            out
        };
        if part == area {
            return Ok(shot);
        }
        // Beyond the edge of the screen there is nothing: black.
        let mut out = Picture::new(area.w as u32, area.h as u32);
        for y in 0..h {
            let to = ((y as i32 + part.y - area.y) as usize * area.w as usize + (part.x - area.x) as usize) * 3;
            out.rgb[to..to + w * 3].copy_from_slice(&shot.rgb[y * w * 3..(y + 1) * w * 3]);
        }
        Ok(out)
    }

    /// Input as XTEST makes it. Kinds: 2 and 3 keys, 4 and 5 buttons, 6 the
    /// pointer.
    fn fake(&mut self, op: u8, kind: u8, detail: u8, x: i16, y: i16) -> Result<()> {
        let root = if kind == 6 { self.root } else { 0 };
        if let Some(s) = &self.sent {
            s.sends(kind, detail);
        }
        self.send(&faked(op, kind, detail, x, y, root)).map(|_| ())
    }

    /// A window nobody sees, to own or receive the clipboard with.
    fn hidden(&mut self) -> Result<u32> {
        let id = self.ids | 1;
        self.words(1, 0, &[id, self.root, 0, 1 | 1 << 16, 2 << 16, 0, 0])?;
        Ok(id)
    }

    /// Every key with what it writes, by level.
    fn keymap(&mut self) -> Result<Vec<(u8, Vec<u32>)>> {
        let count = self.max_keycode - self.min_keycode + 1;
        let seq = self.send(&[101, 0, 2, 0, self.min_keycode, count, 0, 0])?;
        let r = self.reply(seq)?;
        let per = r[1] as usize;
        Ok((0..count as usize).map(|i| (self.min_keycode + i as u8, (0..per).map(|j| le32(&r[32..], (i * per + j) * 4)).collect())).collect())
    }
}

/// Give the clipboard's text to whoever asks, until somebody else has it.
fn serve(mut c: Conn, selection: u32, text: Vec<u8>) -> Result<()> {
    let targets = c.atom("TARGETS")?;
    let kinds = [c.atom("UTF8_STRING")?, c.atom("text/plain;charset=utf-8")?, c.atom("text/plain")?, c.atom("TEXT")?, 31];
    loop {
        let mut e = [0u8; 32];
        c.stream.read_exact(&mut e).map_err(|e| e.to_string())?;
        match e[0] & 0x7f {
            29 => return Ok(()),
            30 => {
                let (time, who, target) = (le32(&e, 4), le32(&e, 12), le32(&e, 20));
                let to = if le32(&e, 24) == 0 { target } else { le32(&e, 24) };
                let mut given = to;
                let mut put = |kind: u32, format: u8, mode: u8, data: &[u8]| -> Result<()> {
                    let mut req = vec![18, mode];
                    req.extend((6 + data.len().div_ceil(4) as u16).to_le_bytes());
                    for n in [who, to, kind] {
                        req.extend(n.to_le_bytes());
                    }
                    req.extend([format, 0, 0, 0]);
                    req.extend((data.len() as u32 / (format as u32 / 8)).to_le_bytes());
                    req.extend(data);
                    req.extend(vec![0; pad(data.len())]);
                    c.send(&req).map(|_| ())
                };
                if target == targets {
                    let all: Vec<u8> = std::iter::once(targets).chain(kinds).flat_map(u32::to_le_bytes).collect();
                    put(4, 32, 0, &all)?;
                } else if kinds.contains(&target) {
                    put(target, 8, 0, &[])?;
                    for part in text.chunks(200_000) {
                        put(target, 8, 2, part)?;
                    }
                } else {
                    given = 0;
                }
                let mut req = vec![25, 0];
                req.extend(11u16.to_le_bytes());
                for n in [who, 0] {
                    req.extend(n.to_le_bytes());
                }
                req.extend([31, 0, 0, 0]);
                for n in [time, who, selection, target, given] {
                    req.extend(n.to_le_bytes());
                }
                req.extend([0u8; 8]);
                c.send(&req)?;
            }
            _ => {}
        }
        }
}

pub struct X11 {
    c: Conn,
    display: String,
    xtest: u8,
    randr: Option<u8>,
    at: Option<Atspi>,
    /// When the service for controls was last looked for.
    looked: Option<Instant>,
    /// The frames that were found for windows.
    frames: HashMap<u64, (String, String)>,
    map: Vec<(u8, Vec<u32>)>,
    /// Keys without a letter, lent to letters the layout does not have.
    lent: Vec<(u8, u32)>,
    /// The program written in hears no Shift of the second keyboard: signs
    /// that need it get a key of their own.
    flat: bool,
    held: Vec<(String, Vec<u8>)>,
    /// Keys that the person held as well when Meccha let go of them.
    later: Vec<u8>,
    down: Vec<u8>,
    own: Vec<u32>,
    lock: (Option<Instant>, bool),
    /// Meccha's own pointer and keyboard, or why there is none.
    second: Option<beside::Second>,
    alone: Option<String>,
    heard: Option<beside::Heard>,
    composite: Option<u8>,
    shape: Option<u8>,
    /// Windows whose picture the server keeps apart.
    apart: Vec<u32>,
    /// It is told what is drawn: the extension, its event, and the number of
    /// what notes it. The inner none: there is no such extension.
    news: Option<Option<(u8, u8, u32)>>,
    /// Windows whose titles it is told of.
    named: HashSet<u32>,
    /// What was left out of the windows, though it can be seen.
    hints: Vec<Window>,
    /// Whether every request means the second pointer and keyboard now.
    turned: bool,
    /// Who puts the desktop right if Meccha is killed, or why nobody does.
    /// With its picture of nothing.
    keeper: Option<Result<(keeper::Keeper, Option<u32>)>>,
    /// It is a screen of the agent's own.
    #[cfg(target_os = "linux")]
    sole: Option<Arc<crate::own::Place>>,
}

impl Drop for X11 {
    fn drop(&mut self) {
        self.release();
        let _ = self.take_back();
        if let Some(mut s) = self.second.take() {
            s.end(self.xtest);
        }
        self.owe();
    }
}

/// XTEST's request for one key, button or movement.
fn faked(op: u8, kind: u8, detail: u8, x: i16, y: i16, root: u32) -> Vec<u8> {
    let mut req = vec![op, 2];
    req.extend(9u16.to_le_bytes());
    req.extend([kind, detail, 0, 0]);
    req.extend(0u32.to_le_bytes());
    req.extend(root.to_le_bytes());
    req.extend([0u8; 8]);
    req.extend(x.to_le_bytes());
    req.extend(y.to_le_bytes());
    req.extend([0u8; 8]);
    req
}

fn request(op: u8, detail: u8, words: &[u32]) -> Vec<u8> {
    let mut req = vec![op, detail];
    req.extend((words.len() as u16 + 1).to_le_bytes());
    words.iter().for_each(|w| req.extend(w.to_le_bytes()));
    req
}

fn letter(c: char) -> u32 {
    match c {
        '\n' => 0xff0d,
        '\t' => 0xff09,
        c if (c as u32) < 0x100 => c as u32,
        c => 0x0100_0000 + c as u32,
    }
}

fn keysym(key: &str) -> Option<u32> {
    Some(match key {
        "enter" => 0xff0d,
        "tab" => 0xff09,
        "esc" => 0xff1b,
        "backspace" => 0xff08,
        "delete" => 0xffff,
        "insert" => 0xff63,
        "home" => 0xff50,
        "left" => 0xff51,
        "up" => 0xff52,
        "right" => 0xff53,
        "down" => 0xff54,
        "pageup" => 0xff55,
        "pagedown" => 0xff56,
        "end" => 0xff57,
        "space" => 0x20,
        "shift" => 0xffe1,
        "rightshift" => 0xffe2,
        "ctrl" => 0xffe3,
        "rightctrl" => 0xffe4,
        "alt" => 0xffe9,
        "altgr" => 0xfe03,
        "win" => 0xffeb,
        "capslock" => 0xffe5,
        "numlock" => 0xff7f,
        "scrolllock" => 0xff14,
        "printscreen" => 0xff61,
        "pause" => 0xff13,
        "menu" => 0xff67,
        "volumeup" => 0x1008_ff13,
        "volumedown" => 0x1008_ff11,
        "mute" => 0x1008_ff12,
        "playpause" => 0x1008_ff14,
        "nexttrack" => 0x1008_ff17,
        "prevtrack" => 0x1008_ff16,
        k => {
            let n = |p: &str| k.strip_prefix(p).and_then(|n| n.parse::<u32>().ok());
            if let Some(n) = n("num") {
                0xffb0 + n
            } else if let Some(n) = n("f").filter(|n| (1..=24).contains(n)) {
                0xffbe + n - 1
            } else {
                let mut c = k.chars();
                c.next().filter(|_| c.next().is_none()).map(letter)?
            }
        }
    })
}

/// Which key writes it in this group of the layout, and whether with Shift.
fn key_for(map: &[(u8, Vec<u32>)], group: usize, sym: u32) -> Option<(u8, bool)> {
    let level = |l: usize| map.iter().find(|(_, s)| s.get(l) == Some(&sym)).map(|(c, _)| *c);
    let at = group.min(1) * 2;
    // A letter whose capital is not listed: the key gives it all the same.
    let low = (0x61..=0x7a).contains(&(sym | 0x20)).then_some(sym | 0x20).filter(|l| *l != sym);
    level(at).map(|c| (c, false)).or_else(|| level(at + 1).map(|c| (c, true))).or_else(|| low.and_then(|l| map.iter().find(|(_, s)| s.get(at) == Some(&l) && s.get(at + 1).is_none_or(|u| *u == 0)).map(|(c, _)| (*c, true)))).or_else(|| (group > 0 && !(0x21..0x7f).contains(&sym)).then(|| level(0)).flatten().map(|c| (c, false)))
}

impl X11 {
    pub fn open(display: &str) -> Result<X11> {
        Self::with(Conn::open(display)?, display)
    }

    fn with(mut c: Conn, display: &str) -> Result<X11> {
        let xtest = c.extension("XTEST")?.ok_or("the X server has no XTEST extension, so input cannot be sent")?;
        let randr = c.extension("RANDR")?;
        if let Some(op) = randr {
            let _ = c.ask(op, 0, &[1, 5]);
        }
        let composite = c.extension("Composite")?;
        if let Some(op) = composite {
            let _ = c.ask(op, 0, &[0, 4]);
        }
        let shape = c.extension("SHAPE")?;
        let map = c.keymap()?;
        let mut own = nix::own();
        // The terminal tells its own window.
        if let Some(w) = std::env::var("WINDOWID").ok().and_then(|w| w.parse::<u32>().ok()) {
            own.extend(c.numbers(w, "_NET_WM_PID"));
        }
        Ok(X11 { c, display: display.into(), xtest, randr, at: None, looked: None, frames: HashMap::new(), map, lent: Vec::new(), flat: false, held: Vec::new(), later: Vec::new(), down: Vec::new(), own, lock: (None, false), second: None, alone: Some(beside::NONE.into()), heard: None, composite, shape, apart: Vec::new(), news: None, named: HashSet::new(), hints: Vec::new(), turned: false, keeper: None, #[cfg(target_os = "linux")] sole: None })
    }

    /// Let go of a key, unless the person holds it too: the server has one
    /// state for both, and it would come up under their finger.
    fn let_one(&mut self, code: u8) -> Result<()> {
        if self.c.sent.as_ref().is_some_and(|s| s.keys.lets(code)) {
            self.later.push(code);
            return Ok(());
        }
        self.c.fake(self.xtest, 3, code, 0, 0)
    }

    /// What was left to the person, once they have let go: the device that
    /// Meccha uses still has it down, and would not press it again.
    fn let_later(&mut self) {
        let Some(sent) = self.c.sent.clone() else { return };
        let (over, still) = std::mem::take(&mut self.later).into_iter().partition(|c| !sent.keys.is_theirs(*c));
        self.later = still;
        for c in over {
            let _ = self.c.fake(self.xtest, 3, c, 0, 0);
        }
    }

    fn let_all_go(&mut self) {
        let op = self.xtest;
        for (_, codes) in std::mem::take(&mut self.held).into_iter().rev() {
            for c in codes.iter().rev() {
                let _ = self.let_one(*c);
            }
        }
        self.let_later();
        for b in std::mem::take(&mut self.down) {
            let _ = self.c.fake(op, 5, b, 0, 0);
        }
        if !self.lent.is_empty() {
            let _ = self.c.sync();
            // Not before the programs have read what they wrote.
            std::thread::sleep(Duration::from_millis(80));
            for (code, _) in std::mem::take(&mut self.lent) {
                let _ = self.lend(code, 0);
            }
        }
        let _ = self.c.sync();
    }

    fn at(&mut self) -> Result<&mut Atspi> {
        if self.at.is_none() && self.looked.is_none_or(|t| t.elapsed() > Duration::from_secs(20)) {
            self.looked = Some(Instant::now());
            self.at = self.names().ok();
        }
        self.at.as_mut().ok_or_else(|| "the service that names controls (AT-SPI, package at-spi2-core) does not run here: work by picture, with screenshot and x and y".into())
    }

    #[cfg(not(target_os = "linux"))]
    fn names(&self) -> Result<Atspi> {
        Atspi::open()
    }

    /// Another connection to the same display.
    #[cfg(not(target_os = "linux"))]
    fn again(&self) -> Result<Conn> {
        Conn::open(&self.display)
    }

    #[cfg(not(target_os = "linux"))]
    fn is_sole(&self) -> bool {
        false
    }

    /// The child of the root window that holds this one.
    fn top(&mut self, mut window: u32) -> u32 {
        for _ in 0..32 {
            match self.c.family(window) {
                Some((parent, _)) if parent != self.c.root && parent != 0 => window = parent,
                _ => break,
            }
        }
        window
    }

    fn describe(&mut self, w: u32, front: u32) -> Option<Window> {
        let mut rect = self.c.place(w)?;
        let frame = self.c.numbers(w, "_NET_FRAME_EXTENTS");
        if let [l, r, t, b] = frame[..] {
            rect = Rect::new(rect.x - l as i32, rect.y - t as i32, rect.w + (l + r) as i32, rect.h + (t + b) as i32);
        }
        // Shadows a program draws itself are not part of its window.
        if let [l, r, t, b] = self.c.numbers(w, "_GTK_FRAME_EXTENTS")[..] {
            rect = Rect::new(rect.x + l as i32, rect.y + t as i32, rect.w - (l + r) as i32, rect.h - (t + b) as i32);
        }
        let mut title = self.c.text(w, "_NET_WM_NAME");
        if title.is_empty() {
            title = self.c.text(w, "WM_NAME");
        }
        let class = self.c.text(w, "WM_CLASS");
        let class = class.rsplit('\0').next().unwrap_or("").to_string();
        // Without a number of its own, by what its things are numbered with.
        let pid = self.c.numbers(w, "_NET_WM_PID").first().copied().filter(|p| *p > 0).unwrap_or(0x4000_0000 | w >> 21);
        let file = nix::file_of(pid);
        let names = |c: &mut Conn, p: &str| -> Vec<String> { c.numbers(w, p).into_iter().map(|a| c.atom_name(a)).collect() };
        let state = names(&mut self.c, "_NET_WM_STATE");
        let kind = names(&mut self.c, "_NET_WM_WINDOW_TYPE");
        let is = |all: &[String], ends: &str| all.iter().any(|s| s.ends_with(ends));
        let minimised = is(&state, "_STATE_HIDDEN") || self.c.numbers(w, "WM_STATE").first() == Some(&3);
        let program = if class.is_empty() { file.clone() } else { class };
        Some(Window {
            id: w as u64,
            title,
            program,
            file,
            pid,
            rect,
            minimised,
            maximised: is(&state, "MAXIMIZED_VERT") && is(&state, "MAXIMIZED_HORZ"),
            front: w == front,
            blocked: false,
            popup: false,
            shell: is(&kind, "TYPE_DOCK") || is(&kind, "TYPE_DESKTOP"),
            raised: false,
            sealed: false,
        })
    }

    fn active(&mut self) -> u32 {
        let root = self.c.root;
        // With a second keyboard about, the hint may mean that one: what the
        // person's own keyboard goes to is asked of the server.
        let mut w = self.c.ask(43, 0, &[]).map(|r| le32(&r, 8)).unwrap_or(0);
        let all = self.c.numbers(root, "_NET_CLIENT_LIST");
        for _ in 0..32 {
            if w <= 1 || w == root || all.is_empty() {
                break;
            }
            if all.contains(&w) {
                return w;
            }
            w = self.c.family(w).map_or(0, |f| f.0);
        }
        let by_hint = self.c.numbers(root, "_NET_ACTIVE_WINDOW").first().copied().unwrap_or(0);
        if by_hint != 0 {
            return by_hint;
        }
        self.c.ask(43, 0, &[]).map(|r| le32(&r, 8)).unwrap_or(0)
    }

    /// Have the server tell what is drawn and which windows come and go.
    fn listen(&mut self) -> Option<(u8, u8, u32)> {
        let (op, event) = self.c.extension_at("DAMAGE").ok()??;
        self.c.ask(op, 0, &[1, 1]).ok()?;
        let root = self.c.root;
        // Its children and its properties.
        self.c.words(2, 0, &[root, 1 << 11, 1 << 19 | 1 << 22]).ok()?;
        let id = self.c.ids | 0x7001;
        // Of the root window that is all that can be seen: each place once
        // until it is taken note of.
        self.c.words(op, 1, &[id, root, 1]).ok()?;
        self.c.sync().ok()?;
        Some((op, event, id))
    }

    /// Group of the layout in use, and whether CapsLock is on.
    fn mode(&mut self) -> (usize, bool) {
        let state = self.c.ask(38, 0, &[self.c.root]).map(|r| le16(&r, 24)).unwrap_or(0);
        ((state >> 13 & 3) as usize, state & 2 != 0)
    }

    fn write(&mut self, text: &str) -> Result<()> {
        let (group, caps) = self.mode();
        let shift = key_for(&self.map, 0, 0xffe1).map(|k| k.0).ok_or("this keyboard has no Shift key")?;
        // Letters the layout does not have get a key that has none.
        let mut missing: Vec<u32> = Vec::new();
        for s in text.chars().map(letter) {
            if key_for(&self.map, group, s).is_none_or(|k| k.1 && self.flat) && !self.lent.iter().any(|(_, l)| *l == s) && !missing.contains(&s) {
                missing.push(s);
            }
        }
        let empty: Vec<u8> = self.map.iter().filter(|(_, s)| s.iter().all(|s| *s == 0)).map(|(c, _)| *c).collect();
        if empty.is_empty() && !missing.is_empty() {
            return Err("this keyboard has no key left for letters its layout does not have: type them with \"paste\":true".into());
        }
        for some in missing.chunks(empty.len().max(1)) {
            // The programs must have read what the keys wrote before.
            if self.lent.len() + some.len() > empty.len() {
                std::thread::sleep(Duration::from_millis(120));
                self.lent.clear();
            }
            for s in some {
                let Some(code) = empty.iter().find(|c| !self.lent.iter().any(|(l, _)| l == *c)).copied() else { break };
                self.lent.push((code, *s));
                self.owe();
                self.lend(code, *s)?;
            }
            self.c.sync()?;
            std::thread::sleep(Duration::from_millis(60));
            if missing.len() > empty.len() {
                // More than fit at once: these first.
                break;
            }
        }
        for (i, ch) in text.char_indices() {
            let s = letter(ch);
            let lent = self.lent.iter().find(|(_, l)| *l == s).map(|(c, _)| (*c, false));
            let Some((code, shifted)) = lent.or_else(|| key_for(&self.map, group, s).filter(|k| !(k.1 && self.flat))) else {
                // The rest, with other keys lent.
                self.c.sync()?;
                return self.write(&text[i..]);
            };
            let shifted = shifted != (caps && ch.is_alphabetic() && lent.is_none());
            if shifted {
                self.c.fake(self.xtest, 2, shift, 0, 0)?;
            }
            self.c.fake(self.xtest, 2, code, 0, 0)?;
            self.c.fake(self.xtest, 3, code, 0, 0)?;
            if shifted {
                self.c.fake(self.xtest, 3, shift, 0, 0)?;
            }
        }
        Ok(())
    }

    /// Have a key write this (0: nothing again).
    fn lend(&mut self, code: u8, sym: u32) -> Result<()> {
        self.lend_both(code, sym);
        self.c.words(100, 1, &[code as u32 | 2 << 8, sym, sym]).map(|_| ())
    }

    fn codes(&mut self, key: &str) -> Result<Vec<u8>> {
        let sym = keysym(key).ok_or_else(|| format!("X11 has no key \"{key}\""))?;
        let group = self.mode().0;
        let shift = key_for(&self.map, 0, 0xffe1).map(|k| k.0);
        // Alt Gr is known by two names, Super by two sides.
        let found = key_for(&self.map, group, sym).or_else(|| key_for(&self.map, 0, sym)).or_else(|| match key {
            "altgr" => key_for(&self.map, 0, 0xffea),
            "win" => key_for(&self.map, 0, 0xffec),
            _ => None,
        });
        match found {
            Some((code, true)) => Ok(shift.into_iter().chain([code]).collect()),
            Some((code, false)) => Ok(vec![code]),
            None => {
                let used: Vec<u8> = self.lent.iter().map(|l| l.0).collect();
                let code = self.map.iter().find(|(c, s)| s.iter().all(|s| *s == 0) && !used.contains(c)).map(|(c, _)| *c).ok_or_else(|| format!("key \"{key}\" is not on this keyboard"))?;
                self.lent.push((code, sym));
                self.owe();
                self.lend(code, sym)?;
                self.c.sync()?;
                std::thread::sleep(Duration::from_millis(60));
                Ok(vec![code])
            }
        }
    }

    /// The number of a button as the server counts them, for hands that have
    /// them the other way round.
    fn button(&mut self, logical: u8) -> u8 {
        let map = self.c.ask(117, 0, &[]).map(|r| r[32..32 + r[1] as usize].to_vec()).unwrap_or_default();
        map.iter().position(|b| *b == logical).map_or(logical, |i| i as u8 + 1)
    }
}

impl Desk for X11 {
    fn kind(&self) -> &'static str {
        "X11"
    }

    fn screens(&mut self) -> Result<Vec<Screen>> {
        let mut out = Vec::new();
        if let Some(op) = self.randr {
            if let Ok(r) = self.c.ask(op, 42, &[self.c.root, 1]) {
                let mut at = 32;
                for _ in 0..le32(&r, 12) {
                    if at + 24 > r.len() {
                        break;
                    }
                    let n = |i: usize| le16(&r, at + i) as i16 as i32;
                    let rect = Rect::new(n(8), n(10), n(12), n(14));
                    let (name, main) = (le32(&r, at), r[at + 4] != 0);
                    out.push(Screen { name: self.c.atom_name(name), rect, scale: 1.0, main });
                    at += 24 + le16(&r, at + 6) as usize * 4;
                }
            }
        }
        if out.is_empty() {
            out.push(Screen { name: self.display.clone(), rect: Rect::new(0, 0, self.c.width as i32, self.c.height as i32), scale: 1.0, main: true });
        }
        out.sort_by_key(|s| (!s.main, s.rect.x, s.rect.y));
        Ok(out)
    }

    fn windows(&mut self) -> Result<Vec<Window>> {
        let root = self.c.root;
        let front = self.active();
        let mut ids = self.c.numbers(root, "_NET_CLIENT_LIST_STACKING");
        if ids.is_empty() {
            ids = self.c.numbers(root, "_NET_CLIENT_LIST");
        }
        let managed = !ids.is_empty();
        self.hints.clear();
        if matches!(self.news, Some(Some(_))) {
            for w in &ids {
                if self.named.insert(*w) {
                    self.c.words(2, 0, &[*w, 1 << 11, 1 << 22])?;
                }
            }
        }
        let tops = self.c.family(root).ok_or("the X server does not list its windows")?.1;
        let mut out = Vec::new();
        let mut frames = Vec::new();
        for w in ids.iter().rev() {
            frames.push(self.top(*w));
            if let Some(mut one) = self.describe(*w, front) {
                // A dialog keeps the window it belongs to from being used.
                let modal = self.c.numbers(*w, "_NET_WM_STATE").into_iter().any(|a| self.c.atom_name(a) == "_NET_WM_STATE_MODAL");
                one.blocked = false;
                if modal {
                    if let Some(of) = self.c.numbers(*w, "WM_TRANSIENT_FOR").first().copied() {
                        frames.push(of | 0x8000_0000);
                    }
                }
                out.push(one);
            }
        }
        for w in &mut out {
            w.blocked = frames.contains(&(w.id as u32 | 0x8000_0000));
        }
        let mut loose = Vec::new();
        for w in tops.iter().rev().filter(|w| !frames.contains(w)) {
            let Ok(a) = self.c.ask(3, 0, &[*w]) else { continue };
            // Seen, not only for input.
            if a[26] != 2 || le16(&a, 12) != 1 {
                continue;
            }
            let Some(mut one) = self.describe(*w, front) else { continue };
            if one.rect.w < 8 || one.rect.h < 8 {
                continue;
            }
            if a[27] == 1 {
                let kind: Vec<String> = self.c.numbers(*w, "_NET_WM_WINDOW_TYPE").into_iter().map(|a| self.c.atom_name(a)).collect();
                if kind.iter().any(|k| k.ends_with("TOOLTIP") || k.ends_with("NOTIFICATION") || k.ends_with("DND")) || kind.is_empty() && one.program.is_empty() {
                    if !kind.is_empty() {
                        one.popup = true;
                        self.hints.push(one);
                    }
                    continue;
                }
                one.popup = true;
            } else if managed {
                continue;
            }
            loose.push(one);
        }
        loose.extend(out);
        Ok(loose)
    }

    fn tree(&mut self, window: u64, most: usize) -> Result<Tree> {
        let w = self.describe(window as u32, 0).ok_or("that window is closed")?;
        let bare = || Tree { nodes: vec![Node { id: format!("window|{window}"), role: "window".into(), name: w.title.clone(), rect: w.rect, ..Node::default() }], ..Tree::default() };
        let known = self.frames.get(&window).cloned();
        let Ok(at) = self.at() else { return Ok(bare()) };
        let frame = known.filter(|f| at.node(&format!("{}|{}", f.0, f.1)).is_some()).or_else(|| at.frame(w.pid, &w.title, w.rect));
        let Some(frame) = frame else { return Ok(bare()) };
        let tree = at.tree(&frame, most);
        self.frames.insert(window, frame);
        Ok(if tree.nodes.is_empty() { Tree { cut: tree.cut, ..bare() } } else { tree })
    }

    fn more(&mut self, window: u64, most: Duration) -> Result<usize> {
        let Some(frame) = self.frames.get(&window).cloned() else { return Ok(0) };
        Ok(self.at().map_or(0, |a| a.more(&frame, most)))
    }

    fn node(&mut self, id: &str) -> Result<Option<Node>> {
        Ok(self.at().ok().and_then(|a| a.node(id)))
    }

    fn under(&mut self, window: u64, x: i32, y: i32, until: &str) -> Result<Option<Vec<Node>>> {
        let Some(frame) = self.frames.get(&window).cloned() else { return Ok(None) };
        Ok(self.at().ok().and_then(|a| a.under(&frame, x, y, until)))
    }

    fn focus(&mut self) -> Result<Focus> {
        let window = self.active() as u64;
        if std::env::var_os("MECCHA_DESK_TEST").is_some() {
            let root = self.c.root;
            let (keys, hint) = (self.c.ask(43, 0, &[]).map(|r| le32(&r, 8)), self.c.numbers(root, "_NET_ACTIVE_WINDOW"));
            println!("    . the person's keys go to {keys:x?}, in use is {hint:x?}, taken for {window:x}");
        }
        let node = crate::sweep::focused(self, window);
        Ok(Focus { window, secret: node.as_ref().is_some_and(|n| n.secret), node })
    }

    fn act(&mut self, id: &str, act: &Act) -> Result<bool> {
        // What it brings up must not take the person's keyboard.
        if matches!(act, Act::Press | Act::Toggle | Act::Select | Act::Open(_)) && self.alone.is_none() {
            let bus = id.split('|').next().unwrap_or_default();
            let window = self.frames.iter().find(|(_, f)| f.0 == bus).map_or(0, |(w, _)| *w as u32);
            let _ = self.lend_own(window, true);
        }
        // The program's own keyboard may be elsewhere now than where the
        // second pointer clicked last.
        if matches!(act, Act::Press | Act::Toggle | Act::Select | Act::Open(_) | Act::Focus) {
            if let Some(s) = &mut self.second {
                s.clicked = None;
            }
        }
        match self.at() {
            Ok(a) => a.act(id, act),
            Err(_) => Ok(false),
        }
    }

    fn capture(&mut self, area: Rect) -> Result<Picture> {
        self.c.picture(area)
    }

    fn at(&mut self, x: i32, y: i32) -> Result<Option<u64>> {
        let top = le32(&self.c.ask(40, 0, &[self.c.root, self.c.root, x as u16 as u32 | (y as u16 as u32) << 16])?, 8);
        if top == 0 {
            return Ok(None);
        }
        // The program's window in the frame around it.
        let root = self.c.root;
        for w in self.c.numbers(root, "_NET_CLIENT_LIST") {
            if w == top || self.top(w) == top {
                return Ok(Some(w as u64));
            }
        }
        Ok(Some(top as u64))
    }

    fn pointer(&mut self) -> Result<Pointer> {
        let r = self.c.ask(38, 0, &[self.c.root])?;
        let keys = self.c.ask(44, 0, &[])?;
        let esc = key_for(&self.map, 0, 0xff1b).is_some_and(|(c, _)| keys[8 + c as usize / 8] >> (c % 8) & 1 == 1);
        Ok(Pointer { x: le16(&r, 16) as i16 as i32, y: le16(&r, 18) as i16 as i32, hidden: false, esc })
    }

    fn portrait(&mut self, window: u64) -> Result<Option<Picture>> {
        self.apart(window)
    }

    fn stirred(&mut self, most: Duration) -> Stirred {
        std::thread::sleep(most);
        if self.news.is_none() {
            self.news = Some(self.listen());
        }
        let Some(Some((op, event, id))) = self.news else { return Stirred::default() };
        // From here on it tells anew; and all it has told so far.
        if self.c.words(op, 3, &[id, 0, 0]).and_then(|_| self.c.sync()).is_err() {
            return Stirred::default();
        }
        let titles = ["_NET_WM_NAME", "WM_NAME", "_NET_WM_STATE", "WM_STATE", "_NET_CLIENT_LIST", "_NET_CLIENT_LIST_STACKING", "_NET_ACTIVE_WINDOW"].map(|n| self.c.atom(n).unwrap_or(0));
        let mut out = Stirred { told: true, ..Stirred::default() };
        for e in std::mem::take(&mut self.c.events) {
            match e[0] & 0x7f {
                k if k == event => {
                    let n = |at: usize| le16(&e, at) as i32;
                    out.places.push(Rect::new(n(16) as i16 as i32, n(18) as i16 as i32, n(20), n(22)));
                }
                // Made, gone, hidden, shown, given to another, moved.
                16..=19 | 21 | 22 | 26 => out.windows = true,
                28 => out.windows |= titles.contains(&le32(&e, 8)),
                _ => {}
            }
        }
        out
    }

    fn notices(&mut self) -> Result<Vec<Window>> {
        Ok(self.hints.clone())
    }

    fn person(&mut self) -> Result<Person> {
        if self.is_sole() {
            return Ok(Person::NOBODY);
        }
        self.now()
    }

    fn takes(&mut self, window: u64, node: Option<&str>, step: &Step) -> Result<Sent> {
        #[cfg(target_os = "linux")]
        if self.is_sole() {
            return self.takes_alone(window, node, step);
        }
        self.would_take(window, node, step)
    }

    fn deliver(&mut self, window: u64, _: Option<&str>, steps: &[Step]) -> Result<()> {
        #[cfg(target_os = "linux")]
        if self.is_sole() {
            return self.alone_in(window, steps);
        }
        self.hand(window, steps)
    }

    fn cursor(&mut self, at: Option<(i32, i32)>, window: u64) {
        self.draw(at, window);
    }

    fn input(&mut self, steps: &[Step]) -> Result<()> {
        let op = self.xtest;
        for s in steps {
            match s {
                Step::Move { x, y } => {
                    let (x, y) = ((*x).clamp(0, self.c.width as i32 - 1), (*y).clamp(0, self.c.height as i32 - 1));
                    self.c.fake(op, 6, 0, x as i16, y as i16)?;
                }
                Step::MoveBy { x, y } => self.c.fake(op, 6, 1, *x as i16, *y as i16)?,
                Step::Down { button, .. } | Step::Up { button, .. } => {
                    let b = self.button(match button {
                        Button::Left => 1,
                        Button::Middle => 2,
                        Button::Right => 3,
                    });
                    let down = matches!(s, Step::Down { .. });
                    self.down.retain(|d| *d != b);
                    if down {
                        self.down.push(b);
                        self.owe();
                    }
                    self.c.fake(op, if down { 4 } else { 5 }, b, 0, 0)?;
                }
                Step::Wheel { down, right } => {
                    for (n, back, on) in [(*down, 4, 5), (*right, 6, 7)] {
                        for _ in 0..n.unsigned_abs() {
                            let b = if n < 0 { back } else { on };
                            self.c.fake(op, 4, b, 0, 0)?;
                            self.c.fake(op, 5, b, 0, 0)?;
                        }
                    }
                }
                Step::Press { key } => {
                    let codes = self.codes(key)?;
                    self.let_later();
                    self.held.push((key.clone(), codes.clone()));
                    self.owe();
                    for c in &codes {
                        self.c.fake(op, 2, *c, 0, 0)?;
                    }
                }
                Step::Let { key } => {
                    if let Some(i) = self.held.iter().position(|(k, _)| k == key) {
                        for c in self.held.remove(i).1.iter().rev() {
                            self.let_one(*c)?;
                        }
                    }
                }
                Step::Text { text } => self.write(text)?,
            }
        }
        self.owe();
        self.c.sync()
    }

    fn window(&mut self, id: u64, what: WindowDo) -> Result<()> {
        let w = id as u32;
        let now = self.describe(w, 0).ok_or("that window is closed")?;
        let root = self.c.root;
        let managed = !self.c.numbers(root, "_NET_SUPPORTING_WM_CHECK").is_empty();
        let (upright, across) = (self.c.atom("_NET_WM_STATE_MAXIMIZED_VERT")?, self.c.atom("_NET_WM_STATE_MAXIMIZED_HORZ")?);
        match what {
            WindowDo::Focus if managed && self.is_sole() => {
                self.c.message(w, "_NET_ACTIVE_WINDOW", [2, 0, 0, 0, 0])?;
                let end = Instant::now() + Duration::from_millis(300);
                // A dialog of it may have it instead.
                while !self.c.numbers(root, "_NET_ACTIVE_WINDOW").first().is_some_and(|f| *f == w || self.c.numbers(*f, "WM_TRANSIENT_FOR").contains(&w)) && Instant::now() < end {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            WindowDo::Focus if managed => {
                // What the window manager does is for the person's keyboard.
                self.take_back()?;
                self.leave()?;
                let front = self.active();
                let hinted = |x: &mut Self| x.c.numbers(root, "_NET_ACTIVE_WINDOW").first().copied();
                if front == w {
                    if hinted(self).is_none_or(|h| h == w) {
                        return Ok(());
                    }
                    // The keys go there, but neither the window manager nor
                    // the program took note of it, and some programs drop keys
                    // then. Coming from elsewhere it is told to both.
                    self.c.words(42, 0, &[0, 0])?;
                    self.c.sync()?;
                    std::thread::sleep(Duration::from_millis(20));
                }
                // As a taskbar asks: the person wants it.
                self.c.message(w, "_NET_ACTIVE_WINDOW", [2, 0, front, 0, 0])?;
                if front == w {
                    self.c.sync()?;
                    for _ in 0..30 {
                        if hinted(self) == Some(w) && self.active() == w {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(10));
                    }
                }
            }
            WindowDo::Focus => {
                self.c.words(12, 0, &[w, 64, 0])?;
                self.c.words(42, 1, &[w, 0])?;
            }
            WindowDo::Move { x, y } => {
                let shadow = self.c.numbers(w, "_GTK_FRAME_EXTENTS");
                let (l, t) = if let [l, _, t, _] = shadow[..] { (l as i32, t as i32) } else { (0, 0) };
                self.c.words(12, 0, &[w, 3, (x - l) as u32, (y - t) as u32])?;
            }
            WindowDo::Size { w: wide, h: high } => {
                let inner = self.c.place(w).ok_or("that window is closed")?;
                let (dw, dh) = (inner.w - now.rect.w, inner.h - now.rect.h);
                self.c.words(12, 0, &[w, 12, (wide + dw).max(1) as u32, (high + dh).max(1) as u32])?;
            }
            WindowDo::Minimise => self.c.message(w, "WM_CHANGE_STATE", [3, 0, 0, 0, 0])?,
            WindowDo::Maximise => self.c.message(w, "_NET_WM_STATE", [1, upright, across, 2, 0])?,
            WindowDo::Restore => {
                self.c.message(w, "_NET_WM_STATE", [0, upright, across, 2, 0])?;
                self.c.message(w, "_NET_ACTIVE_WINDOW", [2, 0, 0, 0, 0])?;
            }
            WindowDo::Behind { id } if managed => self.c.message(w, "_NET_RESTACK_WINDOW", [2, id as u32, 1, 0, 0])?,
            WindowDo::Behind { id } => {
                self.c.words(12, 0, &[w, 96, id as u32, 1])?;
            }
            WindowDo::Close if managed => self.c.message(w, "_NET_CLOSE_WINDOW", [0, 2, 0, 0, 0])?,
            WindowDo::Close => {
                self.c.words(113, 0, &[w])?;
            }
        }
        self.c.sync()
    }

    fn open(&mut self, name: &str, args: &[String]) -> Result<()> {
        // Programs look for whoever reads controls while they start.
        let _ = self.at();
        #[cfg(target_os = "linux")]
        if let Some(place) = &self.sole {
            return place.open(name, args);
        }
        nix::open(name, args)
    }

    fn clipboard(&mut self) -> Result<String> {
        let mut c = self.again()?;
        let me = c.hidden()?;
        let (board, kind, to, slow) = (c.atom("CLIPBOARD")?, c.atom("UTF8_STRING")?, c.atom("MECCHA_CLIP")?, c.atom("INCR")?);
        if le32(&c.ask(23, 0, &[board])?, 8) == 0 {
            return Ok(String::new());
        }
        c.words(24, 0, &[me, board, kind, to, 0])?;
        let end = Instant::now() + Duration::from_secs(3);
        let told = loop {
            c.sync()?;
            if let Some(e) = c.events.iter().find(|e| e[0] & 0x7f == 31) {
                break le32(e, 20) != 0;
            }
            if Instant::now() > end {
                return Err("the program that holds the clipboard does not answer".into());
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        if !told {
            return Ok(String::new());
        }
        let (is, mut data) = c.take(me, to, true).unwrap_or_default();
        if is == slow {
            // In pieces: each comes when the one before was taken.
            data.clear();
            while Instant::now() < end + Duration::from_secs(10) {
                match c.take(me, to, true) {
                    Some((_, part)) if part.is_empty() => break,
                    Some((_, part)) => data.extend(part),
                    None => std::thread::sleep(Duration::from_millis(3)),
                }
            }
        }
        Ok(String::from_utf8_lossy(&data).replace("\r\n", "\n"))
    }

    fn set_clipboard(&mut self, text: &str) -> Result<()> {
        let mut c = self.again()?;
        let me = c.hidden()?;
        let board = c.atom("CLIPBOARD")?;
        c.words(22, 0, &[me, board, 0])?;
        if le32(&c.ask(23, 0, &[board])?, 8) != me {
            return Err("another program keeps the clipboard to itself".into());
        }
        let text = text.as_bytes().to_vec();
        std::thread::Builder::new().name("clipboard".into()).spawn(move || serve(c, board, text)).map_err(|e| e.to_string())?;
        Ok(())
    }

    fn own(&mut self) -> Vec<u32> {
        self.own.clone()
    }

    fn closed(&mut self) -> Option<String> {
        if self.is_sole() {
            return None;
        }
        if self.lock.0.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
            self.lock = (Some(Instant::now()), Atspi::locked());
        }
        self.lock.1.then(|| "the screen is locked".into())
    }

    fn beside(&self) -> bool {
        self.alone.is_none() || self.is_sole()
    }

    fn sole(&self) -> Option<bool> {
        self.is_sole().then_some(true)
    }

    /// While a menu or a list is open here, every key goes to it. One that a
    /// second keyboard opens takes only that one's.
    fn grabs(&mut self, id: &str) -> Result<bool> {
        Ok(self.alone.is_some() && !self.is_sole() && self.node(id)?.is_some_and(|n| matches!(n.role.as_str(), "combo box" | "menu") || n.role == "menu item" && n.open.is_some()))
    }

    fn release(&mut self) {
        self.let_all_go();
        if self.second.is_some() {
            self.swap();
            self.let_all_go();
            self.swap();
            self.mend_all();
        }
        self.owe();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_and_keys_are_found_on_the_layout() {
        let map = vec![(38u8, vec![0x61, 0x41, 0x6c1, 0x6e1]), (10, vec![0x31, 0x21, 0x31, 0x21]), (50, vec![0xffe1, 0]), (9, vec![0xff1b, 0])];
        assert_eq!(key_for(&map, 0, 'a' as u32), Some((38, false)));
        assert_eq!(key_for(&map, 0, 'A' as u32), Some((38, true)));
        assert_eq!(key_for(&map, 0, '!' as u32), Some((10, true)));
        assert_eq!(key_for(&map, 1, 'a' as u32), None, "in the other alphabet the key writes something else");
        assert_eq!(key_for(&map, 1, keysym("esc").unwrap()), Some((9, false)));
        assert_eq!(key_for(&map, 0, letter('語')), None);
        assert_eq!((keysym("f5"), keysym("num3"), keysym("ü"), keysym("nonsense")), (Some(0xffc2), Some(0xffb3), Some(0xfc), None));
        assert_eq!(parse_display(":1.0"), Ok((String::new(), 1)));
    }
}
