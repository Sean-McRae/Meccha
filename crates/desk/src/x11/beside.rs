//! A second pointer and keyboard of Meccha's own (XInput 2), beside those of
//! the person: a real one that every program takes, with a focus of its own.
//! Where the window is covered, whatever lies over it lets this one pointer
//! through at that one spot for that one moment.

use super::*;
use crate::{sprite, Person, Sent};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

/// Why there is none on the person's desktop: programs built on Chromium (Chrome,
/// Electron) before the end of 2026 heed one keyboard only, the one made last.
/// With a second one there the person could no longer write in them, and
/// taking it away ends GTK programs.
pub(super) const NONE: &str = "a second keyboard would take the person's from some programs";

/// What they are called. They are never taken away again: programs of the
/// person's ask about a pointer they have just seen, and GTK ends the whole
/// program when the server no longer knows it. At rest it shows nothing, holds
/// nothing and is in the last corner; the next Meccha takes it up.
const NAME: &str = "Meccha";

/// When the person last touched mouse or keyboard, told by the X server.
pub(super) struct Heard {
    base: Instant,
    last: Arc<AtomicU64>,
    /// The same for a mouse button.
    pressed: Arc<AtomicU64>,
    /// The two devices of Meccha's own, which do not count.
    ours: Arc<AtomicU32>,
    works: Arc<AtomicBool>,
    pub(super) sent: Arc<Ours>,
}

/// What Meccha does with the person's mouse and keyboard (XTEST), and when
/// they did something themselves: that comes from another device, or while
/// Meccha did nothing. Never what it was.
pub(super) struct Ours {
    base: Instant,
    /// Milliseconds from `base` on; 0: never.
    at: AtomicU64,
    theirs: AtomicU64,
    /// The keys it holds, which the server repeats, and of them those that
    /// the person holds as well.
    pub(super) keys: crate::keys::Both,
}

impl Ours {
    fn now(&self) -> u64 {
        self.base.elapsed().as_millis() as u64 + 1
    }

    pub(super) fn sends(&self, kind: u8, detail: u8) {
        self.at.store(self.now(), Ordering::Relaxed);
        match kind {
            2 => self.keys.holds(detail),
            3 => drop(self.keys.lets(detail)),
            _ => {}
        }
    }

    /// An event of this kind came: 13 and 14 keys, 15 and 16 buttons, 17 the
    /// pointer; `xtest`: by the way that Meccha uses.
    fn came(&self, kind: u16, detail: u8, xtest: bool) {
        let at = self.at.load(Ordering::Relaxed);
        let held = matches!(kind, 13 | 14) && self.keys.is_held(detail);
        if matches!(kind, 13 | 14) && !xtest {
            self.keys.came(detail, kind == 13);
        }
        if !(xtest && (held || at > 0 && self.now() < at + 100)) {
            self.theirs.store(self.now(), Ordering::Relaxed);
        }
    }

    fn theirs(&self) -> Option<u64> {
        Some(self.theirs.load(Ordering::Relaxed)).filter(|t| *t > 0).map(|t| self.now().saturating_sub(t))
    }
}

/// The devices what is sent by XTEST comes from.
fn by_xtest(c: &mut Conn, xinput: u8) -> Result<Vec<u16>> {
    let r = c.ask(xinput, 48, &[0])?;
    let mut out = Vec::new();
    let mut at = 32;
    for _ in 0..le16(&r, 8) {
        if at + 12 > r.len() {
            break;
        }
        let (id, classes, name) = (le16(&r, at), le16(&r, at + 6), le16(&r, at + 8) as usize);
        at += 12;
        if String::from_utf8_lossy(r.get(at..at + name).unwrap_or_default()).contains("XTEST") {
            out.push(id);
        }
        at += name + pad(name);
        for _ in 0..classes {
            if at + 4 > r.len() {
                break;
            }
            at += (le16(&r, at + 2) as usize).max(1) * 4;
        }
    }
    Ok(out)
}

pub(super) struct Second {
    /// While it is not in use: its connection, on which every plain request
    /// means the second pointer and keyboard. In use: that of the person's.
    c: Conn,
    xinput: u8,
    pointer: u16,
    keyboard: u16,
    held: Vec<(String, Vec<u8>)>,
    down: Vec<u8>,
    lent: Vec<(u8, u32)>,
    at: (i32, i32),
    /// The window its keyboard goes to.
    focus: u32,
    /// Its pictures, from the whole fox to none, and an empty one, and the
    /// windows that were told. None of them moves by itself: X servers have
    /// fallen over the timer of such a picture.
    looks: Option<(Vec<u32>, u32)>,
    told: Vec<u32>,
    /// Where it was shown last, over which window, since when, and how much
    /// of the fox is gone.
    shown: Option<(i32, i32)>,
    over: Option<u32>,
    still: Instant,
    gone: usize,
    /// Where it last clicked, and in which window.
    pub(super) clicked: Option<(u32, i32, i32)>,
    /// Who takes this pointer for the person's now, by a window of theirs and
    /// with what they had before, and since when.
    guests: Vec<(u32, u16)>,
    since: Instant,
    /// What lets its clicks through while a button is down, with the shape it
    /// had: a button that sees the pointer leave is not pressed.
    holes: Vec<Hole>,
}

