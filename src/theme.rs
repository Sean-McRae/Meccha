//! Shared terminal theme, color helpers, layout primitives, and text wrapping.
//!
//! Meccha uses a teal/amber identity inspired by its banner art, with
//! lavender for interactive questions and warm signals for status.

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use meccha_stage::width::{cluster_width, clusters, escape_len};
pub mod backdrop;
pub mod characters;
pub mod color;
pub mod look;

pub use look::{choice, choose, open_session};

// The constants are names: `theme::look` says what each one looks like in
// the theme, on the background and in the number of colors at hand. Their
// values are the default theme on a dark terminal.

pub const BRAND: &str = "2dd4bf";
pub const BRAND_BRIGHT: &str = "5eead4";
pub const AMBER: &str = "fbbf24";
pub const LAVENDER: &str = "b1b9f9";
pub const MAGENTA: &str = "ff79c0";
pub const SUCCESS: &str = "5cc873";
pub const ERROR: &str = "ff7a8c";
pub const WARNING: &str = "ffc107";
pub const TEXT: &str = "e8f0ef";
pub const INACTIVE: &str = "b0b7c1";
pub const MUTED: &str = "9ba1ab";
pub const SUBTLE: &str = "777d88";
/// The faint band behind the user's own words.
pub const BAND: &str = "2a2e33";
/// Whatever is behind everything: what a fading color fades into.
pub const BACKDROP: &str = "backdrop";

pub const DIFF_ADD_BG: &str = "1c4a27";
pub const DIFF_DEL_BG: &str = "5f2230";
/// Word-level emphasis inside a changed line.
pub const DIFF_ADD_WORD: &str = "2a6d3c";
pub const DIFF_DEL_WORD: &str = "8c3a4c";
/// Dimmed diff backgrounds for rejected or superseded changes.
pub const DIFF_ADD_DIM: &str = "34453a";
pub const DIFF_DEL_DIM: &str = "4d363b";

/// Permission-mode signal colors (composer border and footer).
pub const MODE_PLAN: &str = "58a89d";
pub const MODE_ACCEPT: &str = "bb99ff";
pub const MODE_BYPASS: &str = ERROR;
/// Composer border for `!` shell mode and `#` memory mode.
pub const MODE_SHELL: &str = MAGENTA;
pub const MODE_MEMORY: &str = LAVENDER;
/// The microphone is open.
pub const MODE_VOICE: &str = "ff9e64";

/// How many colors there are to paint with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Depth {
    /// The user's own sixteen.
    Ansi16,
    Ansi256,
    TrueColor,
}

fn terminal_depth() -> Depth {
    static DEPTH: OnceLock<Depth> = OnceLock::new();
    *DEPTH.get_or_init(|| {
        let var = |name: &str| std::env::var(name).unwrap_or_default().to_ascii_lowercase();
        depth_from(&var("MECCHA_TRUECOLOR"), &var("MECCHA_NO_TRUECOLOR"), &var("COLORTERM"), &var("TERM"))
    })
}

fn depth_from(wanted: &str, unwanted: &str, colorterm: &str, term: &str) -> Depth {
    if wanted == "1" {
        Depth::TrueColor
    } else if matches!(term, "linux" | "ansi" | "cygwin" | "xterm-color") || term.ends_with("16color") || term.starts_with("vt") {
        Depth::Ansi16
    } else if unwanted != "1" && (colorterm.contains("truecolor") || colorterm.contains("24bit")) {
        Depth::TrueColor
    } else {
        Depth::Ansi256
    }
}

/// Colors to paint with, on this terminal and in this theme.
pub fn depth() -> Depth {
    if look::with(|look| look.choice.theme.own_colors) { Depth::Ansi16 } else { terminal_depth() }
}

pub fn use_truecolor() -> bool {
    depth() == Depth::TrueColor
}

/// True when what Meccha prints stands on a light background: the terminal's
/// or the theme's own. The one answer for the whole program.
pub fn light_background() -> bool {
    look::with(|look| look.light)
}

