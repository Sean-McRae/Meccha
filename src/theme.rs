//! Shared terminal theme, color helpers, layout primitives, and text wrapping.
//!
//! Meccha uses a teal/amber identity inspired by its banner art, with
//! lavender for interactive questions and warm signals for status.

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
pub const MUTED: &str = "8b8f98";
pub const SUBTLE: &str = "505662";

pub const DIFF_ADD_BG: &str = "225c2b";
pub const DIFF_DEL_BG: &str = "7a2936";
/// Word-level emphasis inside a changed line.
pub const DIFF_ADD_WORD: &str = "38a660";
pub const DIFF_DEL_WORD: &str = "b3596b";
/// Dimmed diff backgrounds for rejected or superseded changes.
pub const DIFF_ADD_DIM: &str = "47584a";
pub const DIFF_DEL_DIM: &str = "69484d";

/// Permission-mode signal colors (composer border and footer).
pub const MODE_PLAN: &str = "48968c";
pub const MODE_ACCEPT: &str = "af87ff";
pub const MODE_BYPASS: &str = "ff6b80";
/// Composer border for `!` shell mode and `#` memory mode.
pub const MODE_SHELL: &str = "fd5db1";
pub const MODE_MEMORY: &str = "b1b9f9";
/// The microphone is open.
pub const MODE_VOICE: &str = "ff9e64";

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

// ── Palette ─────────────────────────────────────────────────────────────────
//
// The constants above are the dark palette and double as token names: every
// paint call routes its hex through `palette`, which swaps in the light
// palette on light terminals. Call sites never change.

/// Light-background equivalents of the dark tokens.
const LIGHT_PALETTE: &[(&str, &str)] = &[
    (BRAND, "0f766e"),
    (BRAND_BRIGHT, "0d9488"),
    (AMBER, "b45309"),
    (LAVENDER, "5b5bd6"),
    (MAGENTA, "bf3989"),
    (SUCCESS, "1a7f37"),
    (ERROR, "cf222e"),
    (WARNING, "9a6700"),
    (INACTIVE, "57606a"),
    (MUTED, "6b7280"),
    (SUBTLE, "d0d7de"),
    (DIFF_ADD_BG, "dafbe1"),
    (DIFF_DEL_BG, "ffebe9"),
    (DIFF_ADD_WORD, "aceebb"),
    (DIFF_DEL_WORD, "ffcecb"),
    (DIFF_ADD_DIM, "eef6f0"),
    (DIFF_DEL_DIM, "fbf0ef"),
    (MODE_PLAN, "0f766e"),
    (MODE_ACCEPT, "8250df"),
    (MODE_VOICE, "bc4c00"),
    (CODE_KEYWORD, "8250df"),
    (CODE_STRING, "116329"),
    (CODE_NUMBER, "953800"),
];

static LIGHT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

/// True when the terminal has a light background: `MECCHA_THEME=light|dark`
/// decides when set, otherwise `COLORFGBG` (`fg;bg`, background 7 or 9–15 is
/// light). Unknown means dark.
pub fn light_background() -> bool {
    *LIGHT.get_or_init(|| {
        detect_light(
            std::env::var("MECCHA_THEME").ok().as_deref(),
            std::env::var("COLORFGBG").ok().as_deref(),
        )
    })
}

/// Force the light or dark palette (e.g. from config) before anything paints.
pub fn set_light_background(light: bool) {
    let _ = LIGHT.set(light);
}

fn detect_light(theme: Option<&str>, colorfgbg: Option<&str>) -> bool {
    match theme.map(|t| t.trim().to_ascii_lowercase()) {
        Some(t) if t == "light" => return true,
        Some(t) if t == "dark" => return false,
        _ => {}
    }
    colorfgbg
        .and_then(|v| v.rsplit(';').next())
        .and_then(|bg| bg.trim().parse::<u8>().ok())
        .map(|bg| bg == 7 || (9..=15).contains(&bg))
        .unwrap_or(false)
}

/// The hex to paint for a token on this terminal.
pub fn palette(hex: &str) -> &str {
    if light_background() {
        if let Some((_, light)) = LIGHT_PALETTE.iter().find(|(dark, _)| *dark == hex) {
            return light;
        }
    }
    hex
}