/// A window and what of it took the mouse before; none: all of it.
type Hole = (u32, Option<Vec<u32>>);

/// How long the doings of the window manager and of the program are kept from
/// the person's keyboard: a click or a dialog that comes up would take it.
const LENT: Duration = Duration::from_millis(300);

/// Whom a program took before for the person's pointer. None was chosen, or
/// two windows are of one program: the server's first pointer is always 2.
fn first(theirs: u16, ours: u16) -> u16 {
    if theirs == 0 || theirs == ours { 2 } else { theirs }
}

/// Every master pointer, with the keyboard that goes with it and its name.
fn pointers(c: &mut Conn, xinput: u8) -> Result<Vec<(u16, u16, String)>> {
    let r = c.ask(xinput, 48, &[1])?;
    let mut out = Vec::new();
    let mut at = 32;
    for _ in 0..le16(&r, 8) {
        if at + 12 > r.len() {
            break;
        }
        let (id, kind, with, classes, name) = (le16(&r, at), le16(&r, at + 2), le16(&r, at + 4), le16(&r, at + 6), le16(&r, at + 8) as usize);
        at += 12;
        if kind == 1 {
            out.push((id, with, String::from_utf8_lossy(r.get(at..at + name).unwrap_or_default()).into_owned()));
        }
        at += name + pad(name);
        for _ in 0..classes {
            if at + 4 > r.len() {
                break;
            }
            at += (le16(&r, at + 2) as usize).max(1) * 4;
        }
    }
    Ok(out)
}

/// A pointer picture of these pixels.
fn picture(c: &mut Conn, render: u8, format: u32, first: u32, size: usize, bits: &[u8], tip: u32) -> Result<u32> {
    let (pixmap, gc, pic, cursor) = (c.ids | first, c.ids | (first + 1), c.ids | (first + 2), c.ids | (first + 3));
    let extent = size as u32 | (size as u32) << 16;
    c.words(53, 32, &[pixmap, c.root, extent])?;
    c.words(55, 0, &[gc, pixmap, 0])?;
    let mut req = vec![72, 2];
    req.extend((6 + bits.len() as u16 / 4).to_le_bytes());
    for n in [pixmap, gc, extent, 0, 32 << 8] {
        req.extend(n.to_le_bytes());
    }
    req.extend(bits);
    c.send(&req)?;
    c.words(render, 4, &[pic, pixmap, format, 0])?;
    c.words(render, 27, &[cursor, pic, tip | tip << 16])?;
    c.words(render, 7, &[pic])?;
    c.words(60, 0, &[gc])?;
    c.words(54, 0, &[pixmap])?;
    c.sync()?;
    Ok(cursor)
}

/// How many steps of the fox are gone after so long.
fn gone(still: Duration) -> usize {
    ((1.0 - sprite::fox(still, false)) * sprite::STEPS as f64).round() as usize
}

/// Whether this pointer is nobody's, and from now on this connection's: as
/// the owner of a selection, which ends with the connection.
fn claim(c: &mut Conn, pointer: u16) -> Result<bool> {
    let name = c.atom(&format!("_MECCHA_POINTER_{pointer}"))?;
    if le32(&c.ask(23, 0, &[name])?, 8) != 0 {
        return Ok(false);
    }
    let me = c.hidden()?;
    c.words(22, 0, &[me, name, 0])?;
    c.sync()?;
    Ok(true)
}

/// A pointer and its keyboard: one that an earlier Meccha left, else a new
/// one.
fn own_pointer(c: &mut Conn, xinput: u8) -> Result<(u16, u16)> {
    let had = pointers(c, xinput)?;
    for (id, keyboard, _) in had.iter().filter(|p| p.2.starts_with(NAME)) {
        if claim(c, *id)? {
            return Ok((*id, *keyboard));
        }
    }
    let mut req = vec![xinput, 43, 6, 0, 1, 0, 0, 0];
    req.extend([1, 0, 4, 0, NAME.len() as u8, 0, 1, 1]);
    req.extend(NAME.as_bytes());
    req.extend([0, 0]);
    c.send(&req)?;
    c.sync()?;
    let (id, keyboard, _) = pointers(c, xinput)?.into_iter().find(|p| p.2.starts_with(NAME) && !had.iter().any(|h| h.0 == p.0)).ok_or("the X server gives no second pointer")?;
    claim(c, id)?;
    Ok((id, keyboard))
}