/// The color a token (or any `rrggbb`) has now.
pub fn rgb(token: &str) -> color::Rgb {
    look::with(|look| look.rgb(token))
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

/// A role in the user's own sixteen colors. Greys are the text color, dim:
/// bright black is invisible in some palettes.
fn ansi16(token: &str) -> &'static str {
    match token {
        BRAND | BRAND_BRIGHT | MODE_PLAN => "36",
        SUCCESS | CODE_STRING => "32",
        ERROR => "31",
        AMBER | WARNING | MODE_VOICE | CODE_NUMBER => "33",
        LAVENDER | MAGENTA | MODE_ACCEPT | CODE_KEYWORD => "35",
        MUTED | SUBTLE => "2",
        _ => "39",
    }
}

fn color_seq(lead: u8, (r, g, b): color::Rgb) -> String {
    match depth() {
        Depth::TrueColor => format!("{lead};2;{r};{g};{b}"),
        _ => format!("{lead};5;{}", color::rgb_to_256((r, g, b))),
    }
}

fn fg_seq(hex: &str) -> String {
    if depth() == Depth::Ansi16 {
        return ansi16(hex).to_string();
    }
    // Text is the terminal's own foreground, unless Meccha paints the
    // background: then the terminal's may not be readable on it.
    if hex == TEXT && look::with(|look| look.canvas.is_none()) {
        return "39".to_string();
    }
    color_seq(38, rgb(hex))
}

