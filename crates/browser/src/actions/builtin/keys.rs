//! `send_keys` with `DefaultActionWatchdog.on_SendKeysEvent`
//!, browser-use's `get_key_info` key map (actor/utils.py) and the
//! per-character key helpers `input` shares.

use super::{bu_action, spec};
use crate::actions::common::{error_result, focused_session, memory_result, with_event_timeout, BuResult, CdpSession};
use crate::actions::model::{Field, ParamModel, Ty};
use crate::input::hands::{typed_told, Hands, HELD};
use crate::traits::{ActionCtx, ActionResult, ParamKind, ParamSpec};
use serde_json::{json, Map, Value};
use std::time::Duration;

const PARAMS: &[ParamSpec] = &[spec(
    "keys",
    ParamKind::Str,
    false,
    None,
    "keys (Escape, Enter, PageDown) or shortcuts (Control+o)",
)];

/// browser-use: SendKeysAction
pub fn model() -> ParamModel {
    ParamModel::type1(
        "SendKeysAction",
        vec![Field::required("keys", Ty::Str).desc(PARAMS[0].description)],
    )
}

bu_action!(SendKeys, "send_keys", "", PARAMS, false, send_keys);

/// actor/utils.py `get_key_info` key_map (key, code, windowsVirtualKeyCode).
const KEY_MAP: &[(&str, &str, u32)] = &[
    ("Backspace", "Backspace", 8),
    ("Tab", "Tab", 9),
    ("Enter", "Enter", 13),
    ("Escape", "Escape", 27),
    ("Space", "Space", 32),
    (" ", "Space", 32),
    ("PageUp", "PageUp", 33),
    ("PageDown", "PageDown", 34),
    ("End", "End", 35),
    ("Home", "Home", 36),
    ("ArrowLeft", "ArrowLeft", 37),
    ("ArrowUp", "ArrowUp", 38),
    ("ArrowRight", "ArrowRight", 39),
    ("ArrowDown", "ArrowDown", 40),
    ("Insert", "Insert", 45),
    ("Delete", "Delete", 46),
    ("Shift", "ShiftLeft", 16),
    ("ShiftLeft", "ShiftLeft", 16),
    ("ShiftRight", "ShiftRight", 16),
    ("Control", "ControlLeft", 17),
    ("ControlLeft", "ControlLeft", 17),
    ("ControlRight", "ControlRight", 17),
    ("Alt", "AltLeft", 18),
    ("AltLeft", "AltLeft", 18),
    ("AltRight", "AltRight", 18),
    ("Meta", "MetaLeft", 91),
    ("MetaLeft", "MetaLeft", 91),
    ("MetaRight", "MetaRight", 92),
    ("F1", "F1", 112),
    ("F2", "F2", 113),
    ("F3", "F3", 114),
    ("F4", "F4", 115),
    ("F5", "F5", 116),
    ("F6", "F6", 117),
    ("F7", "F7", 118),
    ("F8", "F8", 119),
    ("F9", "F9", 120),
    ("F10", "F10", 121),
    ("F11", "F11", 122),
    ("F12", "F12", 123),
    ("F13", "F13", 124),
    ("F14", "F14", 125),
    ("F15", "F15", 126),
    ("F16", "F16", 127),
    ("F17", "F17", 128),
    ("F18", "F18", 129),
    ("F19", "F19", 130),
    ("F20", "F20", 131),
    ("F21", "F21", 132),
    ("F22", "F22", 133),
    ("F23", "F23", 134),
    ("F24", "F24", 135),
    ("NumLock", "NumLock", 144),
    ("Numpad0", "Numpad0", 96),
    ("Numpad1", "Numpad1", 97),
    ("Numpad2", "Numpad2", 98),
    ("Numpad3", "Numpad3", 99),
    ("Numpad4", "Numpad4", 100),
    ("Numpad5", "Numpad5", 101),
    ("Numpad6", "Numpad6", 102),
    ("Numpad7", "Numpad7", 103),
    ("Numpad8", "Numpad8", 104),
    ("Numpad9", "Numpad9", 105),
    ("NumpadMultiply", "NumpadMultiply", 106),
    ("NumpadAdd", "NumpadAdd", 107),
    ("NumpadSubtract", "NumpadSubtract", 109),
    ("NumpadDecimal", "NumpadDecimal", 110),
    ("NumpadDivide", "NumpadDivide", 111),
    ("CapsLock", "CapsLock", 20),
    ("ScrollLock", "ScrollLock", 145),
    ("Semicolon", "Semicolon", 186),
    (";", "Semicolon", 186),
    ("Equal", "Equal", 187),
    ("=", "Equal", 187),
    ("Comma", "Comma", 188),
    (",", "Comma", 188),
    ("Minus", "Minus", 189),
    ("-", "Minus", 189),
    ("Period", "Period", 190),
    (".", "Period", 190),
    ("Slash", "Slash", 191),
    ("/", "Slash", 191),
    ("Backquote", "Backquote", 192),
    ("`", "Backquote", 192),
    ("BracketLeft", "BracketLeft", 219),
    ("[", "BracketLeft", 219),
    ("Backslash", "Backslash", 220),
    ("\\", "Backslash", 220),
    ("BracketRight", "BracketRight", 221),
    ("]", "BracketRight", 221),
    ("Quote", "Quote", 222),
    ("'", "Quote", 222),
    ("AudioVolumeMute", "AudioVolumeMute", 173),
    ("AudioVolumeDown", "AudioVolumeDown", 174),
    ("AudioVolumeUp", "AudioVolumeUp", 175),
    ("MediaTrackNext", "MediaTrackNext", 176),
    ("MediaTrackPrevious", "MediaTrackPrevious", 177),
    ("MediaStop", "MediaStop", 178),
    ("MediaPlayPause", "MediaPlayPause", 179),
    ("BrowserBack", "BrowserBack", 166),
    ("BrowserForward", "BrowserForward", 167),
    ("BrowserRefresh", "BrowserRefresh", 168),
    ("BrowserStop", "BrowserStop", 169),
    ("BrowserSearch", "BrowserSearch", 170),
    ("BrowserFavorites", "BrowserFavorites", 171),
    ("BrowserHome", "BrowserHome", 172),
    ("Clear", "Clear", 12),
    ("Pause", "Pause", 19),
    ("Select", "Select", 41),
    ("Print", "Print", 42),
    ("Execute", "Execute", 43),
    ("PrintScreen", "PrintScreen", 44),
    ("Help", "Help", 47),
    ("ContextMenu", "ContextMenu", 93)
,
];