/// The requests that put it to rest, on a connection that means it: this
/// picture of nothing over all these windows, its keyboard nowhere.
fn rests(c: &Conn, (xtest, xinput): (u8, u8), (pointer, keyboard): (u16, u16), none: Option<u32>, told: &[u32]) -> Vec<u8> {
    let mut out = Vec::new();
    for (none, w) in none.iter().flat_map(|n| told.iter().chain([&c.root]).map(move |w| (*n, *w))) {
        out.extend(request(xinput, 42, &[w, none, pointer as u32]));
    }
    out.extend(faked(xtest, 6, 0, c.width as i16 - 1, c.height as i16 - 1, c.root));
    out.extend(request(xinput, 49, &[0, 0, keyboard as u32]));
    out
}

/// The request that closes a hole.
fn closed(shape: u8, (window, was): &Hole) -> Vec<u8> {
    match was {
        None => request(shape, 2, &[2 << 8, *window, 0, 0]),
        Some(all) => request(shape, 1, &[&[2 << 8, *window, 0][..], all].concat()),
    }
}

/// How pictures of pointers are made here: the extension and its format.
fn painter(c: &mut Conn) -> Result<(u8, u32)> {
    let render = c.extension("RENDER")?.ok_or("no RENDER")?;
    c.ask(render, 0, &[0, 11])?;
    let r = c.ask(render, 1, &[])?;
    let format = (0..le32(&r, 8) as usize).map(|i| 32 + i * 28).find(|at| r.len() >= at + 28 && r[at + 4] == 1 && r[at + 5] == 32 && le16(&r, at + 8) == 16 && le16(&r, at + 20) == 24 && le16(&r, at + 22) == 255).map(|at| le32(&r, at)).ok_or("no colors with cover")?;
    Ok((render, format))
}

/// A picture of nothing.
fn nothing(c: &mut Conn) -> Result<u32> {
    let (render, format) = painter(c)?;
    picture(c, render, format, 8, 1, &[0; 4], 0)
}

fn looks(c: &mut Conn) -> Result<(Vec<u32>, u32)> {
    let (render, format) = painter(c)?;
    // The desktop's own word for how fine the screen is.
    let root = c.root;
    let dots = c.text(root, "RESOURCE_MANAGER").lines().find_map(|l| l.strip_prefix("Xft.dpi:")?.trim().parse::<f64>().ok()).unwrap_or(96.0);
    let scale = (dots / 96.0).clamp(1.0, 4.0) * sprite::larger();
    let sprite = sprite::Sprite::new(scale);
    let none = nothing(c)?;
    let mut frames = Vec::new();
    for left in (0..=sprite::STEPS).rev() {
        let bits = sprite.with(left as f64 / sprite::STEPS as f64);
        let one = picture(c, render, format, 32 + left * 4, sprite.size, &bits, (sprite::TIP * scale) as u32)?;
        frames.push(one);
    }
    Ok((frames, none))
}

impl Second {
    fn open(display: &str) -> Result<Second> {
        let mut c = Conn::open(display)?;
        let xinput = c.extension("XInputExtension")?.ok_or("the X server has no XInput extension")?;
        c.ask(xinput, 47, &[2])?;
        let (pointer, keyboard) = own_pointer(&mut c, xinput)?;
        // From here on this connection means them.
        c.words(xinput, 44, &[0, pointer as u32])?;
        c.sync()?;
        c.events.clear();
        let looks = looks(&mut c).ok();
        Ok(Second { c, xinput, pointer, keyboard, held: Vec::new(), down: Vec::new(), lent: Vec::new(), at: (0, 0), focus: 0, looks, told: Vec::new(), shown: None, over: None, still: Instant::now(), gone: 0, clicked: None, guests: Vec::new(), since: Instant::now(), holes: Vec::new() })
    }