/// Diff bands are unreadable below truecolor; there they become a colored
/// foreground instead (DESIGN.md: color only the sign and text).
fn band_foreground(bg: &str) -> Option<&'static str> {
    match bg {
        DIFF_ADD_BG | DIFF_ADD_WORD | DIFF_ADD_DIM => Some(SUCCESS),
        DIFF_DEL_BG | DIFF_DEL_WORD | DIFF_DEL_DIM => Some(ERROR),
        _ => None,
    }
}

fn fg_seq(hex: &str) -> String {
    // Primary text follows the terminal's own foreground so light and dark
    // terminals both stay readable.
    if hex == TEXT {
        return "39".to_string();
    }
    let (r, g, b) = hex_rgb(palette(hex));
    if use_truecolor() {
        format!("38;2;{r};{g};{b}")
    } else {
        format!("38;5;{}", rgb_to_256(r, g, b))
    }
}

fn bg_seq(hex: &str) -> String {
    let (r, g, b) = hex_rgb(palette(hex));
    if use_truecolor() {
        format!("48;2;{r};{g};{b}")
    } else {
        format!("48;5;{}", rgb_to_256(r, g, b))
    }
}

/// Set when the user asked for no color (`NO_COLOR`, `--no-color`) on a real
/// terminal: output keeps its attributes (bold, dim, italic, reverse) but no
/// foreground or background colors, per the NO_COLOR convention.
static MONOCHROME: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn monochrome() -> bool {
    MONOCHROME.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn set_monochrome(on: bool) {
    MONOCHROME.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Whether output to a stream may carry escape sequences at all. A terminal
/// always gets styling; with `NO_COLOR` or `--no-color` it is monochrome
/// (attributes only). Pipes and files get plain text.
pub fn styling_enabled(no_color_flag: bool, is_terminal: bool) -> bool {
    if !is_terminal {
        return false;
    }
    if no_color_flag || std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()) {
        set_monochrome(true);
    }
    true
}

/// The attribute that stands in for a semantic color in monochrome mode.
fn mono_attr(fg: &str) -> Option<&'static str> {
    match fg {
        MUTED | SUBTLE => Some("2"),
        ERROR => Some("1"),
        _ => None,
    }
}

/// Keep only non-color SGR parameters (bold, dim, italic, underline,
/// reverse…) of a raw `a;b;c` code list.
fn strip_color_params(code: &str) -> String {
    let parts: Vec<&str> = code.split(';').collect();
    let mut out: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < parts.len() {
        let p = parts[i];
        match p.parse::<u16>().unwrap_or(0) {
            38 | 48 => {
                // 38;5;n or 38;2;r;g;b
                i += if parts.get(i + 1) == Some(&"2") { 5 } else { 3 };
                continue;
            }
            30..=37 | 39 | 40..=47 | 49 | 90..=97 | 100..=107 => {}
            _ => out.push(p),
        }
        i += 1;
    }
    out.join(";")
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
    if monochrome() {
        let mut codes: Vec<&str> = Vec::new();
        if !attrs.is_empty() {
            codes.push(attrs);
        }
        if let Some(attr) = fg.and_then(mono_attr) {
            if !attrs.split(';').any(|a| a == attr) {
                codes.push(attr);
            }
        }
        if codes.is_empty() {
            return text.to_string();
        }
        return format!("\x1b[{}m{}\x1b[0m", codes.join(";"), text);
    }
    let (fg, bg) = match bg.and_then(band_foreground) {
        Some(band_fg) if !use_truecolor() => (
            Some(fg.filter(|f| *f != TEXT).unwrap_or(band_fg)),
            None,
        ),
        _ => (fg, bg),
    };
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
    if color && monochrome() {
        let code = strip_color_params(code);
        if code.is_empty() {
            return text.to_string();
        }
        format!("\x1b[{code}m{text}\x1b[0m")
    } else if color {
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
        width += char_width(ch);
    }
    width
}

/// Display columns for one character (wide CJK/emoji take 2, combining marks 0).
pub fn char_width(ch: char) -> usize {
    unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0)
}