/// browser-use: actor.utils.get_key_info -> (code, windowsVirtualKeyCode)
pub fn get_key_info(key: &str) -> (String, Option<u32>) {
    if let Some((_, code, vk)) = KEY_MAP.iter().find(|(k, _, _)| *k == key) {
        return (code.to_string(), Some(*vk));
    }
    let mut it = key.chars();
    if let (Some(c), None) = (it.next(), it.next()) {
        if c.is_alphabetic() {
            let up: String = c.to_uppercase().collect();
            let vk = if up.chars().count() == 1 { up.chars().next().unwrap() as u32 } else { c as u32 };
            return (format!("Key{up}"), Some(vk));
        }
        if py_isdigit(c) {
            return (format!("Digit{c}"), Some(c as u32));
        }
    }
    (key.to_string(), None)
}

/// Python `str.isdigit` for one character (decimal digits and digit-like
/// numbers such as superscripts; not fractions or letter numerals).
pub fn py_isdigit(c: char) -> bool {
    if c.is_ascii() {
        return c.is_ascii_digit();
    }
    let u = c as u32;
    let letter_number = matches!(u, 0x16ee..=0x16f0 | 0x2160..=0x2188 | 0x3007 | 0x3021..=0x3029 | 0x3038..=0x303a);
    let fraction = matches!(u, 0xbc..=0xbe | 0x2150..=0x215f | 0x2189);
    c.is_numeric() && !letter_number && !fraction
}

fn vk_from(c: char) -> u32 {
    let up: Vec<char> = c.to_uppercase().collect();
    if up.len() == 1 {
        up[0] as u32
    } else {
        c as u32
    }
}

