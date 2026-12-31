//! Keys by name: `ctrl+s`, `Return`, `ctrl+k ctrl+c`, `win+shift+s`.

use crate::Result;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Every name a key goes by, the one the desktops know first.
const NAMES: &[&[&str]] = &[
    &["ctrl", "control", "ctl", "leftctrl", "lctrl", "controlleft"],
    &["rightctrl", "rctrl", "controlright"],
    &["shift", "leftshift", "lshift", "shiftleft"],
    &["rightshift", "rshift", "shiftright"],
    &["alt", "option", "opt", "leftalt", "lalt", "altleft"],
    &["altgr", "rightalt", "ralt", "altright"],
    &["win", "windows", "super", "cmd", "command", "meta", "logo", "metaleft"],
    &["enter", "return", "newline"],
    &["tab"],
    &["esc", "escape"],
    &["backspace", "back"],
    &["delete", "del"],
    &["insert", "ins"],
    &["home"],
    &["end"],
    &["pageup", "page_up", "pgup", "prior"],
    &["pagedown", "page_down", "pgdn", "pgdown", "next"],
    &["up", "arrowup", "uparrow"],
    &["down", "arrowdown", "downarrow"],
    &["left", "arrowleft", "leftarrow"],
    &["right", "arrowright", "rightarrow"],
    &["space", "spacebar"],
    &["capslock", "caps"],
    &["numlock"],
    &["scrolllock"],
    &["printscreen", "print", "prtsc", "prtscr"],
    &["pause", "break"],
    &["menu", "apps", "contextmenu"],
    &["volumeup"],
    &["volumedown"],
    &["mute", "volumemute"],
    &["playpause", "play", "mediaplaypause"],
    &["nexttrack", "medianexttrack"],
    &["prevtrack", "mediaprevioustrack"],
];

const HELD: &[&str] = &["ctrl", "rightctrl", "shift", "rightshift", "alt", "altgr", "win"];

/// Keys that go with others: held while the next one is pressed.
pub fn is_modifier(key: &str) -> bool {
    HELD.contains(&key)
}

/// The one name of a key; a character stands for itself.
pub fn key(name: &str) -> Result<String> {
    let mut chars = name.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return Ok(match c {
            ' ' => "space".into(),
            '\n' | '\r' => "enter".into(),
            '\t' => "tab".into(),
            c => c.to_lowercase().collect(),
        });
    }
    let low = name.to_lowercase().replace(['-', ' '], "");
    if let Some(all) = NAMES.iter().find(|all| all.contains(&low.as_str())) {
        return Ok(all[0].into());
    }
    let number = |s: &str, most: u32| s.parse::<u32>().ok().filter(|n| *n <= most && !s.starts_with('0') || s == "0");
    if let Some(n) = low.strip_prefix('f').and_then(|n| number(n, 24)).filter(|n| *n > 0) {
        return Ok(format!("f{n}"));
    }
    if let Some(n) = ["numpad", "num", "kp"].iter().find_map(|p| low.strip_prefix(p)).and_then(|n| number(n.trim_start_matches('_'), 9)) {
        return Ok(format!("num{n}"));
    }
    // `KeyA`, `Digit1`.
    if let Some(c) = low.strip_prefix("key").or_else(|| low.strip_prefix("digit")).filter(|c| c.chars().count() == 1) {
        return Ok(c.into());
    }
    Err(format!("there is no key called \"{name}\". Keys are named like enter, tab, esc, up, pagedown, f5, ctrl, shift, alt, win, a, 7"))
}

/// One combination: `ctrl+shift+t`, and `ctrl++` for the plus key.
fn together(text: &str) -> Result<Vec<String>> {
    let mut parts: Vec<&str> = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        match rest.find('+') {
            Some(0) => {
                parts.push("+");
                rest = rest[1..].strip_prefix('+').unwrap_or(&rest[1..]);
            }
            Some(at) => {
                parts.push(&rest[..at]);
                rest = &rest[at + 1..];
            }
            None => {
                parts.push(rest);
                rest = "";
            }
        }
    }
    let mut out: Vec<String> = Vec::new();
    for part in &parts {
        out.push(key(part.trim())?);
    }
    // `A` by itself is what Shift makes of the key.
    if let [one] = parts.as_slice() {
        let mut c = one.chars();
        if c.next().is_some_and(|c| c.is_uppercase()) && c.next().is_none() {
            out.insert(0, "shift".into());
        }
    }
    Ok(out)
}