    /// Show it, or not, wherever it has been and over this window.
    fn show(&mut self, over: Option<u32>) {
        let Some((seen, none)) = &self.looks else { return };
        if over.is_some() && self.shown != Some(self.at) {
            self.still = Instant::now();
        }
        self.shown = over.map(|_| self.at);
        self.over = over;
        self.gone = gone(self.still.elapsed()).min(seen.len() - 1);
        let cursor = if over.is_some() { seen[self.gone] } else { *none };
        let root = self.c.root;
        for w in [Some(root), over].into_iter().flatten() {
            if !self.told.contains(&w) {
                self.told.push(w);
            }
        }
        for w in self.told.clone() {
            let _ = self.c.words(self.xinput, 42, &[w, cursor, self.pointer as u32]);
        }
        // Windows close: what is said of them then is an error nobody needs.
        let _ = self.c.sync();
        if over.is_none() {
            self.told.clear();
        }
    }

    /// The fox goes while the pointer is still.
    fn fade(&mut self) {
        if self.over.is_some() && self.gone != gone(self.still.elapsed()) {
            self.show(self.over);
        }
    }

    /// Meccha is done: the person's pointer is the only one to be seen.
    pub(super) fn end(&mut self, xtest: u8) {
        let all = rests(&self.c, (xtest, self.xinput), (self.pointer, self.keyboard), self.looks.as_ref().map(|l| l.1), &self.told);
        let _ = self.c.stream.write_all(&all);
        // What was asked is no longer counted: nothing is after this.
        let _ = self.c.stream.write_all(&request(43, 0, &[]));
        let mut answer = [0u8; 32];
        while self.c.stream.read_exact(&mut answer).is_ok() && answer[0] != 1 {}
    }
}

impl Heard {
    /// `idle`: for how many milliseconds nobody had touched them before.
    pub(super) fn listen(display: &str, idle: u64) -> Heard {
        let now = Instant::now();
        let h = Heard { base: now.checked_sub(Duration::from_millis(idle)).unwrap_or(now), last: Arc::default(), pressed: Arc::default(), ours: Arc::default(), works: Arc::default(), sent: Arc::new(Ours { base: now, at: AtomicU64::new(0), theirs: AtomicU64::new(0), keys: Default::default() }) };
        let (base, last, pressed, ours, works, display) = (h.base, h.last.clone(), h.pressed.clone(), h.ours.clone(), h.works.clone(), display.to_string());
        let sent = h.sent.clone();
        let _ = std::thread::Builder::new().name("desk-person".into()).spawn(move || {
            let begin = || -> Result<(Conn, Vec<u16>)> {
                let mut c = Conn::open(&display)?;
                let x = c.extension("XInputExtension")?.ok_or("no XInput")?;
                c.ask(x, 47, &[2])?;
                let xtest = by_xtest(&mut c, x)?;
                // Every key, button and movement of the masters, raw.
                c.words(x, 46, &[c.root, 1, 1 | 1 << 16, 0b11_1110 << 12])?;
                c.sync()?;
                Ok((c, xtest))
            };
            let Ok((mut c, xtest)) = begin() else { return };
            works.store(true, Ordering::Relaxed);
            loop {
                let mut e = [0u8; 32];
                if c.stream.read_exact(&mut e).is_err() {
                    works.store(false, Ordering::Relaxed);
                    return;
                }
                if e[0] & 0x7f == 35 {
                    let mut more = vec![0u8; le32(&e, 4) as usize * 4];
                    if c.stream.read_exact(&mut more).is_err() {
                        continue;
                    }
                    let (who, ours) = (le16(&e, 10) as u32, ours.load(Ordering::Relaxed));
                    if who != ours & 0xffff && who != ours >> 16 {
                        let now = base.elapsed().as_millis() as u64;
                        last.store(now, Ordering::Relaxed);
                        sent.came(le16(&e, 8), e[16], xtest.contains(&le16(&e, 20)));
                        // Not the wheel, whose notches are buttons too.
                        if le16(&e, 8) == 15 && le32(&e, 16) <= 3 {
                            pressed.store(now, Ordering::Relaxed);
                        }
                    }
                }
            }
        });
        h
    }

    /// For how long nothing was touched, and no button was pressed.
    fn idle(&self) -> Option<(u64, u64)> {
        let since = |t: &AtomicU64| (self.base.elapsed().as_millis() as u64).saturating_sub(t.load(Ordering::Relaxed));
        self.works.load(Ordering::Relaxed).then(|| (since(&self.last), since(&self.pressed)))
    }
}