/// browser-use: DefaultActionWatchdog._get_char_modifiers_and_vk -> (modifiers, vk, base_key)
pub fn char_modifiers_and_vk(c: char) -> (u32, u32, String) {
    const SHIFT: &[(char, char, u32)] = &[
        ('!', '1', 49), ('@', '2', 50), ('#', '3', 51), ('$', '4', 52), ('%', '5', 53),
        ('^', '6', 54), ('&', '7', 55), ('*', '8', 56), ('(', '9', 57), (')', '0', 48),
        ('_', '-', 189), ('+', '=', 187), ('{', '[', 219), ('}', ']', 221), ('|', '\\', 220),
        (':', ';', 186), ('"', '\'', 222), ('<', ',', 188), ('>', '.', 190), ('?', '/', 191),
        ('~', '`', 192),
    ];
    if let Some((_, base, vk)) = SHIFT.iter().find(|(s, _, _)| *s == c) {
        return (8, *vk, base.to_string());
    }
    if c.is_uppercase() {
        let lower: String = c.to_lowercase().collect();
        let base = lower.chars().next().map(String::from).unwrap_or_else(|| c.to_string());
        return (8, c as u32, base);
    }
    if c.is_lowercase() {
        return (0, vk_from(c), c.to_string());
    }
    if py_isdigit(c) {
        return (0, c as u32, c.to_string());
    }
    const NO_SHIFT: &[(char, u32)] = &[
        (' ', 32), ('-', 189), ('=', 187), ('[', 219), (']', 221), ('\\', 220), (';', 186),
        ('\'', 222), (',', 188), ('.', 190), ('/', 191), ('`', 192),
    ];
    if let Some((_, vk)) = NO_SHIFT.iter().find(|(k, _)| *k == c) {
        return (0, *vk, c.to_string());
    }
    (0, if c.is_alphabetic() { vk_from(c) } else { c as u32 }, c.to_string())
}

/// browser-use: DefaultActionWatchdog._get_key_code_for_char
pub fn key_code_for_char(base: &str) -> String {
    let mut it = base.chars();
    let single = match (it.next(), it.next()) {
        (Some(c), None) => Some(c),
        _ => None,
    };
    if base.chars().all(py_isdigit) && !base.is_empty() {
        return format!("Digit{base}");
    }
    if base.chars().all(char::is_alphabetic) && !base.is_empty() {
        return format!("Key{}", base.to_uppercase());
    }
    if let Some(c) = single {
        let code = match c {
            ' ' => Some("Space"),
            '.' => Some("Period"),
            ',' => Some("Comma"),
            '-' | '_' => Some("Minus"),
            '@' => Some("Digit2"),
            '!' => Some("Digit1"),
            '?' | '/' => Some("Slash"),
            ':' | ';' => Some("Semicolon"),
            '(' => Some("Digit9"),
            ')' => Some("Digit0"),
            '[' | '{' => Some("BracketLeft"),
            ']' | '}' => Some("BracketRight"),
            '\\' => Some("Backslash"),
            '=' | '+' => Some("Equal"),
            '*' => Some("Digit8"),
            '&' => Some("Digit7"),
            '%' => Some("Digit5"),
            '$' => Some("Digit4"),
            '#' => Some("Digit3"),
            '^' => Some("Digit6"),
            '~' | '`' => Some("Backquote"),
            '\'' | '"' => Some("Quote"),
            _ => None,
        };
        if let Some(code) = code {
            return code.to_string();
        }
    }
    format!("Key{}", base.to_uppercase())
}

/// The keyDown/char/keyUp triple for one character (§2.8 text path); `gap` is the keyDown -> char pause.
pub async fn type_char(s: &CdpSession, c: char, gap: Option<Duration>) -> BuResult<()> {
    let (modifiers, vk, base) = char_modifiers_and_vk(c);
    let code = key_code_for_char(&base);
    s.send(
        "Input.dispatchKeyEvent",
        json!({"type": "keyDown", "key": base, "code": code, "modifiers": modifiers, "windowsVirtualKeyCode": vk}),
    )
    .await?;
    if let Some(g) = gap {
        tokio::time::sleep(g).await;
    }
    s.send("Input.dispatchKeyEvent", json!({"type": "char", "text": c.to_string(), "key": c.to_string()}))
        .await?;
    s.send(
        "Input.dispatchKeyEvent",
        json!({"type": "keyUp", "key": base, "code": code, "modifiers": modifiers, "windowsVirtualKeyCode": vk}),
    )
    .await?;
    Ok(())
}

/// browser-use: DefaultActionWatchdog._dispatch_key_event
async fn dispatch_key_event(s: &CdpSession, kind: &str, key: &str, modifiers: u32) -> BuResult<()> {
    let (code, vk) = get_key_info(key);
    let mut p = json!({"type": kind, "key": key, "code": code});
    if modifiers != 0 {
        p["modifiers"] = json!(modifiers);
    }
    if let Some(vk) = vk {
        p["windowsVirtualKeyCode"] = json!(vk);
    }
    s.send("Input.dispatchKeyEvent", p).await?;
    Ok(())
}