/// Combinations one after another, apart by spaces: `ctrl+k ctrl+c`,
/// `down down enter`.
pub fn sequence(text: &str) -> Result<Vec<Vec<String>>> {
    // `page down`, `Page Up` and the like are one key.
    if key(text.trim()).is_ok_and(|_| !text.contains('+')) && text.trim().chars().count() > 1 {
        return Ok(vec![together(text.trim())?]);
    }
    // `ctrl + s` is one combination.
    let mut tight = String::new();
    for word in text.split_whitespace() {
        let joins = word.len() > 1 && word.starts_with('+') || tight.ends_with('+') && !tight.ends_with("++") && tight.len() > 1 && !tight.ends_with(" +") || word == "+" && !tight.is_empty();
        if !joins && !tight.is_empty() {
            tight.push(' ');
        }
        tight.push_str(word);
    }
    let all: Vec<Vec<String>> = tight.split(' ').filter(|w| !w.is_empty()).map(together).collect::<Result<_>>()?;
    if all.is_empty() {
        return Err("key needs keys, for example \"ctrl+s\" or \"down down enter\"".into());
    }
    Ok(all)
}

/// How a combination is said: `Ctrl+S`.
pub fn said(keys: &[String]) -> String {
    let cap = |k: &String| {
        if cfg!(target_os = "macos") && k == "win" {
            return "Cmd".to_string();
        }
        let mut c = k.chars();
        c.next().map_or_else(String::new, |f| f.to_uppercase().collect::<String>() + c.as_str())
    };
    keys.iter().map(cap).collect::<Vec<_>>().join("+")
}

/// The keys Meccha itself holds down, by the system's codes, and those it let
/// go of last: the system may say for a moment that they are still down.
#[derive(Default)]
pub struct Mine(Vec<Key>);

struct Key {
    code: u16,
    /// Since when it is as it is.
    at: Instant,
    down: bool,
    /// The system has said of it that it is down: not every key is taken.
    seen: bool,
}

impl Mine {
    pub fn down(&mut self, code: u16) {
        self.0.retain(|k| k.code != code);
        self.0.push(Key { code, at: Instant::now(), down: true, seen: false });
    }

    pub fn up(&mut self, code: u16) {
        self.0.retain(|k| k.code != code && (k.down || k.at.elapsed() < Duration::from_secs(2)));
        self.0.push(Key { code, at: Instant::now(), down: false, seen: false });
    }

    /// Whether somebody else uses the keyboard: one of `all` keys is down that
    /// Meccha does not hold, or one that it holds is up, since they pressed
    /// and let go of the same. The system may be late by `just`.
    pub fn other(&mut self, mut all: impl Iterator<Item = u16>, just: Duration, down: impl Fn(u16) -> bool) -> bool {
        self.0.iter_mut().for_each(|k| k.seen |= k.down && down(k.code));
        self.0.iter().any(|k| k.down && k.seen && k.at.elapsed() >= just && !down(k.code)) || all.any(|code| down(code) && !self.0.iter().any(|k| k.code == code && (k.down || k.at.elapsed() < just)))
    }
}

/// Of the keys that Meccha holds on the person's own keyboard: which of them
/// they hold as well. A system knows only one state of a key, so letting go of
/// it would take it out of their hand. Of any other key nothing is kept.
#[derive(Default)]
pub struct Both {
    mine: [AtomicU64; 4],
    theirs: [AtomicU64; 4],
}

fn bit(of: &[AtomicU64; 4], code: u8) -> (&AtomicU64, u64) {
    (&of[code as usize / 64], 1 << (code % 64))
}

impl Both {
    /// Meccha presses it.
    pub fn holds(&self, code: u8) {
        let (all, bit) = bit(&self.mine, code);
        all.fetch_or(bit, Ordering::Relaxed);
    }

    pub fn is_held(&self, code: u8) -> bool {
        let (all, bit) = bit(&self.mine, code);
        all.load(Ordering::Relaxed) & bit != 0
    }

