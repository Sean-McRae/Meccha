//! The least that has to look after the windows of a screen of an agent's
//! own, where no desktop does: new ones get a place and the keyboard, one is
//! brought up, put away, made as large as the screen or asked to close, and
//! programs are told how things stand, as every window manager tells them.

use super::{le16, le32, pad, Conn};
use crate::{Rect, Result};
use std::collections::{HashMap, HashSet};
use std::io::Read;

const LARGE: [&str; 2] = ["_NET_WM_STATE_MAXIMIZED_VERT", "_NET_WM_STATE_MAXIMIZED_HORZ"];
const FULL: &str = "_NET_WM_STATE_FULLSCREEN";
const HIDDEN: &str = "_NET_WM_STATE_HIDDEN";

pub(crate) struct Manager {
    c: Conn,
    /// In the order they came.
    all: Vec<u32>,
    /// Put away: not on the screen, and not closed.
    away: HashSet<u32>,
    /// Where they were before they filled the screen.
    was: HashMap<u32, Rect>,
    active: u32,
    came: i32,
    /// What programs were told last: all, from the lowest up, the active one.
    said: (Vec<u32>, Vec<u32>, u32),
}

fn bytes(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|w| w.to_le_bytes()).collect()
}

impl Conn {
    fn put(&mut self, window: u32, name: &str, kind: &str, each: u8, data: &[u8]) -> Result<()> {
        let (name, kind) = (self.atom(name)?, self.atom(kind)?);
        let mut req = vec![18, 0];
        req.extend(((24 + data.len() + pad(data.len())) as u16 / 4).to_le_bytes());
        for n in [window, name, kind] {
            req.extend(n.to_le_bytes());
        }
        req.extend([each, 0, 0, 0]);
        req.extend((data.len() as u32 / (each as u32 / 8)).to_le_bytes());
        req.extend(data);
        req.extend(vec![0; pad(data.len())]);
        self.send(&req).map(|_| ())
    }
}