fn alias(k: &str) -> Option<&'static str> {
    Some(match k {
        "ctrl" | "control" => "Control",
        "alt" | "option" => "Alt",
        "meta" | "cmd" | "command" => "Meta",
        "shift" => "Shift",
        "enter" | "return" => "Enter",
        "tab" => "Tab",
        "delete" => "Delete",
        "backspace" => "Backspace",
        "escape" | "esc" => "Escape",
        "space" => " ",
        "up" => "ArrowUp",
        "down" => "ArrowDown",
        "left" => "ArrowLeft",
        "right" => "ArrowRight",
        "pageup" => "PageUp",
        "pagedown" => "PageDown",
        "home" => "Home",
        "end" => "End",
        _ => return None,
    })
}

fn modifier_bit(m: &str) -> Option<u32> {
    Some(match m {
        "Alt" => 1,
        "Control" => 2,
        "Meta" => 4,
        "Shift" => 8,
        _ => return None,
    })
}

/// Python `str.strip()`.
fn strip(s: &str) -> &str {
    crate::actions::registry::py_strip(s)
}

/// The combination parse of on_SendKeysEvent: `(modifiers, main_key)`.
pub fn parse_combination(keys: &str) -> Option<(Vec<String>, String)> {
    if !keys.contains('+') || keys == "+" {
        return None;
    }
    let norm = |part: &str| alias(&strip(part).to_lowercase()).map(str::to_string).unwrap_or_else(|| part.to_string());
    if let Some(prefix) = keys.strip_suffix("++") {
        let raw: Vec<&str> = prefix.split('+').collect();
        if raw.iter().all(|p| !strip(p).is_empty()) {
            let mods: Vec<String> = raw.iter().map(|p| norm(p)).collect();
            if mods.iter().all(|m| modifier_bit(m).is_some()) {
                return Some((mods, "+".into()));
            }
        }
        return None;
    }
    let (prefix, suffix) = keys.rsplit_once('+')?;
    let raw: Vec<&str> = prefix.split('+').collect();
    if !strip(suffix).is_empty() && raw.iter().all(|p| !strip(p).is_empty()) {
        let mods: Vec<String> = raw.iter().map(|p| norm(p)).collect();
        if mods.iter().all(|m| modifier_bit(m).is_some()) {
            let main = alias(&strip(suffix).to_lowercase()).map(str::to_string).unwrap_or_else(|| suffix.to_string());
            return Some((mods, main));
        }
    }
    None
}

const SPECIAL: &[&str] = &[
    "Enter", "Tab", "Delete", "Backspace", "Escape", "ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight",
    "PageUp", "PageDown", "Home", "End", "Control", "Alt", "Meta", "Shift", "F1", "F2", "F3", "F4", "F5",
    "F6", "F7", "F8", "F9", "F10", "F11", "F12",
];

/// Between the keys of a sequence: long enough for a page that reads the
/// keyboard once per frame.
const BETWEEN_KEYS: Duration = Duration::from_millis(60);

/// `Tab Tab Enter`: named keys and combinations one after another. Anything
/// else with spaces in it is text to type.
fn sequence(keys: &str) -> Option<Vec<&str>> {
    let all: Vec<&str> = keys.split_whitespace().collect();
    let named = |k: &&str| SPECIAL.contains(k) || k.len() > 1 && parse_combination(k).is_some_and(|(m, _)| m.iter().all(|m| modifier_bit(m).is_some()));
    (all.len() > 1 && all.iter().all(named)).then_some(all)
}

/// Whether `keys` names keys (`Enter`, `Control+a`, `Tab Tab`), not text to type.
pub fn is_named(keys: &str) -> bool {
    let one = strip(keys);
    let named = alias(&one.to_lowercase()).unwrap_or(one);
    sequence(keys).is_some() || parse_combination(keys).is_some() || SPECIAL.contains(&named)
}

/// browser-use: DefaultActionWatchdog.on_SendKeysEvent, and sequences.
/// `Some`: the hands were held on the way, and how far it had come.
pub async fn on_send_keys(s: &CdpSession, hands: &Hands, keys: &str) -> BuResult<Option<String>> {
    let Some(all) = sequence(keys) else { return send_one(s, hands, keys).await };
    let of = all.len();
    for (i, k) in all.into_iter().enumerate() {
        if i > 0 && hands.nap(BETWEEN_KEYS).await {
            return Ok(Some(format!("{HELD} {i} of {of} keys pressed.")));
        }
        send_one(s, hands, k).await?;
    }
    Ok(None)
}