    /// The person pressed a key or let go of it.
    pub fn came(&self, code: u8, down: bool) {
        let (all, bit) = bit(&self.theirs, code);
        if !down {
            all.fetch_and(!bit, Ordering::Relaxed);
        } else if self.is_held(code) {
            all.fetch_or(bit, Ordering::Relaxed);
        }
    }

    /// Meccha has done with it. Whether the person holds it: then it stays
    /// down until they let go.
    pub fn lets(&self, code: u8) -> bool {
        let (all, bit) = bit(&self.mine, code);
        all.fetch_and(!bit, Ordering::Relaxed);
        self.is_theirs(code)
    }

    pub fn is_theirs(&self, code: u8) -> bool {
        let (all, bit) = bit(&self.theirs, code);
        all.load(Ordering::Relaxed) & bit != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_that_both_hold_stays_with_the_person() {
        let b = Both::default();
        // One that Meccha does not hold is not kept.
        b.came(65, true);
        assert!(!b.is_theirs(65));
        b.holds(65);
        assert!(!b.lets(65) && !b.is_held(65));
        b.holds(200);
        b.came(200, true);
        assert!(b.lets(200) && b.is_theirs(200) && !b.is_held(200));
        b.came(200, false);
        assert!(!b.is_theirs(200));
        // They let go before Meccha does.
        b.holds(3);
        b.came(3, true);
        b.came(3, false);
        assert!(!b.lets(3));
    }

    fn seq(s: &str) -> Vec<String> {
        sequence(s).unwrap().iter().map(|k| k.join("+")).collect()
    }

    #[test]
    fn keys_go_by_many_names() {
        assert_eq!(seq("ctrl+s"), ["ctrl+s"]);
        assert_eq!(seq("Control+Shift+T"), ["ctrl+shift+t"]);
        assert_eq!(seq("Return"), ["enter"]);
        assert_eq!(seq("cmd+r"), ["win+r"]);
        assert_eq!(seq("alt+F4"), ["alt+f4"]);
        assert_eq!(seq("Page_Down"), ["pagedown"]);
        assert_eq!(seq("page down"), ["pagedown"]);
        assert_eq!(seq("KeyA"), ["a"]);
        assert_eq!(seq("numpad5"), ["num5"]);
        assert!(sequence("ctrl+nonsense").unwrap_err().contains("no key called \"nonsense\""));
        assert!(sequence("f25").is_err() && sequence("  ").is_err());
    }

    #[test]
    fn several_one_after_another() {
        assert_eq!(seq("ctrl+k ctrl+c"), ["ctrl+k", "ctrl+c"]);
        assert_eq!(seq("down down enter"), ["down", "down", "enter"]);
        assert_eq!(seq("ctrl + s"), ["ctrl+s"]);
    }

    #[test]
    fn signs_and_capitals() {
        assert_eq!(seq("ctrl++"), ["ctrl++"]);
        assert_eq!(seq("+"), ["+"]);
        assert_eq!(seq("A"), ["shift+a"]);
        assert_eq!(seq("ctrl+A"), ["ctrl+a"]);
        assert_eq!(seq("ü"), ["ü"]);
        assert_eq!(said(&["ctrl".into(), "s".into()]), "Ctrl+S");
    }

    #[test]
    fn a_key_is_mecchas_while_it_holds_it_and_a_moment_longer() {
        let (mut m, just) = (Mine::default(), Duration::from_millis(60));
        let other = |m: &mut Mine, now: &[u16]| m.other(0..127, just, |k| now.contains(&k));
        assert!(!other(&mut m, &[]) && other(&mut m, &[30]));
        m.down(30);
        m.down(42);
        // One that the system does not take.
        m.down(99);
        assert!(!other(&mut m, &[]), "the system may not know it yet");
        assert!(!other(&mut m, &[30, 42]) && other(&mut m, &[30, 42, 31]));
        std::thread::sleep(just * 2);
        assert!(!other(&mut m, &[30, 42]) && other(&mut m, &[42]), "they let go of the one Meccha holds");
        m.up(30);
        assert!(!other(&mut m, &[30, 42]), "the system may be late");
        std::thread::sleep(just * 2);
        assert!(other(&mut m, &[30, 42]) && !other(&mut m, &[42]));
    }
}