impl X11 {
    pub(super) fn now(&mut self) -> Result<Person> {
        if self.heard.is_none() {
            // The server knows since when nobody was at work (XScreenSaver).
            let saver = self.c.extension("MIT-SCREEN-SAVER")?;
            let root = self.c.root;
            let idle = saver.and_then(|op| self.c.ask(op, 1, &[root]).ok()).filter(|r| r.len() >= 16).map_or(0, |r| le32(&r, 12));
            let heard = Heard::listen(&self.display, idle as u64);
            self.c.sent = Some(heard.sent.clone());
            self.heard = Some(heard);
        }
        if self.second.as_ref().is_some_and(|s| !s.guests.is_empty() && s.since.elapsed() > LENT) {
            self.take_back()?;
        }
        if let Some(s) = &mut self.second {
            s.fade();
        }
        let window = self.active() as u64;
        let keys = self.c.ask(44, 0, &[])?;
        let down = |sym: u32| self.map.iter().any(|(c, s)| s.first() == Some(&sym) && keys[8 + *c as usize / 8] >> (c % 8) & 1 == 1);
        let either = |a: u32| down(a) || down(a + 1);
        // Num, Scroll, Caps and Shift Lock are no keys that somebody holds.
        let lock = |code: u8| self.map.iter().any(|(c, s)| *c == code && matches!(s.first(), Some(0xff7f | 0xff14 | 0xffe5 | 0xffe6)));
        let key = (8..=255u8).any(|c| keys[8 + c as usize / 8] >> (c % 8) & 1 == 1 && !self.held.iter().any(|h| h.1.contains(&c)) && !lock(c));
        let still = self.heard.as_ref().and_then(Heard::idle);
        Ok(Person { window, idle: still.map(|s| s.0), pressed: still.map(|s| s.1), stop: down(0xff1b) && either(0xffe3) && (either(0xffe9) || either(0xffe7)) && either(0xffe1), key: Some(key), theirs: self.heard.as_ref().and_then(|h| h.sent.theirs()) })
    }

    fn second(&mut self) -> Result<&mut Second> {
        if let Some(why) = &self.alone {
            return Err(why.clone());
        }
        if self.second.is_none() {
            let mut s = Second::open(&self.display).inspect_err(|e| self.alone = Some(e.clone()))?;
            // The layout the person writes with, not the server's first one.
            if s.c.keymap()? != self.map {
                let per = self.map.first().map_or(0, |m| m.1.len());
                let mut req = vec![100, self.map.len() as u8];
                req.extend((2 + (self.map.len() * per) as u16).to_le_bytes());
                req.extend([s.c.min_keycode, per as u8, 0, 0]);
                self.map.iter().flat_map(|m| &m.1).for_each(|sym| req.extend(sym.to_le_bytes()));
                s.c.send(&req)?;
                s.c.sync()?;
            }
            if let Some(h) = &self.heard {
                h.ours.store(s.pointer as u32 | (s.keyboard as u32) << 16, Ordering::Relaxed);
            }
            self.second = Some(s);
            self.owe();
        }
        self.second.as_mut().ok_or_else(|| "no second pointer".into())
    }

    /// Tell the one who outlives Meccha what has to be put right if it is
    /// killed now: said before it is done, so that nothing is ever missing.
    pub(super) fn owe(&mut self) {
        // Nobody else would be left with it: that screen goes with Meccha.
        if self.is_sole() {
            return;
        }
        let mut out: Vec<u8> = Vec::new();
        let (held, down) = match &self.second {
            Some(s) if self.turned => (&s.held, &s.down),
            _ => (&self.held, &self.down),
        };
        for code in held.iter().rev().flat_map(|(_, codes)| codes.iter().rev()) {
            out.extend(faked(self.xtest, 3, *code, 0, 0, 0));
        }
        for button in down {
            out.extend(faked(self.xtest, 5, *button, 0, 0, 0));
        }
        for (code, _) in self.lent.iter().chain(self.second.iter().flat_map(|s| &s.lent)) {
            out.extend(request(100, 1, &[*code as u32 | 2 << 8, 0, 0]));
        }
        if let Some(s) = &self.second {
            self.shape.iter().flat_map(|op| s.holes.iter().rev().map(move |h| closed(*op, h))).for_each(|r| out.extend(r));
            for (w, theirs) in &s.guests {
                out.extend(request(s.xinput, 44, &[*w, first(*theirs, s.pointer) as u32]));
            }
        }
        if !out.is_empty() || self.second.is_some() {
            if self.keeper.is_none() {
                // It has a picture of its own: Meccha's go with Meccha.
                self.keeper = Some(Conn::open(&self.display).and_then(|mut c| {
                    let none = nothing(&mut c).ok();
                    keeper::Keeper::new(c).map(|k| (k, none))
                }));
            }
            if let (Some(s), Some(Ok((_, none)))) = (&self.second, &self.keeper) {
                // From here on it speaks for the second pointer.
                out.extend(request(s.xinput, 44, &[0, s.pointer as u32]));
                let (held, down) = if self.turned { (&self.held, &self.down) } else { (&s.held, &s.down) };
                for code in held.iter().rev().flat_map(|(_, codes)| codes.iter().rev()) {
                    out.extend(faked(self.xtest, 3, *code, 0, 0, 0));
                }
                for button in down {
                    out.extend(faked(self.xtest, 5, *button, 0, 0, 0));
                }
                out.extend(rests(&self.c, (self.xtest, s.xinput), (s.pointer, s.keyboard), *none, &s.told));
            }
            // With an answer: then the server has read it all.
            out.extend(request(43, 0, &[]));
        }
        if let Some(Ok((k, _))) = &mut self.keeper {
            k.owes(out);
        }
    }