async fn send_one(s: &CdpSession, hands: &Hands, keys: &str) -> BuResult<Option<String>> {
    if let Some((mods, main)) = parse_combination(keys) {
        let bits = mods.iter().filter_map(|m| modifier_bit(m)).fold(0, |a, b| a | b);
        for m in &mods {
            dispatch_key_event(s, "keyDown", m, 0).await?;
        }
        dispatch_key_event(s, "keyDown", &main, bits).await?;
        dispatch_key_event(s, "keyUp", &main, bits).await?;
        for m in mods.iter().rev() {
            dispatch_key_event(s, "keyUp", m, 0).await?;
        }
    } else {
        let normalized = alias(&strip(keys).to_lowercase()).map(str::to_string).unwrap_or_else(|| keys.to_string());
        if SPECIAL.contains(&normalized.as_str()) {
            dispatch_key_event(s, "keyDown", &normalized, 0).await?;
            if normalized == "Enter" {
                s.send("Input.dispatchKeyEvent", json!({"type": "char", "text": "\r", "key": "Enter"}))
                    .await?;
            }
            dispatch_key_event(s, "keyUp", &normalized, 0).await?;
        } else {
            for (i, c) in normalized.chars().enumerate() {
                if hands.held() {
                    return Ok(Some(typed_told(i, normalized.chars().count())));
                }
                if c == '\n' || c == '\r' {
                    for kind in ["rawKeyDown", "char", "keyUp"] {
                        s.send(
                            "Input.dispatchKeyEvent",
                            json!({"type": kind, "windowsVirtualKeyCode": 13, "unmodifiedText": "\r", "text": "\r"}),
                        )
                        .await?;
                    }
                    continue;
                }
                type_char(s, c, None).await?;
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
    }
    let lower = keys.to_lowercase();
    if lower.contains("enter") || lower.contains("return") {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Ok(None)
}

/// browser-use: Tools.send_keys
async fn send_keys(ctx: &ActionCtx, p: Map<String, Value>) -> BuResult<ActionResult> {
    let keys = p["keys"].as_str().unwrap_or_default().to_string();
    let r = with_event_timeout("SendKeysEvent", "DefaultActionWatchdog.on_SendKeysEvent", 60.0, async {
        let (_, s) = focused_session(ctx).await?;
        on_send_keys(&s, &ctx.state.ext::<Hands>(), &keys).await
    })
    .await;
    Ok(match r {
        Ok(Some(held)) => ActionResult::content(held),
        Ok(None) => {
            let memory = format!("Sent keys: {keys}");
            memory_result(memory.clone(), memory)
        }
        Err(e) => error_result(format!("Failed to send keys: {}", e.message())),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_keys_in_a_row_are_pressed_and_words_are_typed() {
        assert_eq!(sequence("Tab Tab Enter"), Some(vec!["Tab", "Tab", "Enter"]));
        assert_eq!(sequence("ArrowLeft Control+a"), Some(vec!["ArrowLeft", "Control+a"]));
        for typed in ["Tab", "Home sweet Home", "press Enter", "1+1 2+2", "a b", ""] {
            assert_eq!(sequence(typed), None, "{typed}");
        }
    }

    #[test]
    fn key_info_and_chars() {
        assert_eq!(get_key_info("Enter"), ("Enter".into(), Some(13)));
        assert_eq!(get_key_info("Control"), ("ControlLeft".into(), Some(17)));
        assert_eq!(get_key_info("a"), ("KeyA".into(), Some(65)));
        assert_eq!(get_key_info("7"), ("Digit7".into(), Some(55)));
        assert_eq!(get_key_info("+"), ("+".into(), None));
        assert_eq!(char_modifiers_and_vk('A'), (8, 65, "a".into()));
        assert_eq!(char_modifiers_and_vk('?'), (8, 191, "/".into()));
        assert_eq!(char_modifiers_and_vk('a'), (0, 65, "a".into()));
        assert_eq!(key_code_for_char("/"), "Slash");
        assert_eq!(key_code_for_char("a"), "KeyA");
        assert_eq!(key_code_for_char("\u{e9}"), "Key\u{c9}");
    }

    #[test]
    fn combinations() {
        assert_eq!(parse_combination("Control+a"), Some((vec!["Control".into()], "a".into())));
        assert_eq!(parse_combination("ctrl+shift+Tab"), Some((vec!["Control".into(), "Shift".into()], "Tab".into())));
        assert_eq!(parse_combination("Control++"), Some((vec!["Control".into()], "+".into())));
        assert_eq!(parse_combination("a+b"), None);
        assert_eq!(parse_combination("+"), None);
        assert_eq!(parse_combination("ctrl+enter"), Some((vec!["Control".into()], "Enter".into())));
    }
}