/// Chinese and Japanese text has no spaces between words: a line may break
/// before any ideograph, kana or full-width form, so a run of it fills the
/// row instead of jumping whole to the next one. (Korean uses spaces and
/// wraps at them like Latin text.)
pub fn breaks_anywhere(ch: char) -> bool {
    matches!(ch as u32,
        0x2E80..=0x2FDF | 0x3000..=0x303F | 0x3040..=0x30FF | 0x31F0..=0x31FF | 0x3400..=0x4DBF
        | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0xFF00..=0xFF60 | 0x20000..=0x3FFFF)
}

/// Display columns of plain text (no ANSI).
pub fn str_width(text: &str) -> usize {
    unicode_width::UnicodeWidthStr::width(text)
}

pub fn pad_visible(text: &str, target: usize) -> String {
    let width = visible_width(text);
    if width >= target {
        text.to_string()
    } else {
        format!("{}{}", text, " ".repeat(target - width))
    }
}

fn ioctl_width(fd: libc::c_int) -> Option<usize> {
    let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
    let ok = unsafe { libc::ioctl(fd, libc::TIOCGWINSZ, &mut ws) } == 0;
    (ok && ws.ws_col > 0).then_some(ws.ws_col as usize)
}

fn query_terminal_width() -> usize {
    // Ask the kernel directly: no subprocesses, correct after resizes.
    for fd in [libc::STDOUT_FILENO, libc::STDERR_FILENO, libc::STDIN_FILENO] {
        if let Some(width) = ioctl_width(fd) {
            return width.max(MIN_WIDTH);
        }
    }
    if let Ok(tty) = std::fs::File::open("/dev/tty") {
        use std::os::unix::io::AsRawFd;
        if let Some(width) = ioctl_width(tty.as_raw_fd()) {
            return width.max(MIN_WIDTH);
        }
    }
    std::env::var("COLUMNS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|w| *w > 0)
        .map(|w| w.max(MIN_WIDTH))
        .unwrap_or(80)
}

/// Narrowest layout Meccha renders for; smaller terminals simply wrap.
pub const MIN_WIDTH: usize = 40;
/// Widest column prose, boxes, and rules use, for readability on wide screens.
pub const MAX_CONTENT_WIDTH: usize = 120;

/// Width for boxes, rules, and wrapped prose: the terminal width capped at
/// [`MAX_CONTENT_WIDTH`]. Use this instead of `terminal_width()` for layout.
pub fn content_width() -> usize {
    terminal_width().min(MAX_CONTENT_WIDTH)
}

static WIDTH_CACHE: Mutex<Option<(Instant, usize)>> = Mutex::new(None);

/// Terminal width in columns, with a short cache so per-keystroke hints do not
/// spawn a subprocess on every refresh.
pub fn terminal_width() -> usize {
    if let Ok(mut cache) = WIDTH_CACHE.lock() {
        if let Some((at, width)) = *cache {
            if at.elapsed() < Duration::from_millis(150) {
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
                let room = width.saturating_sub(str_width(&current) + space);
                if room == 0 {
                    lines.push(std::mem::take(&mut current));
                    continue;
                }
                let word_w: usize = chars.iter().map(|c| char_width(*c)).sum();
                if word_w <= room {
                    if space == 1 {
                        current.push(' ');
                    }
                    current.extend(chars.drain(..));
                } else if current.is_empty() || (breaks_anywhere(chars[0]) && char_width(chars[0]) <= room) {
                    if space == 1 {
                        current.push(' ');
                    }
                    let mut used = 0usize;
                    let mut take = 0usize;
                    for c in &chars {
                        let w = char_width(*c);
                        if used + w > room && take > 0 {
                            break;
                        }
                        used += w;
                        take += 1;
                    }
                    current.extend(chars.drain(..take));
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

/// Wrap a hint or status message: between its ` · ` segments first (no row
/// ends in a separator), then between words, and never inside a `code`
/// span, so a command such as `meccha config set-provider` is never split
/// across rows. Only a single word wider than the row is broken.
pub fn wrap_hint(text: &str, width: usize) -> Vec<String> {
    let width = width.max(8);
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    for segment in text.split(" · ") {
        let candidate = if current.is_empty() { segment.to_string() } else { format!("{current} · {segment}") };
        if str_width(&candidate) <= width {
            current = candidate;
            continue;
        }
        if !current.is_empty() {
            lines.push(std::mem::take(&mut current));
        }
        if str_width(segment) <= width {
            current = segment.to_string();
            continue;
        }
        let mut rows = wrap_words_keeping_code(segment, width);
        current = rows.pop().unwrap_or_default();
        lines.extend(rows);
    }
    if !current.is_empty() || lines.is_empty() {
        lines.push(current);
    }
    lines
}

/// Greedy word wrap where a `code span` (spaces included) is one word.
fn wrap_words_keeping_code(text: &str, width: usize) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    let mut word = String::new();
    let mut in_code = false;
    for ch in text.chars() {
        if ch == '`' {
            in_code = !in_code;
        }
        if ch == ' ' && !in_code {
            if !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
            continue;
        }
        word.push(ch);
    }
    if !word.is_empty() {
        words.push(word);
    }
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    for word in words {
        let candidate = if current.is_empty() { word.clone() } else { format!("{current} {word}") };
        if str_width(&candidate) <= width {
            current = candidate;
            continue;
        }
        if !current.is_empty() {
            lines.push(std::mem::take(&mut current));
        }
        if str_width(&word) <= width {
            current = word;
        } else {
            let mut parts = wrap_plain(&word, width);
            current = parts.pop().unwrap_or_default();
            lines.extend(parts);
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

/// Wrap text exactly as written, for commands and code: indentation, blank
/// lines, and runs of spaces are kept (tabs become four spaces). A long
/// line breaks between words and continues `hang` columns deeper than its
/// own indent; a word too long for any row is split where the row ends, so
/// a short word is never left alone before it (`cd /very/long/path`).
pub fn wrap_verbatim(text: &str, width: usize, hang: usize) -> Vec<String> {
    let width = width.max(8);
    let mut out = Vec::new();
    for raw in text.split('\n') {
        let line = raw.trim_end_matches('\r').replace('\t', "    ");
        if str_width(&line) <= width {
            out.push(line);
            continue;
        }
        let indent = (line.len() - line.trim_start_matches(' ').len()).min(width / 2);
        let cont = " ".repeat((indent + hang).min(width / 2));
        let cont_w = cont.len();
        // (spaces, word) pairs; the first pair carries the indent.
        let mut pairs: Vec<(String, String)> = Vec::new();
        let mut spaces = String::new();
        let mut word = String::new();
        for c in line.chars() {
            if c == ' ' {
                if !word.is_empty() {
                    pairs.push((std::mem::take(&mut spaces), std::mem::take(&mut word)));
                }
                spaces.push(c);
            } else {
                word.push(c);
            }
        }
        if !word.is_empty() || !spaces.is_empty() {
            pairs.push((spaces, word));
        }
        let mut row = String::new();
        let mut row_w = 0usize;
        // `fresh`: the row holds only its indent; `cont_row`: it is a
        // continuation, where the spaces at the break are dropped.
        let mut fresh = true;
        let mut cont_row = false;
        for (sp, w) in pairs {
            let sp_w = if fresh && cont_row { 0 } else { sp.len() };
            let w_w = str_width(&w);
            if row_w + sp_w + w_w <= width {
                if sp_w > 0 {
                    row.push_str(&sp);
                }
                row.push_str(&w);
                row_w += sp_w + w_w;
                fresh = w.is_empty() && fresh;
                continue;
            }
            if !fresh && w_w <= width - cont_w {
                // Move the word to a fresh continuation row.
                out.push(std::mem::take(&mut row));
                row = cont.clone();
                row.push_str(&w);
                row_w = cont_w + w_w;
                fresh = false;
                cont_row = true;
                continue;
            }
            // Too long for any row: fill this row, then continue below.
            if row_w + sp_w < width && sp_w > 0 {
                row.push_str(&sp);
                row_w += sp_w;
            }
            for c in w.chars() {
                let cw = char_width(c);
                if row_w + cw > width {
                    out.push(std::mem::take(&mut row));
                    row = cont.clone();
                    row_w = cont_w;
                    cont_row = true;
                }
                row.push(c);
                row_w += cw;
            }
            fresh = false;
        }
        if !row.trim().is_empty() || row.is_empty() {
            out.push(row);
        }
    }
    out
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
        let w = char_width(ch);
        if width + w + 1 > max {
            break;
        }
        out.push(ch);
        width += w;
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
    if !color || monochrome() {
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
/// Clear the screen (Ctrl+L), painting the canvas color when one is set.
/// The visible rows are first scrolled into scrollback, so nothing is lost.
pub fn clear_screen(color: bool) {
    if !std::io::IsTerminal::is_terminal(&std::io::stdout()) {
        return;
    }
    let mut out = std::io::stdout().lock();
    let bg = if color {
        active_background()
            .map(|hex| format!("\x1b[{}m", bg_seq(&hex)))
            .unwrap_or_default()
    } else {
        String::new()
    };
    let push = "\n".repeat(crate::input::terminal_height());
    let reset = if color { "\x1b[0m" } else { "" };
    let _ = std::io::Write::write_all(&mut out, format!("{reset}{push}{bg}\x1b[H\x1b[2J").as_bytes());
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
    use super::wrap_verbatim;

    #[test]
    fn hints_wrap_between_segments_and_never_inside_a_command() {
        let text = "No provider configured · export ANTHROPIC_API_KEY, or run meccha config set-provider";
        assert_eq!(
            super::wrap_hint(text, 74),
            vec!["No provider configured", "export ANTHROPIC_API_KEY, or run meccha config set-provider"]
        );
        let text = "Add .meccha/skills/<name>/SKILL.md, or run `meccha evolve --apply` after a session";
        let rows = super::wrap_hint(text, 60);
        assert!(rows.iter().any(|r| r.contains("`meccha evolve --apply`")), "{rows:?}");
        assert!(rows.iter().all(|r| super::str_width(r) <= 60), "{rows:?}");
        assert_eq!(super::wrap_hint("short", 40), vec!["short"]);
    }

    #[test]
    fn cjk_runs_fill_the_row_instead_of_jumping_to_the_next() {
        let rows = super::wrap_plain("Unicode check: 日本語のテキストが正しく折り返されるか確認します", 30);
        assert!(rows[0].starts_with("Unicode check: 日本"), "{rows:?}");
        assert!(rows.iter().all(|r| super::str_width(r) <= 30), "{rows:?}");
        assert_eq!(rows.concat().replace(' ', ""), "Unicodecheck:日本語のテキストが正しく折り返されるか確認します");
        // Latin words still move whole to the next row.
        assert_eq!(super::wrap_plain("alpha beta gamma", 12), vec!["alpha beta", "gamma"]);
        // Korean wraps at its spaces.
        assert_eq!(super::wrap_plain("안녕하세요 세계입니다", 12), vec!["안녕하세요", "세계입니다"]);
    }

    #[test]
    fn collapsed_counts_read_in_the_singular_for_one_line() {
        assert_eq!(super::more_lines(1), "… +1 line");
        assert_eq!(super::more_lines(12), "… +12 lines");
    }

    #[test]
    fn verbatim_wrap_keeps_spacing_and_hangs() {
        let code = "python3 - <<'PY'\nimport sys\n\nfor x in y:\n    if  x:\n\tprint(x)\nPY";
        assert_eq!(
            wrap_verbatim(code, 40, 2),
            vec!["python3 - <<'PY'", "import sys", "", "for x in y:", "    if  x:", "    print(x)", "PY"]
        );
        // Long lines break between words with a hanging indent under their own indent.
        let rows = wrap_verbatim("    echo one two three four five six", 20, 2);
        assert_eq!(rows, vec!["    echo one two", "      three four", "      five six"]);
        assert!(rows.iter().all(|r| super::str_width(r) <= 20));
        // A short word stays with a token too long for any row.
        let rows = wrap_verbatim("cd /tmp/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa && ls", 20, 2);
        assert_eq!(rows[0], "cd /tmp/aaaaaaaaaaaa");
        assert!(rows.iter().all(|r| super::str_width(r) <= 20), "{rows:?}");
        assert!(rows.last().unwrap().ends_with("a && ls"), "{rows:?}");
        assert!(rows[1..].iter().all(|r| r.starts_with("  ")));
        for width in [8, 13, 31, 80, 200] {
            for row in wrap_verbatim("a  b\tc ddddddddddddddddddddddddddddddddddddd e", width, 2) {
                assert!(super::str_width(&row) <= width.max(8), "{width}: {row:?}");
            }
        }
    }

    #[test]
    fn monochrome_keeps_attributes_and_drops_colors() {
        assert_eq!(super::strip_color_params("1;38;2;10;20;30"), "1");
        assert_eq!(super::strip_color_params("2;3;38;5;244;48;5;17"), "2;3");
        assert_eq!(super::strip_color_params("7"), "7");
        assert_eq!(super::strip_color_params("31;42;97"), "");
        assert_eq!(super::mono_attr(super::MUTED), Some("2"));
        assert_eq!(super::mono_attr(super::ERROR), Some("1"));
        assert_eq!(super::mono_attr(super::BRAND), None);
    }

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

// ───────────────────────────────────────────────────────────────────────────
// Design system
//
// Every interactive surface speaks the same visual grammar:
//
//   ● Tool(target)            tool call header; bullet color = state
//     ⎿  result summary       result, indented under the call
//   ● assistant prose         assistant message, wrapped to content width
//   > user prompt             user turn echo (muted)
//   ✓ / ✗ / ⚠ / · message     status lines, two-space indented
//
// Text is the terminal's own foreground (`TEXT`); secondary information is
// `MUTED`; structure (rules, gutters, borders) is `SUBTLE`. The accent
// (`BRAND`) is reserved for Meccha's own voice: the assistant bullet, the
// prompt chevron, selections, and the spinner. Everything is left-aligned at
// two columns, so the transcript reads as one calm column.
// ───────────────────────────────────────────────────────────────────────────

/// Canonical glyphs. Use these instead of literal characters so the whole UI
/// stays consistent.
pub mod glyph {
    /// Assistant message and tool call bullet.
    pub const BULLET: &str = "●";
    /// Connector under a tool call that introduces its result.
    pub const RESULT: &str = "⎿";
    /// Prompt chevron and selected-row pointer.
    pub const POINTER: &str = "❯";
    /// User turn echo marker in the transcript.
    pub const USER: &str = ">";
    pub const CHECK: &str = "✓";
    pub const CROSS: &str = "✗";
    pub const WARN: &str = "⚠";
    pub const INFO: &str = "ℹ";
    pub const DOT: &str = "·";
    pub const ELLIPSIS: &str = "…";
    pub const ARROW: &str = "→";
    pub const STOP: &str = "■";
    pub const TODO_OPEN: &str = "☐";
    pub const TODO_DONE: &str = "☒";
    pub const TODO_ACTIVE: &str = "◼";
    pub const RADIO_ON: &str = "◉";
    pub const RADIO_OFF: &str = "○";
    /// An agent that is not working right now (queued or waiting).
    pub const AGENT_IDLE: &str = "◯";
    pub const CHECKBOX_ON: &str = "☒";
    pub const CHECKBOX_OFF: &str = "☐";
    /// Spinner frames, ping-ponged.
    pub const SPINNER: &[&str] = &["·", "✢", "✳", "✶", "✻", "✽", "✻", "✶", "✳", "✢"];
}

/// Two-column left margin used by every block under a bullet.
pub const INDENT: &str = "  ";

/// `  ✓ message` in success color.
pub fn status_ok(message: &str, color: bool) -> String {
    status_line(Some((SUCCESS, glyph::CHECK)), None, message, color)
}

/// `  ✗ message` in error color.
pub fn status_err(message: &str, color: bool) -> String {
    status_line(Some((ERROR, glyph::CROSS)), Some(ERROR), message, color)
}

/// `  ⚠ message` in warning color.
pub fn status_warn(message: &str, color: bool) -> String {
    status_line(Some((WARNING, glyph::WARN)), Some(WARNING), message, color)
}

/// `  message` muted: hints, usage, and secondary notes.
pub fn status_note(message: &str, color: bool) -> String {
    status_line(None, Some(MUTED), message, color)
}

/// One status message, wrapped to the content width with a hanging indent
/// under the text (never hard-wrapped mid-word by the terminal). Messages that
/// already carry styling are printed as they are.
fn status_line(mark: Option<(&str, &str)>, tint: Option<&str>, message: &str, color: bool) -> String {
    let lead = match mark {
        Some((hex, glyph)) => format!("{INDENT}{} ", paint_hex(hex, glyph, color)),
        None => INDENT.to_string(),
    };
    let lead_w = visible_width(&lead);
    let paint = |text: &str| match tint {
        Some(hex) => paint_hex(hex, text, color),
        None => text.to_string(),
    };
    let room = content_width().saturating_sub(lead_w + 1).max(20);
    if message.contains('\x1b') || visible_width(message) <= room {
        return format!("{lead}{}\n", paint(message));
    }
    let mut out = String::new();
    for (index, part) in message.lines().flat_map(|line| wrap_hint(line, room)).enumerate() {
        if index == 0 {
            out.push_str(&lead);
        } else {
            out.push_str(&" ".repeat(lead_w));
        }
        out.push_str(&paint(&part));
        out.push('\n');
    }
    out
}

/// A muted hint wrapped to `width`, with `code` spans shown as commands
/// (primary text, no backticks) instead of literal backticks.
pub fn hint_rows(text: &str, width: usize, color: bool) -> Vec<String> {
    let mut in_code = false;
    wrap_plain(text, width)
        .into_iter()
        .map(|row| {
            let mut out = String::new();
            for (index, part) in row.split('`').enumerate() {
                if index > 0 {
                    in_code = !in_code;
                }
                if part.is_empty() {
                    continue;
                }
                out.push_str(&paint_hex(if in_code { TEXT } else { MUTED }, part, color));
            }
            out
        })
        .collect()
}

/// The first sentence of a description (up to the first `. `), without the
/// closing period: list rows say what a thing is, not its usage notes.
pub fn first_sentence(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match flat.find(". ") {
        Some(i) => flat[..i].to_string(),
        None => flat.trim_end_matches('.').to_string(),
    }
}

/// `… +N lines` (`… +1 line`): how much a collapsed block hides.
pub fn more_lines(hidden: usize) -> String {
    format!("{} +{hidden} {}", glyph::ELLIPSIS, if hidden == 1 { "line" } else { "lines" })
}

/// A section heading: bold text, no decoration.
pub fn heading(title: &str, color: bool) -> String {
    format!("{INDENT}{}\n", paint_bold(TEXT, title, color))
}

/// Aligned `key  value` rows under a heading. Keys are muted, values plain.
pub fn kv_rows(rows: &[(&str, String)], color: bool) -> String {
    let key_w = rows.iter().map(|(k, _)| str_width(k)).max().unwrap_or(0);
    let mut out = String::new();
    for (key, value) in rows {
        let pad = " ".repeat(key_w.saturating_sub(str_width(key)) + 2);
        out.push_str(&format!(
            "{INDENT}{INDENT}{}{pad}{}\n",
            paint_hex(MUTED, key, color),
            value
        ));
    }
    out
}

/// Keyboard hint fragments like `enter to confirm · esc to cancel`, muted with
/// the key names emphasized.
pub fn key_hints(pairs: &[(&str, &str)], color: bool) -> String {
    pairs
        .iter()
        .map(|(key, action)| {
            format!(
                "{} {}",
                style_hex(Some(INACTIVE), None, "1", key, color),
                paint_hex(MUTED, action, color)
            )
        })
        .collect::<Vec<_>>()
        .join(&paint_hex(SUBTLE, " · ", color))
}

/// Display a path relative to `cwd` when it lives inside it, `~/…` when under
/// the home directory, and absolute otherwise.
pub fn display_path(path: &str, cwd: &std::path::Path) -> String {
    let p = std::path::Path::new(path);
    if p.is_absolute() {
        if let Ok(rel) = p.strip_prefix(cwd) {
            let shown = rel.display().to_string();
            return if shown.is_empty() { ".".to_string() } else { shown };
        }
        return short_path(p);
    }
    path.to_string()
}

/// Shorten a path from the left to fit `max` columns, keeping the file name:
/// `…/deep/dir/file.rs`.
pub fn fit_path(path: &str, max: usize) -> String {
    if str_width(path) <= max || max < 6 {
        return path.to_string();
    }
    let parts: Vec<&str> = path.split('/').collect();
    let mut kept: Vec<&str> = Vec::new();
    let mut used = 2usize; // "…/"
    for part in parts.iter().rev() {
        let w = str_width(part) + usize::from(!kept.is_empty());
        if used + w > max {
            break;
        }
        used += w;
        kept.push(part);
    }
    if kept.is_empty() {
        return truncate_visible(path, max);
    }
    kept.reverse();
    format!("…/{}", kept.join("/"))
}

/// Human duration: `840ms`, `4.2s`, `1m 05s`, `1h 02m`.
pub fn format_duration(ms: u64) -> String {
    if ms < 1000 {
        return format!("{ms}ms");
    }
    let secs = ms / 1000;
    if secs < 60 {
        return format!("{:.1}s", ms as f64 / 1000.0);
    }
    if secs < 3600 {
        return format!("{}m {:02}s", secs / 60, secs % 60);
    }
    format!("{}h {:02}m", secs / 3600, (secs % 3600) / 60)
}

/// Compact token counts: `812`, `4.2k`, `1.3M`.
pub fn format_tokens(n: usize) -> String {
    if n < 1000 {
        n.to_string()
    } else if n < 1_000_000 {
        let k = n as f64 / 1000.0;
        if k < 10.0 { format!("{k:.1}k") } else { format!("{}k", k.round() as usize) }
    } else {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    }
}

#[cfg(test)]
mod design_tests {
    use super::*;

    #[test]
    fn hints_show_commands_without_backticks() {
        let rows = hint_rows("Set ANTHROPIC_API_KEY or run `meccha config set-provider`", 80, false);
        assert_eq!(rows, vec!["Set ANTHROPIC_API_KEY or run meccha config set-provider".to_string()]);
        // A command split across rows stays styled as a command.
        let rows = hint_rows("Run `meccha config set-provider` now", 22, true);
        assert!(rows.len() >= 2);
        assert!(rows.iter().all(|r| !r.contains('`')));
    }

    #[test]
    fn wide_chars_count_two_columns() {
        assert_eq!(visible_width("日本"), 4);
        assert_eq!(visible_width("\x1b[1mab\x1b[0m"), 2);
        assert_eq!(wrap_plain("日本語のテキスト", 6), vec!["日本語", "のテキ", "スト"]);
    }

    #[test]
    fn paths_are_shown_relative_and_fit() {
        let cwd = std::path::Path::new("/work/proj");
        assert_eq!(display_path("/work/proj/src/a.rs", cwd), "src/a.rs");
        assert_eq!(display_path("src/a.rs", cwd), "src/a.rs");
        assert_eq!(fit_path("a/b/c/d/file.rs", 12), "…/d/file.rs");
    }

    #[test]
    fn light_background_detection() {
        assert!(detect_light(None, Some("0;15")));
        assert!(detect_light(None, Some("0;default;7")));
        assert!(!detect_light(None, Some("15;0")));
        assert!(!detect_light(None, None));
        assert!(detect_light(Some("light"), Some("15;0")));
        assert!(!detect_light(Some("dark"), Some("0;15")));
    }

    #[test]
    fn durations_and_tokens_are_compact() {
        assert_eq!(format_duration(840), "840ms");
        assert_eq!(format_duration(4200), "4.2s");
        assert_eq!(format_duration(65_000), "1m 05s");
        assert_eq!(format_tokens(812), "812");
        assert_eq!(format_tokens(4210), "4.2k");
        assert_eq!(format_tokens(42_100), "42k");
    }
}

// ── transcript additions ──

/// Inline `code` in assistant prose.
pub const CODE_INLINE: &str = "b1b9f9";
/// Light syntax tint for fenced code blocks.
pub const CODE_KEYWORD: &str = "c792ea";
pub const CODE_STRING: &str = "c3e88d";
pub const CODE_NUMBER: &str = "f78c6c";