    /// Have every plain request mean the second pointer and keyboard, or the
    /// person's again.
    pub(super) fn swap(&mut self) {
        if let Some(s) = &mut self.second {
            self.turned = !self.turned;
            std::mem::swap(&mut self.c, &mut s.c);
            std::mem::swap(&mut self.held, &mut s.held);
            std::mem::swap(&mut self.down, &mut s.down);
            std::mem::swap(&mut self.lent, &mut s.lent);
        }
    }

    /// The other connection's keyboard writes the same with a lent key: what a
    /// program thinks a key writes, it learns from only one of them.
    pub(super) fn lend_both(&mut self, code: u8, sym: u32) {
        if let Some(s) = &mut self.second {
            let _ = s.c.words(100, 1, &[code as u32 | 2 << 8, sym, sym]);
            let _ = s.c.sync();
        }
    }

    /// Whether something else lies over this place of a window.
    fn covered(&mut self, window: u64, x: i32, y: i32) -> bool {
        // A menu of the same program lies over its window rightly.
        !matches!(Desk::at(self, x, y), Ok(Some(w)) if w == window || w >> 21 == window >> 21)
    }

    pub(super) fn would_take(&mut self, window: u64, node: Option<&str>, step: &Step) -> Result<Sent> {
        if self.alone.is_some() || self.second().is_err() {
            return Ok(Sent::No);
        }
        let (at, busy, clicked) = self.second.as_ref().map(|s| (s.at, !s.held.is_empty(), s.clicked)).unwrap_or_default();
        Ok(match step {
            Step::MoveBy { .. } => Sent::No,
            Step::Move { .. } | Step::Down { .. } | Step::Up { .. } | Step::Wheel { .. } => {
                let (x, y) = if let Step::Move { x, y } = step { (*x, *y) } else { at };
                if self.shape.is_some() || !self.covered(window, x, y) { Sent::Yes } else { Sent::No }
            }
            Step::Text { .. } | Step::Press { .. } | Step::Let { .. } => {
                let letters = match step {
                    Step::Press { key } => key.chars().count() == 1 && !busy,
                    s => matches!(s, Step::Text { .. }),
                };
                if letters && node.is_none() && self.tree(window, 2_000).is_ok_and(|t| t.nodes.iter().any(|n| n.focused && n.secret)) {
                    return Err("the keyboard is in a password field, and only the person types there. Ask them to fill it in, then go on".into());
                }
                // Keys go to a window, and there to what has them: a click first.
                let there = |n: &Node| n.focused || clicked.is_some_and(|(w, x, y)| w as u64 == window && n.rect.holds(x, y));
                match node.map(|id| self.node(id)).transpose()?.flatten() {
                    Some(n) if !busy && !there(&n) => Sent::No,
                    _ => Sent::Yes,
                }
            }
        })
    }

    pub(super) fn hand(&mut self, window: u64, steps: &[Step]) -> Result<()> {
        self.second()?;
        let w = window as u32;
        for step in steps {
            match step {
                Step::Move { .. } | Step::Down { .. } | Step::Up { .. } | Step::Wheel { .. } => {
                    let Some(s) = &mut self.second else { break };
                    if let Step::Move { x, y } = step {
                        s.at = (*x, *y);
                    }
                    if let Step::Down { .. } = step {
                        s.clicked = Some((w, s.at.0, s.at.1));
                    }
                    let ((x, y), free) = (s.at, s.down.is_empty());
                    // A button that is down holds the window until it is let go.
                    if !free || !self.covered(window, x, y) {
                        let done = self.with_own(w, step);
                        self.mend_all();
                        done?;
                        continue;
                    }
                    if let Step::Move { .. } = step {
                        continue;
                    }
                    let done = self.pierce(window, x, y).and_then(|()| self.as_second(&Step::Move { x, y })).and_then(|()| self.with_own(w, step));
                    self.mend_all();
                    done?;
                }
                Step::MoveBy { .. } => return Err("a turn of the view needs the real mouse".into()),
                _ => {
                    self.lend_own(w, false)?;
                    if let Some(s) = self.second.as_mut().filter(|s| s.held.is_empty()) {
                        // Its keyboard goes there; the person's stays.
                        s.c.words(s.xinput, 49, &[w, 0, s.keyboard as u32])?;
                        s.c.sync()?;
                        if s.focus != w {
                            s.focus = w;
                            std::thread::sleep(Duration::from_millis(15));
                        }
                    }
                    // Qt goes by the person's Shift, whichever keyboard writes.
                    if let (Step::Text { .. }, Some(bus)) = (step, self.frames.get(&window).map(|f| f.0.clone())) {
                        self.flat = self.at.as_mut().is_some_and(|a| a.kit(&bus) == "Qt");
                    }
                    let done = self.as_second(step);
                    self.flat = false;
                    done?;
                }
            }
        }
        Ok(())
    }