impl Manager {
    /// Look after this display for as long as it is there.
    pub(crate) fn start(display: &str, key: &[u8]) -> Result<()> {
        let mut c = Conn::open_with(display, Some(key))?;
        let root = c.root;
        // Who wants a window shown, moved or brought up asks here from now on.
        c.words(2, 0, &[root, 1 << 11, 1 << 19 | 1 << 20])?;
        let me = c.hidden()?;
        for w in [root, me] {
            c.put(w, "_NET_SUPPORTING_WM_CHECK", "WINDOW", 32, &bytes(&[me]))?;
        }
        c.put(me, "_NET_WM_NAME", "UTF8_STRING", 8, b"meccha")?;
        let knows: Vec<u32> = ["_NET_CLIENT_LIST", "_NET_CLIENT_LIST_STACKING", "_NET_ACTIVE_WINDOW", "_NET_CLOSE_WINDOW", "_NET_RESTACK_WINDOW", "_NET_WM_STATE", LARGE[0], LARGE[1], FULL, HIDDEN].iter().map(|n| c.atom(n)).collect::<Result<_>>()?;
        c.put(root, "_NET_SUPPORTED", "ATOM", 32, &bytes(&knows))?;
        let (w, h) = (c.width as u32, c.height as u32);
        for (name, what) in [("_NET_NUMBER_OF_DESKTOPS", &[1][..]), ("_NET_CURRENT_DESKTOP", &[0]), ("_NET_DESKTOP_GEOMETRY", &[w, h]), ("_NET_DESKTOP_VIEWPORT", &[0, 0]), ("_NET_WORKAREA", &[0, 0, w, h])] {
            c.put(root, name, "CARDINAL", 32, &bytes(what))?;
        }
        c.sync()?;
        let mut m = Manager { c, all: Vec::new(), away: HashSet::new(), was: HashMap::new(), active: 0, came: 0, said: (vec![0], Vec::new(), 0) };
        std::thread::Builder::new().name("own windows".into()).spawn(move || while m.turn().is_ok() {}).map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Everything that has come in, and then wait for more. An error: the
    /// display is gone.
    fn turn(&mut self) -> Result<()> {
        loop {
            let events = std::mem::take(&mut self.c.events);
            if events.is_empty() {
                break;
            }
            for e in events {
                // Of a window that closes meanwhile much is asked in vain.
                let _ = self.on(&e);
            }
            let _ = self.tell();
        }
        let mut e = [0u8; 32];
        self.c.stream.read_exact(&mut e).map_err(|e| e.to_string())?;
        match e[0] {
            0 => {}
            1 => {
                let mut rest = vec![0u8; le32(&e, 4) as usize * 4];
                self.c.stream.read_exact(&mut rest).map_err(|e| e.to_string())?;
            }
            _ => self.c.events.push(e),
        }
        Ok(())
    }

    fn on(&mut self, e: &[u8; 32]) -> Result<()> {
        let w = le32(e, 8);
        match e[0] & 0x7f {
            20 => self.comes(w),
            23 => self.wants(e),
            // Hidden, because it was put away: it is still there.
            18 if e[0] == 18 && self.away.contains(&w) => Ok(()),
            17 | 18 => self.goes(w),
            21 if le32(e, 12) != self.c.root => self.goes(w),
            33 => self.asked(le32(e, 4), le32(e, 8), [12, 16, 20].map(|at| le32(e, at))),
            _ => Ok(()),
        }
    }

    fn comes(&mut self, w: u32) -> Result<()> {
        let new = !self.all.contains(&w);
        if new {
            self.all.push(w);
            self.find_place(w)?;
            let wants = self.states(w);
            if [LARGE[0], FULL].iter().any(|s| wants.iter().any(|n| n == s)) {
                self.fill(w, true)?;
            }
        }
        self.brings_up(w)
    }

    /// A place for a new window: where it wants to be, a dialog in the middle
    /// of its window, the others one beside the other.
    fn find_place(&mut self, w: u32) -> Result<()> {
        let (wide, high) = (self.c.width as i32, self.c.height as i32);
        let r = self.c.place(w).ok_or("it is gone")?;
        let (rw, rh) = (r.w.min(wide), r.h.min(high));
        let of = self.c.numbers(w, "WM_TRANSIENT_FOR").first().copied().filter(|o| self.all.contains(o)).and_then(|o| self.c.place(o));
        let (x, y) = match of {
            Some(o) => (o.x + (o.w - rw) / 2, o.y + (o.h - rh) / 2),
            None if (r.x, r.y) == (0, 0) => {
                self.came += 1;
                (40 * (self.came % 8), 30 * (self.came % 8))
            }
            None => (r.x, r.y),
        };
        self.lay(w, Rect::new(x.min(wide - rw).max(0), y.min(high - rh).max(0), rw, rh))
    }

    fn lay(&mut self, w: u32, r: Rect) -> Result<()> {
        self.c.words(12, 0, &[w, 1 | 2 | 4 | 8, r.x as u32, r.y as u32, r.w.max(1) as u32, r.h.max(1) as u32]).map(|_| ())
    }

    /// What a program wants for its own window, it gets.
    fn wants(&mut self, e: &[u8; 32]) -> Result<()> {
        let (w, mask) = (le32(e, 8), le16(e, 26) as u32);
        let signed = |at: usize| le16(e, at) as i16 as i32 as u32;
        let all = [signed(16), signed(18), le16(e, 20) as u32, le16(e, 22) as u32, le16(e, 24) as u32, le32(e, 12), e[1] as u32];
        let mut words = vec![w, mask];
        words.extend(all.iter().enumerate().filter(|(i, _)| mask >> i & 1 == 1).map(|(_, v)| *v));
        self.c.words(12, 0, &words).map(|_| ())
    }

    fn goes(&mut self, w: u32) -> Result<()> {
        if !self.all.contains(&w) {
            return Ok(());
        }
        self.all.retain(|o| *o != w);
        self.away.remove(&w);
        self.was.remove(&w);
        if self.active == w {
            self.active = 0;
            return self.next();
        }
        Ok(())
    }

    /// The topmost that is there has the keyboard now.
    fn next(&mut self) -> Result<()> {
        match self.stack().into_iter().rev().find(|o| !self.away.contains(o)) {
            Some(top) => self.brings_up(top),
            None => Ok(()),
        }
    }

    /// From the lowest up.
    fn stack(&mut self) -> Vec<u32> {
        let root = self.c.root;
        self.c.family(root).map(|f| f.1).unwrap_or_default().into_iter().filter(|w| self.all.contains(w)).collect()
    }

    /// On top, with its dialogs over it, and with the keyboard.
    fn brings_up(&mut self, w: u32) -> Result<()> {
        if self.away.remove(&w) {
            self.change(w, &[], &[HIDDEN])?;
        }
        self.c.words(8, 0, &[w])?;
        self.c.put(w, "WM_STATE", "WM_STATE", 32, &bytes(&[1, 0]))?;
        self.c.words(12, 0, &[w, 64, 0])?;
        let mut to = w;
        for over in self.stack() {
            if over == w || self.away.contains(&over) || !self.c.numbers(over, "WM_TRANSIENT_FOR").contains(&w) {
                continue;
            }
            self.c.words(12, 0, &[over, 64, 0])?;
            if self.states(over).iter().any(|s| s == "_NET_WM_STATE_MODAL") {
                to = over;
            }
        }
        self.active = to;
        let can = self.c.numbers(to, "WM_PROTOCOLS");
        let hints = self.c.numbers(to, "WM_HINTS");
        // Some want to take the keyboard by themselves.
        if !(hints.first().is_some_and(|f| f & 1 == 1) && hints.get(1) == Some(&0)) {
            self.c.words(42, 1, &[to, 0])?;
        }
        if can.contains(&self.c.atom("WM_TAKE_FOCUS")?) {
            self.say(to, "WM_TAKE_FOCUS")?;
        }
        Ok(())
    }

    fn say(&mut self, w: u32, what: &str) -> Result<()> {
        let (kind, what) = (self.c.atom("WM_PROTOCOLS")?, self.c.atom(what)?);
        let mut req = vec![25, 0];
        req.extend(11u16.to_le_bytes());
        req.extend(bytes(&[w, 0]));
        req.extend([33, 32, 0, 0]);
        req.extend(bytes(&[w, kind, what, 0, 0, 0, 0]));
        self.c.send(&req).map(|_| ())
    }

    fn states(&mut self, w: u32) -> Vec<String> {
        self.c.numbers(w, "_NET_WM_STATE").into_iter().map(|a| self.c.atom_name(a)).collect()
    }

    fn change(&mut self, w: u32, on: &[&str], off: &[&str]) -> Result<()> {
        let mut now = self.states(w);
        now.retain(|s| !on.contains(&s.as_str()) && !off.contains(&s.as_str()));
        now.extend(on.iter().map(|s| s.to_string()));
        let now: Vec<u32> = now.iter().map(|s| self.c.atom(s)).collect::<Result<_>>()?;
        self.c.put(w, "_NET_WM_STATE", "ATOM", 32, &bytes(&now))
    }

    fn fill(&mut self, w: u32, on: bool) -> Result<()> {
        let whole = Rect::new(0, 0, self.c.width as i32, self.c.height as i32);
        if on {
            if let (false, Some(r)) = (self.was.contains_key(&w), self.c.place(w)) {
                self.was.insert(w, r);
            }
            return self.lay(w, whole);
        }
        match self.was.remove(&w) {
            Some(r) => self.lay(w, r),
            None => Ok(()),
        }
    }

    /// A program, or Meccha itself, asks for something to be done.
    fn asked(&mut self, w: u32, what: u32, data: [u32; 3]) -> Result<()> {
        if !self.all.contains(&w) {
            return Ok(());
        }
        match self.c.atom_name(what).as_str() {
            "_NET_ACTIVE_WINDOW" => self.brings_up(w),
            "_NET_CLOSE_WINDOW" => {
                let can = self.c.numbers(w, "WM_PROTOCOLS");
                if can.contains(&self.c.atom("WM_DELETE_WINDOW")?) { self.say(w, "WM_DELETE_WINDOW") } else { self.c.words(113, 0, &[w]).map(|_| ()) }
            }
            "WM_CHANGE_STATE" if data[0] == 3 => {
                self.away.insert(w);
                self.c.words(10, 0, &[w])?;
                self.c.put(w, "WM_STATE", "WM_STATE", 32, &bytes(&[3, 0]))?;
                self.change(w, &[HIDDEN], &[])?;
                if self.active == w {
                    self.active = 0;
                    self.next()?;
                }
                Ok(())
            }
            "_NET_RESTACK_WINDOW" => self.c.words(12, 0, &[w, 96, data[1], data[2]]).map(|_| ()),
            "_NET_WM_STATE" => {
                let names: Vec<String> = data[1..].iter().filter(|a| **a != 0).map(|a| self.c.atom_name(*a)).collect();
                let names: Vec<&str> = names.iter().map(String::as_str).filter(|n| *n != HIDDEN).collect();
                let Some(first) = names.first() else { return Ok(()) };
                let is = self.states(w).iter().any(|s| s == first);
                let on = data[0] == 1 || data[0] == 2 && !is;
                if on { self.change(w, &names, &[])? } else { self.change(w, &[], &names)? }
                let now = self.states(w);
                if names.iter().any(|n| *n == FULL || LARGE.contains(n)) {
                    self.fill(w, [LARGE[0], LARGE[1], FULL].iter().any(|s| now.iter().any(|n| n == s)))?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// Tell programs how it stands, where that is new.
    fn tell(&mut self) -> Result<()> {
        let now = (self.all.clone(), self.stack(), self.active);
        if now == self.said {
            return Ok(());
        }
        let root = self.c.root;
        self.c.put(root, "_NET_CLIENT_LIST", "WINDOW", 32, &bytes(&now.0))?;
        self.c.put(root, "_NET_CLIENT_LIST_STACKING", "WINDOW", 32, &bytes(&now.1))?;
        self.c.put(root, "_NET_ACTIVE_WINDOW", "WINDOW", 32, &bytes(&[now.2]))?;
        self.said = now;
        self.c.sync()
    }
}
