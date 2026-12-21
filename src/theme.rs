//! Shared terminal theme, color helpers, layout primitives, and text wrapping.
//!
//! Meccha uses a teal/amber identity inspired by its banner art, with
//! lavender for interactive questions and warm signals for status.

use std::io::IsTerminal;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const BRAND: &str = "2dd4bf";
pub const BRAND_BRIGHT: &str = "5eead4";
pub const AMBER: &str = "fbbf24";
pub const LAVENDER: &str = "b1b9f9";
pub const MAGENTA: &str = "fd5db1";
pub const SUCCESS: &str = "4eba65";
pub const ERROR: &str = "ff6b80";
pub const WARNING: &str = "ffc107";
pub const TEXT: &str = "f8fafc";
pub const INACTIVE: &str = "9ca3af";
pub const MUTED: &str = "6b7280";
pub const SUBTLE: &str = "4b5563";

pub const DIFF_ADD_BG: &str = "163d25";
pub const DIFF_DEL_BG: &str = "4a202a";

fn hex_rgb(hex: &str) -> (u8, u8, u8) {
    let hex = hex.trim_start_matches('#');
    if hex.len() != 6 {
        return (255, 255, 255);
    }
    let parse = |s: &str| u8::from_str_radix(s, 16).unwrap_or(0);
    (parse(&hex[0..2]), parse(&hex[2..4]), parse(&hex[4..6]))
}

fn rgb_to_256(r: u8, g: u8, b: u8) -> u8 {
    let ri = ((r as f64 / 255.0) * 5.0).round() as u8;
    let gi = ((g as f64 / 255.0) * 5.0).round() as u8;
    let bi = ((b as f64 / 255.0) * 5.0).round() as u8;
    16 + 36 * ri + 6 * gi + bi
}

pub fn use_truecolor() -> bool {
    if std::env::var("MECCHA_TRUECOLOR").map(|v| v == "1").unwrap_or(false) {
        return true;
    }
    if std::env::var("MECCHA_NO_TRUECOLOR").map(|v| v == "1").unwrap_or(false) {
        return false;
    }
    let colorterm = std::env::var("COLORTERM").unwrap_or_default().to_ascii_lowercase();
    colorterm.contains("truecolor") || colorterm.contains("24bit")
}

fn fg_seq(hex: &str) -> String {
    let (r, g, b) = hex_rgb(hex);
    if use_truecolor() {
        format!("38;2;{r};{g};{b}")
    } else {
        format!("38;5;{}", rgb_to_256(r, g, b))
    }
}

fn bg_seq(hex: &str) -> String {
    let (r, g, b) = hex_rgb(hex);
    if use_truecolor() {
        format!("48;2;{r};{g};{b}")
    } else {
        format!("48;5;{}", rgb_to_256(r, g, b))
    }
}

pub fn style_hex(
    fg: Option<&str>,
    bg: Option<&str>,
    attrs: &str,
    text: &str,
    color: bool,
) -> String {
    if !color {
        return text.to_string();
    }
    let mut codes: Vec<String> = Vec::new();
    if !attrs.is_empty() {
        codes.push(attrs.to_string());
    }
    if let Some(fg) = fg {
        codes.push(fg_seq(fg));
    }
    if let Some(bg) = bg {
        codes.push(bg_seq(bg));
    }
    if codes.is_empty() {
        return text.to_string();
    }
    format!("\x1b[{}m{}\x1b[0m", codes.join(";"), text)
}

pub fn paint_hex(fg: &str, text: &str, color: bool) -> String {
    style_hex(Some(fg), None, "", text, color)
}

pub fn paint_bold(fg: &str, text: &str, color: bool) -> String {
    style_hex(Some(fg), None, "1", text, color)
}

pub fn paint_dim(text: &str, color: bool) -> String {
    style_hex(None, None, "2", text, color)
}

pub fn paint_italic(fg: &str, text: &str, color: bool) -> String {
    style_hex(Some(fg), None, "3", text, color)
}

pub fn paint_bg(fg: &str, bg: &str, text: &str, color: bool) -> String {
    style_hex(Some(fg), Some(bg), "", text, color)
}

pub fn paint_code(code: &str, text: &str, color: bool) -> String {
    if color {
        format!("\x1b[{code}m{text}\x1b[0m")
    } else {
        text.to_string()
    }
}