    /// Let clicks through whatever lies over a place of a window: a hole of
    /// three pixels in what takes the mouse there, which nobody sees.
    fn pierce(&mut self, window: u64, x: i32, y: i32) -> Result<()> {
        let shape = self.shape.ok_or("the X server has no SHAPE extension")?;
        for _ in 0..40 {
            if !self.covered(window, x, y) {
                return Ok(());
            }
            let root = self.c.root;
            let over = le32(&self.c.ask(40, 0, &[root, root, x as u16 as u32 | (y as u16 as u32) << 16])?, 8);
            let Some(place) = self.c.place(over).filter(|_| over != 0) else { break };
            let r = self.c.ask(shape, 8, &[over, 2])?;
            let all: Vec<u32> = r[32..].chunks_exact(4).take(le32(&r, 8) as usize * 2).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
            // The whole window is what it is when nobody said otherwise.
            let whole = all.len() == 2 && (all[0] as u16 as i16) <= 0 && ((all[0] >> 16) as u16 as i16) <= 0 && (all[1] & 0xffff) as i32 >= place.w && (all[1] >> 16) as i32 >= place.h;
            if let Some(s) = &mut self.second {
                s.holes.push((over, (!whole).then_some(all)));
            }
            self.owe();
            let (hx, hy) = (x - place.x - 1, y - place.y - 1);
            self.c.words(shape, 1, &[3 | 2 << 8, over, 0, hx as u16 as u32 | (hy as u16 as u32) << 16, 3 | 3 << 16])?;
            self.c.sync()?;
        }
        Err("something lies over this place that lets nothing through".into())
    }

    /// Close them all, unless a button is still down.
    pub(super) fn mend_all(&mut self) {
        let holes = self.second.as_mut().filter(|s| s.down.is_empty()).map(|s| std::mem::take(&mut s.holes)).unwrap_or_default();
        // The latest first: one window may have been opened twice.
        for h in holes.into_iter().rev() {
            let _ = self.mend(h);
        }
        self.owe();
    }

    fn mend(&mut self, hole: Hole) -> Result<()> {
        let Some(shape) = self.shape else { return Ok(()) };
        self.c.send(&closed(shape, &hole))?;
        self.c.sync()
    }

    /// From now on, and for a moment, the program of this window, and the
    /// window manager when something is clicked, take the second pointer and
    /// keyboard for the person's: whatever they give the keyboard to does not
    /// get theirs, and Shift is the second one's.
    pub(super) fn lend_own(&mut self, window: u32, clicked: bool) -> Result<()> {
        self.second()?;
        let root = self.c.root;
        let manager = self.c.numbers(root, "_NET_SUPPORTING_WM_CHECK").first().copied();
        let Some(s) = &mut self.second else { return Ok(()) };
        for w in [manager.filter(|_| clicked), Some(window)].into_iter().flatten().filter(|w| *w != 0) {
            if s.guests.iter().any(|g| g.0 == w) {
                continue;
            }
            // A window that has closed meanwhile has nobody to tell.
            let Ok(theirs) = s.c.ask(s.xinput, 45, &[w]).map(|r| le16(&r, 10)) else { continue };
            s.c.words(s.xinput, 44, &[w, s.pointer as u32])?;
            s.guests.push((w, theirs));
        }
        let _ = s.c.sync();
        s.since = Instant::now();
        self.owe();
        Ok(())
    }

    /// They serve the person again, whose window is shown as the one in use.
    pub(super) fn take_back(&mut self) -> Result<()> {
        let Some(s) = &mut self.second else { return Ok(()) };
        for (w, theirs) in std::mem::take(&mut s.guests) {
            s.c.words(s.xinput, 44, &[w, first(theirs, s.pointer) as u32])?;
            let _ = s.c.sync();
        }
        self.owe();
        let (root, theirs) = (self.c.root, self.active());
        if theirs != 0 && self.c.numbers(root, "_NET_ACTIVE_WINDOW").first().is_some_and(|w| *w != theirs) {
            self.c.message(theirs, "_NET_ACTIVE_WINDOW", [2, 0, theirs, 0, 0])?;
            self.c.sync()?;
        }
        Ok(())
    }