fn bg_seq(hex: &str) -> String {
    color_seq(48, rgb(hex))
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
    if !is_terminal || std::env::var("TERM").is_ok_and(|term| term == "dumb") {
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
        // Sixteen colors have no quiet backgrounds.
        _ if depth() == Depth::Ansi16 => (fg, None),
        _ => (fg, bg),
    };
    let mut codes: Vec<String> = Vec::new();
    if !attrs.is_empty() {
        codes.push(attrs.to_string());
    }
    match fg.unwrap_or(TEXT) {
        // On a background of ours, never the terminal's own foreground.
        TEXT if bg.is_some() => codes.push(color_seq(38, rgb(TEXT))),
        _ => codes.extend(fg.map(fg_seq)),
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

/// Display columns of text that may carry escape sequences.
pub use meccha_stage::width::visible_width;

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

/// Display columns of plain text (no ANSI), counted by grapheme cluster as
/// this terminal draws them.
pub use meccha_stage::width::str_width;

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
            let mut clusters: Vec<&str> = clusters(word).map(|(_, c)| c).collect();
            while !clusters.is_empty() {
                let space = usize::from(!current.is_empty());
                let room = width.saturating_sub(str_width(&current) + space);
                if room == 0 {
                    lines.push(std::mem::take(&mut current));
                    continue;
                }
                let word_w: usize = clusters.iter().map(|c| cluster_width(c)).sum();
                let fills = breaks_anywhere(clusters[0].chars().next().unwrap_or(' '));
                if word_w <= room {
                    if space == 1 {
                        current.push(' ');
                    }
                    current.extend(clusters.drain(..));
                } else if current.is_empty() || (fills && cluster_width(clusters[0]) <= room) {
                    if space == 1 {
                        current.push(' ');
                    }
                    let mut used = 0usize;
                    let mut take = 0usize;
                    for c in &clusters {
                        let w = cluster_width(c);
                        if used + w > room && take > 0 {
                            break;
                        }
                        used += w;
                        take += 1;
                    }
                    current.extend(clusters.drain(..take));
                    if !clusters.is_empty() {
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

/// Text a person is asked to agree to, with nothing hidden: characters that
/// would move the cursor, change the order of the text or take no room are
/// shown as marks (`␍`, `␛`, `⟨U+202E⟩`). Newlines, tabs, and what scripts and
/// emoji need to join stay as they are.
pub fn reveal_controls(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\n' | '\t' => out.push(c),
            '\r' if chars.peek() == Some(&'\n') => {}
            '\0'..='\u{1f}' => out.extend(char::from_u32(0x2400 + c as u32)),
            '\u{7f}' => out.push('␡'),
            '\u{80}'..='\u{9f}' | '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}' => {
                out.push_str(&format!("⟨U+{:04X}⟩", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}

/// [`reveal_controls`] for every string in a value, keys included.
pub fn reveal_controls_in(value: &serde_json::Value) -> serde_json::Value {
    use serde_json::Value;
    match value {
        Value::String(text) => Value::String(reveal_controls(text)),
        Value::Array(items) => Value::Array(items.iter().map(reveal_controls_in).collect()),
        Value::Object(map) => Value::Object(map.iter().map(|(k, v)| (reveal_controls(k), reveal_controls_in(v))).collect()),
        other => other.clone(),
    }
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
            for (_, c) in clusters(&w) {
                let cw = cluster_width(c);
                if row_w + cw > width {
                    out.push(std::mem::take(&mut row));
                    row = cont.clone();
                    row_w = cont_w;
                    cont_row = true;
                }
                row.push_str(c);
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
    let mut rest = text;
    'text: while !rest.is_empty() {
        let end = rest.find('\x1b').unwrap_or(rest.len());
        for (_, cluster) in clusters(&rest[..end]).filter(|(_, c)| !matches!(*c, "\r" | "\n" | "\r\n")) {
            let w = cluster_width(cluster);
            if width + w + 1 > max {
                break 'text;
            }
            out.push_str(cluster);
            width += w;
        }
        rest = &rest[end..];
        let len = if rest.is_empty() { 0 } else { escape_len(rest) };
        has_escape |= len > 0;
        out.push_str(&rest[..len]);
        rest = &rest[len..];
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

/// The background Meccha paints, if it does (never from sixteen colors, of
/// which none is the right one).
pub fn active_canvas() -> Option<color::Rgb> {
    look::with(|look| look.canvas).filter(|_| depth() != Depth::Ansi16)
}

/// The colors of plain text on the canvas, to start a line with and to go
/// back to after every reset.
fn canvas_seq() -> Option<String> {
    let canvas = active_canvas()?;
    Some(format!("\x1b[{};{}m", color_seq(38, rgb(TEXT)), color_seq(48, canvas)))
}

/// Paint a full-width background canvas behind each output line when a theme
/// with a background is active. ANSI resets inside styled spans re-apply the
/// canvas so the background is continuous across the whole line.
pub fn paint_canvas(text: &str, color: bool) -> String {
    if !color || monochrome() {
        return text.to_string();
    }
    let Some(base) = canvas_seq() else {
        return text.to_string();
    };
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
        out.push_str(&base);
        out.push_str(&line.replace("\x1b[0m", &format!("\x1b[0m{base}")));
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

/// An erase sequence that leaves the canvas behind, not the terminal's own
/// background.
pub fn on_canvas(erase: &str) -> String {
    match canvas_seq().filter(|_| !monochrome()) {
        Some(base) => format!("{base}{erase}\x1b[0m"),
        None => erase.to_string(),
    }
}

/// The mark of what Meccha is doing now, `elapsed` into it. It is the one
/// thing on a screen that may move; with less motion it only changes color
/// or stands still.
pub fn working_mark(elapsed: std::time::Duration, color: bool) -> String {
    let ms = elapsed.as_millis();
    match crate::motion::level() {
        crate::motion::Motion::Full => {
            let (frames, each) = look::with(|look| look.choice.theme.mark);
            paint_hex(BRAND, frames[(ms / each as u128) as usize % frames.len()], color)
        }
        crate::motion::Motion::Subtle => paint_hex(if ms / 1000 % 2 == 0 { BRAND } else { BRAND_BRIGHT }, glyph::BULLET, color),
        crate::motion::Motion::Off => paint_hex(BRAND, glyph::BULLET, color),
    }
}

/// The theme's glyphs for a voice from silent to loud.
pub fn voice_ramp() -> [char; 8] {
    look::with(|look| look.choice.theme.voice)
}

/// `t` (0 to 1) of the way from one role to another, as a color for
/// [`paint_hex`]. With sixteen colors the nearer of the two.
pub fn blend(from: &str, to: &str, t: f32) -> String {
    if depth() == Depth::Ansi16 {
        return if t < 0.5 { from } else { to }.to_string();
    }
    color::to_hex(color::mix(rgb(from), rgb(to), t))
}

/// `text` running from one role to another, column by column: in 16 steps,
/// in 4 with 256 colors, and with fewer in the first role alone.
pub fn gradient(text: &str, from: &str, to: &str, color: bool) -> String {
    let steps = match depth() {
        _ if !color || monochrome() => 1,
        Depth::Ansi16 => 1,
        Depth::Ansi256 => 4,
        Depth::TrueColor => 16,
    };
    if steps == 1 {
        return paint_hex(from, text, color);
    }
    let width = visible_width(text).max(1);
    let (mut out, mut run, mut at, mut now) = (String::new(), String::new(), 0, 0);
    let paint = |run: &str, step: usize| paint_hex(&blend(from, to, step as f32 / (steps - 1) as f32), run, true);
    for ch in text.chars() {
        let step = at * steps / width;
        if step != now && !run.is_empty() {
            out.push_str(&paint(&run, now));
            run.clear();
        }
        now = step;
        run.push(ch);
        at += char_width(ch);
    }
    out + &paint(&run, now)
}

/// The row of something that takes a while: the working mark, what is
/// happening, and in parentheses the time so far and `notes`.
pub fn working_row(elapsed: std::time::Duration, label: &str, notes: &[&str], color: bool) -> String {
    let clock = (!crate::motion::screen_reader()).then(|| format!("{}s", elapsed.as_secs()));
    let notes: Vec<&str> = clock.as_deref().into_iter().chain(notes.iter().copied()).collect();
    let notes = if notes.is_empty() { String::new() } else { paint_hex(MUTED, &format!(" ({})", notes.join(" · ")), color) };
    format!("{} {}{notes}", working_mark(elapsed, color), paint_hex(BRAND, label, color))
}

/// The canvas that rows drawn in place stand on; empty without one.
pub fn canvas() -> String {
    canvas_seq().filter(|_| !monochrome()).unwrap_or_default()
}

/// Clear the screen (Ctrl+L), painting the canvas color when one is set.
/// The visible rows are first scrolled into scrollback, so nothing is lost.
pub fn clear_screen(color: bool) {
    if !std::io::IsTerminal::is_terminal(&std::io::stdout()) {
        return;
    }
    let mut out = std::io::stdout().lock();
    let bg = if color && !monochrome() { canvas_seq().unwrap_or_default() } else { String::new() };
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
    fn a_gradient_keeps_its_text_and_has_few_colors() {
        for text in ["", "x", "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━", "日本語 text"] {
            let painted = gradient(text, BRAND, BACKDROP, true);
            assert_eq!(crate::viewer::lines::strip_ansi(&painted), text);
            assert!(painted.matches("\x1b[0m").count() <= 16, "{painted:?}");
            assert_eq!(gradient(text, BRAND, BACKDROP, false), text);
        }
    }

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
        // Only a folder inside it: /home/ann is not in /home/an.
        if let Some(rest) = raw.strip_prefix(&home).filter(|rest| rest.is_empty() || rest.starts_with('/')) {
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
    fn the_number_of_colors_comes_from_the_terminal() {
        assert_eq!(depth_from("", "", "truecolor", "xterm-256color"), Depth::TrueColor);
        assert_eq!(depth_from("", "1", "truecolor", "xterm-256color"), Depth::Ansi256);
        assert_eq!(depth_from("", "", "", "xterm"), Depth::Ansi256);
        assert_eq!(depth_from("", "", "", "linux"), Depth::Ansi16);
    }

    #[test]
    fn text_on_a_band_has_its_own_color() {
        // On the terminal's background it is the terminal's; on ours never.
        assert_eq!(paint_hex(TEXT, "a", true), "\x1b[39ma\x1b[0m");
        for fg in [None, Some(TEXT)] {
            let row = style_hex(fg, Some(BAND), "", "a", true);
            assert!(row.contains("38;") && !row.contains("39"), "{row:?}");
        }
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
pub const CODE_INLINE: &str = LAVENDER;
/// Light syntax tint for fenced code blocks.
pub const CODE_KEYWORD: &str = "c792ea";
pub const CODE_STRING: &str = "c3e88d";
pub const CODE_NUMBER: &str = "f78c6c";