/// Visible character count, ignoring ANSI SGR escape sequences.
pub fn visible_width(text: &str) -> usize {
    let mut width = 0usize;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            if chars.peek() == Some(&'[') {
                chars.next();
                while let Some(next) = chars.next() {
                    if next.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            continue;
        }
        if ch == '\r' || ch == '\n' {
            continue;
        }
        width += 1;
    }
    width
}

pub fn pad_visible(text: &str, target: usize) -> String {
    let width = visible_width(text);
    if width >= target {
        text.to_string()
    } else {
        format!("{}{}", text, " ".repeat(target - width))
    }
}

fn query_terminal_width() -> usize {
    let from_env = std::env::var("COLUMNS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok());
    if let Some(width) = from_env {
        if width >= 40 {
            return width.clamp(48, 120);
        }
    }
    if std::io::stdout().is_terminal() {
        // Ask the controlling terminal directly. Piped `tput cols` only
        // reports the terminfo default (usually 80), not the real pane size.
        if let Ok(tty) = std::fs::File::open("/dev/tty") {
            if let Ok(output) = Command::new("stty")
                .arg("size")
                .stdin(Stdio::from(tty))
                .output()
            {
                if output.status.success() {
                    let text = String::from_utf8_lossy(&output.stdout);
                    if let Some(value) = text
                        .split_whitespace()
                        .nth(1)
                        .and_then(|v| v.parse::<usize>().ok())
                    {
                        if value >= 40 {
                            return value.clamp(48, 120);
                        }
                    }
                }
            }
        }
        if let Ok(output) = Command::new("tput").arg("cols").output() {
            if output.status.success() {
                if let Ok(value) = String::from_utf8_lossy(&output.stdout).trim().parse::<usize>() {
                    if value >= 40 {
                        return value.clamp(48, 120);
                    }
                }
            }
        }
    }
    80
}

static WIDTH_CACHE: Mutex<Option<(Instant, usize)>> = Mutex::new(None);

/// Terminal width in columns, with a short cache so per-keystroke hints do not
/// spawn a subprocess on every refresh.
pub fn terminal_width() -> usize {
    if let Ok(mut cache) = WIDTH_CACHE.lock() {
        if let Some((at, width)) = *cache {
            if at.elapsed() < Duration::from_millis(400) {
                return width;
            }
        }
        let width = query_terminal_width();
        *cache = Some((Instant::now(), width));
        width
    } else {
        query_terminal_width()
    }
}

pub fn divider(width: usize) -> String {
    "─".repeat(width.max(1))
}

/// Format a count with thousands separators (for example 20076 -> "20,076").
pub fn format_number(value: usize) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, ch) in digits.chars().rev().enumerate() {
        if index > 0 && index % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

/// Wrap plain text to `width` columns. Explicit line breaks are preserved and
/// unbroken tokens longer than `width` (URLs, paths, shell commands) are split
/// into width-sized chunks instead of overflowing the layout.
pub fn wrap_plain(text: &str, width: usize) -> Vec<String> {
    let width = width.max(4);
    if text.trim().is_empty() {
        return vec![String::new()];
    }
    let mut lines = Vec::new();
    for raw_line in text.split('\n') {
        if raw_line.trim().is_empty() {
            lines.push(String::new());
            continue;
        }
        let mut current = String::new();
        for word in raw_line.split_whitespace() {
            let mut chars: Vec<char> = word.chars().collect();
            while !chars.is_empty() {
                let space = usize::from(!current.is_empty());
                let room = width.saturating_sub(current.chars().count() + space);
                if room == 0 {
                    lines.push(std::mem::take(&mut current));
                    continue;
                }
                if chars.len() <= room {
                    if space == 1 {
                        current.push(' ');
                    }
                    current.extend(chars.drain(..));
                } else if current.is_empty() {
                    current.extend(chars.drain(..room));
                    if !chars.is_empty() {
                        lines.push(std::mem::take(&mut current));
                    }
                } else {
                    lines.push(std::mem::take(&mut current));
                }
            }
        }
        if !current.is_empty() {
            lines.push(current);
        }
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

/// Truncate a string to `max` visible columns, keeping ANSI SGR sequences intact
/// and appending an ellipsis when content is removed.
pub fn truncate_visible(text: &str, max: usize) -> String {
    if visible_width(text) <= max {
        return text.to_string();
    }
    if max == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut width = 0usize;
    let mut has_escape = false;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            has_escape = true;
            out.push(ch);
            if chars.peek() == Some(&'[') {
                out.push(chars.next().unwrap());
                while let Some(next) = chars.next() {
                    out.push(next);
                    if next.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            continue;
        }
        if ch == '\r' || ch == '\n' {
            continue;
        }
        if width + 1 >= max {
            break;
        }
        out.push(ch);
        width += 1;
    }
    out.push('…');
    if has_escape {
        out.push_str("\x1b[0m");
    }
    out
}

/// Render a rounded box with an embedded title. `lines` may contain ANSI
/// styling; padding is computed from visible width.
pub fn rounded_box(
    title: &str,
    lines: &[String],
    border_hex: &str,
    title_hex: &str,
    color: bool,
    width: usize,
) -> String {
    let width = width.max(40);
    let inner = width.saturating_sub(4);
    let title_w = visible_width(title);
    let fill = width.saturating_sub(5 + title_w);
    let mut out = String::new();
    out.push_str(&paint_hex(border_hex, "╭─ ", color));
    out.push_str(&paint_bold(title_hex, title, color));
    out.push_str(&paint_hex(border_hex, " ", color));
    out.push_str(&paint_hex(border_hex, &"─".repeat(fill), color));
    out.push_str(&paint_hex(border_hex, "╮", color));
    out.push('\n');
    for raw in lines {
        let line = truncate_visible(raw, inner);
        let padded = pad_visible(&line, inner);
        out.push_str(&paint_hex(border_hex, "│ ", color));
        out.push_str(&padded);
        out.push_str(&paint_hex(border_hex, " │", color));
        out.push('\n');
    }
    out.push_str(&paint_hex(
        border_hex,
        &format!("╰{}╯", "─".repeat(width.saturating_sub(2))),
        color,
    ));
    out.push('\n');
    out
}

/// Built-in canvas themes. Each preset sets a full-width background color;
/// `default` leaves the terminal's own background untouched.
pub const THEME_PRESETS: &[(&str, &str, Option<&str>)] = &[
    ("default", "Teal on your terminal background", None),
    ("midnight", "Deep navy canvas", Some("0b1220")),
    ("graphite", "Neutral charcoal canvas", Some("14161c")),
    ("forest", "Deep green canvas", Some("0b1915")),
    ("plum", "Deep violet canvas", Some("1b1026")),
    ("ocean", "Deep blue canvas", Some("071b2a")),
];

struct CanvasState {
    name: String,
    background: Option<String>,
}

static CANVAS: Mutex<Option<CanvasState>> = Mutex::new(None);

/// Normalize `#rrggbb` or `rrggbb` to lowercase `rrggbb`.
pub fn normalize_hex(raw: &str) -> Option<String> {
    let hex = raw.trim().trim_start_matches('#').to_ascii_lowercase();
    if hex.len() == 6 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(hex)
    } else {
        None
    }
}

/// Resolve a preset name to its background. Returns `None` for unknown names
/// and `Some(None)` for the default (no background) theme.
pub fn resolve_theme(name: &str) -> Option<Option<&'static str>> {
    let lowered = name.trim().to_ascii_lowercase();
    if matches!(lowered.as_str(), "default" | "meccha" | "off" | "none") {
        return Some(None);
    }
    THEME_PRESETS
        .iter()
        .find(|(preset, _, _)| *preset == lowered)
        .map(|(_, _, bg)| *bg)
}

/// Set the active theme identity and background canvas.
pub fn set_theme(name: &str, background: Option<&str>) {
    let normalized = background.and_then(normalize_hex);
    let name = name.trim().to_ascii_lowercase();
    let state = if normalized.is_none() && matches!(name.as_str(), "default" | "off" | "none" | "") {
        None
    } else {
        Some(CanvasState {
            name: if name.is_empty() { "default".to_string() } else { name },
            background: normalized,
        })
    };
    if let Ok(mut guard) = CANVAS.lock() {
        *guard = state;
    }
}

pub fn active_background() -> Option<String> {
    CANVAS
        .lock()
        .ok()
        .and_then(|guard| guard.as_ref().and_then(|state| state.background.clone()))
}

pub fn active_theme_name() -> String {
    CANVAS
        .lock()
        .ok()
        .and_then(|guard| guard.as_ref().map(|state| state.name.clone()))
        .unwrap_or_else(|| "default".to_string())
}

pub fn theme_display() -> String {
    let guard = match CANVAS.lock() {
        Ok(g) => g,
        Err(_) => return "default".to_string(),
    };
    match guard.as_ref() {
        None => "default".to_string(),
        Some(state) => match &state.background {
            Some(hex) => format!("{} · #{hex}", state.name),
            None => state.name.clone(),
        },
    }
}

/// Paint a full-width background canvas behind each output line when a theme
/// with a background is active. ANSI resets inside styled spans re-apply the
/// canvas so the background is continuous across the whole line.
pub fn paint_canvas(text: &str, color: bool) -> String {
    if !color {
        return text.to_string();
    }
    let Some(background) = active_background() else {
        return text.to_string();
    };
    let bg_on = format!("\x1b[{}m", bg_seq(&background));
    let width = terminal_width();
    let mut out = String::with_capacity(text.len() + 32);
    for segment in text.split_inclusive('\n') {
        let (line, newline) = match segment.strip_suffix('\n') {
            Some(line) => (line, true),
            None => (segment, false),
        };
        if line.is_empty() && !newline {
            continue;
        }
        out.push_str(&bg_on);
        let mut rest = line;
        while let Some(pos) = rest.find("\x1b[0m") {
            out.push_str(&rest[..pos]);
            out.push_str("\x1b[0m");
            out.push_str(&bg_on);
            rest = &rest[pos + 4..];
        }
        out.push_str(rest);
        // Pad completed lines to the terminal width so the canvas does not
        // depend on erase-to-end-of-line background support.
        if newline && width > 0 {
            let pad = width.saturating_sub(visible_width(line));
            if pad > 0 {
                out.push_str(&" ".repeat(pad));
            }
        }
        out.push_str("\x1b[K\x1b[0m");
        if newline {
            out.push('\n');
        }
    }
    out
}

/// Prepare the rustyline prompt so typing happens on the themed canvas.
/// Re-applies the background after any SGR reset inside the prompt and leaves
/// it active for the input line.
pub fn paint_prompt_canvas(text: String, color: bool) -> String {
    if !color {
        return text;
    }
    match active_background() {
        Some(background) => {
            let bg_on = format!("\x1b[{}m", bg_seq(&background));
            let mut out = String::with_capacity(text.len() + 32);
            for (index, part) in text.split("\x1b[0m").enumerate() {
                if index > 0 {
                    out.push_str("\x1b[0m");
                }
                out.push_str(&bg_on);
                out.push_str(part);
            }
            out
        }
        None => text,
    }
}

/// Clear the viewport with the active background so the whole screen matches
/// the selected theme.
pub fn clear_screen(color: bool) {
    if !color {
        return;
    }
    let mut out = std::io::stdout().lock();
    let bg = active_background()
        .map(|hex| format!("\x1b[{}m", bg_seq(&hex)))
        .unwrap_or_default();
    let _ = std::io::Write::write_all(&mut out, format!("\x1b[0m{bg}\x1b[2J\x1b[H").as_bytes());
    let _ = std::io::Write::flush(&mut out);
}

/// Reset terminal attributes when leaving interactive mode.
pub fn reset_canvas() {
    let mut out = std::io::stdout().lock();
    let _ = std::io::Write::write_all(&mut out, b"\x1b[0m");
    let _ = std::io::Write::flush(&mut out);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_breaks_long_tokens() {
        let url = "http://export.arxiv.org/api/query?search_query=all:%22context+rot%22&start=0&max_results=1";
        let lines = wrap_plain(url, 24);
        assert!(lines.len() > 1);
        for line in &lines {
            assert!(line.chars().count() <= 24, "line too wide: {line}");
        }
        assert_eq!(lines.concat(), url);
    }

    #[test]
    fn wrap_preserves_explicit_newlines() {
        let lines = wrap_plain("first line\n\nthird line", 20);
        assert_eq!(lines, vec!["first line", "", "third line"]);
    }

    #[test]
    fn formats_numbers_with_commas() {
        assert_eq!(format_number(0), "0");
        assert_eq!(format_number(999), "999");
        assert_eq!(format_number(1000), "1,000");
        assert_eq!(format_number(524288), "524,288");
    }

    #[test]
    fn truncate_visible_handles_ansi() {
        let styled = "\x1b[1mabcdefghij\x1b[0m";
        let cut = truncate_visible(styled, 5);
        assert_eq!(visible_width(&cut), 5);
        assert!(cut.ends_with("…\x1b[0m"));
        assert_eq!(truncate_visible("short", 10), "short");
    }
}

pub fn short_path(path: &std::path::Path) -> String {
    let raw = path.display().to_string();
    if let Some(home) = dirs::home_dir() {
        let home = home.display().to_string();
        if let Some(rest) = raw.strip_prefix(&home) {
            return format!("~{rest}");
        }
    }
    raw
}