    /// The second keyboard goes nowhere. A window it is in is told of no other
    /// that comes: neither the window manager nor the program would know that
    /// the person's is there, and some programs drop its keys then.
    pub(super) fn leave(&mut self) -> Result<()> {
        if let Some(s) = self.second.as_mut().filter(|s| s.focus != 0) {
            s.focus = 0;
            s.c.words(s.xinput, 49, &[0, 0, s.keyboard as u32])?;
            // Where that window has closed, the server did it already.
            let _ = s.c.sync();
        }
        Ok(())
    }

    fn as_second(&mut self, step: &Step) -> Result<()> {
        self.swap();
        let done = self.input(std::slice::from_ref(step));
        self.swap();
        done
    }

    /// The second pointer does it. The window manager may bring a clicked
    /// window up: it goes back to where it lay.
    fn with_own(&mut self, w: u32, step: &Step) -> Result<()> {
        if !matches!(step, Step::Down { .. }) {
            return self.as_second(step);
        }
        let root = self.c.root;
        let before = self.c.numbers(root, "_NET_CLIENT_LIST_STACKING");
        self.lend_own(w, true)?;
        self.as_second(step)?;
        // It hears of the click before the window does.
        std::thread::sleep(Duration::from_millis(12));
        if let Some(s) = &mut self.second {
            s.focus = w;
        }
        let above = |all: &[u32]| all.iter().position(|o| *o == w).and_then(|i| all.get(i + 1)).copied();
        let after = self.c.numbers(root, "_NET_CLIENT_LIST_STACKING");
        if let Some(over) = above(&before).filter(|o| above(&after) != Some(*o) && after.contains(o)) {
            self.window(w as u64, WindowDo::Behind { id: over as u64 })?;
        }
        Ok(())
    }

    /// The innermost window at a place inside this one, and where in it.
    fn inner(&mut self, mut w: u32, x: i32, y: i32) -> Result<(u32, i32, i32)> {
        let root = self.c.root;
        let mut at = (0, 0);
        for _ in 0..40 {
            let r = self.c.ask(40, 0, &[root, w, x as u16 as u32 | (y as u16 as u32) << 16])?;
            at = (le16(&r, 12) as i16 as i32, le16(&r, 14) as i16 as i32);
            match le32(&r, 8) {
                0 => break,
                child => w = child,
            }
        }
        Ok((w, at.0, at.1))
    }

    pub(super) fn draw(&mut self, at: Option<(i32, i32)>, window: u64) {
        let Some((x, y)) = at else {
            if let Some(s) = &mut self.second {
                s.show(None);
            }
            self.owe();
            return;
        };
        if self.alone.is_some() || self.second().is_err() {
            return;
        }
        let covered = self.covered(window, x, y);
        let inner = if covered { None } else { self.inner(window as u32, x, y).ok().map(|i| i.0) };
        if inner.is_some() && self.second.as_ref().is_some_and(|s| s.at != (x, y) && s.down.is_empty()) {
            let _ = self.as_second(&Step::Move { x, y });
        }
        if let Some(s) = &mut self.second {
            s.at = (x, y);
            s.show(inner);
        }
        self.owe();
    }

    /// A window by itself, also under others: the server keeps its picture
    /// apart from now on (Composite).
    pub(super) fn apart(&mut self, window: u64) -> Result<Option<Picture>> {
        let Some(op) = self.composite else { return Ok(None) };
        let Some(w) = self.describe(window as u32, 0) else { return Err("that window is closed".into()) };
        let top = self.top(window as u32);
        let Some(outer) = self.c.place(top) else { return Ok(None) };
        if !self.apart.contains(&top) {
            self.c.words(op, 1, &[top, 0])?;
            self.c.sync()?;
            self.apart.push(top);
            // It is drawn anew.
            std::thread::sleep(Duration::from_millis(80));
        }
        let pixmap = self.c.ids | 4;
        self.c.words(op, 6, &[top, pixmap])?;
        let part = Rect::new(w.rect.x - outer.x, w.rect.y - outer.y, w.rect.w, w.rect.h);
        let shot = self.c.part_of(pixmap, Rect::new(0, 0, outer.w, outer.h), part);
        if shot.is_ok() {
            self.c.words(54, 0, &[pixmap])?;
        }
        self.c.sync()?;
        Ok(shot.ok())
    }
}
