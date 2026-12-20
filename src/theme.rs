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

pub fn wrap_plain(text: &str, width: usize) -> Vec<String> {
    let width = width.max(8);
    if text.trim().is_empty() {
        return vec![String::new()];
    }
    let mut lines = Vec::new();
    let mut current = String::new();
    for word in text.split_whitespace() {
        let word_len = word.chars().count();
        let current_len = current.chars().count();
        if current.is_empty() {
            current = word.to_string();
        } else if current_len + 1 + word_len <= width {
            current.push(' ');
            current.push_str(word);
        } else {
            lines.push(std::mem::take(&mut current));
            current = word.to_string();
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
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
        let line = if visible_width(raw) > inner {
            // Keep ANSI content intact; truncate the plain text form when possible.
            if raw.contains('\x1b') {
                raw.clone()
            } else {
                let mut s: String = raw.chars().take(inner.saturating_sub(1)).collect();
                s.push('…');
                s
            }
        } else {
            raw.clone()
        };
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
