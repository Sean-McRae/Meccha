//! Keys by name: `ctrl+s`, `Return`, `ctrl+k ctrl+c`, `win+shift+s`.

use crate::Result;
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
pub struct Mine(Vec<(u16, Option<Instant>)>);

impl Mine {
    pub fn down(&mut self, code: u16) {
        self.0.push((code, None));
    }

    pub fn up(&mut self, code: u16) {
        self.0.retain(|k| k.0 != code && k.1.is_none_or(|t| t.elapsed() < Duration::from_secs(2)));
        self.0.push((code, Some(Instant::now())));
    }

    /// Whether it is down by Meccha, or was within this time.
    pub fn holds(&self, code: u16, just: Duration) -> bool {
        self.0.iter().any(|k| k.0 == code && k.1.is_none_or(|t| t.elapsed() < just))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert!(!m.holds(30, just));
        m.down(30);
        m.down(42);
        assert!(m.holds(30, just) && m.holds(42, just) && !m.holds(31, just));
        m.up(30);
        assert!(m.holds(30, just) && !m.holds(30, Duration::ZERO), "the system may be late");
        std::thread::sleep(just * 2);
        assert!(!m.holds(30, just) && m.holds(42, just));
    }
}
