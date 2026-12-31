//! The one voice of Meccha's non-interactive commands: title, rows, table,
//! notice, error, next step. Every subcommand and every argument error
//! prints through here.
//!
//! On a terminal, output follows the design system: two-column indent,
//! `✓ / ✗ / ⚠` status glyphs, muted secondary text, a blank line around each
//! block, the next step last after `→`, commands without backticks and under
//! the name the user typed. Into a pipe or a file the same helpers print the
//! plain lines scripts already read, and those do not change.

use crate::theme::{self, glyph, paint_bold, paint_hex, BRAND, MUTED, SUBTLE, TEXT};
use std::io::{IsTerminal, Write};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::OnceLock;

// ── The program's name ───────────────────────────────────────────────────

/// The name the user typed to start this program (`mech` through its
/// symlink), for the commands Meccha tells them to run.
pub fn program_name() -> &'static str {
    static NAME: OnceLock<String> = OnceLock::new();
    NAME.get_or_init(|| if cfg!(test) { "meccha".to_string() } else { name_of(std::env::args_os().next().as_deref()) })
}

fn name_of(arg0: Option<&std::ffi::OsStr>) -> String {
    let name = arg0.and_then(|a| std::path::Path::new(a).file_name()).and_then(|n| n.to_str()).unwrap_or("");
    let name = name.strip_suffix(".exe").unwrap_or(name);
    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || "-_.".contains(c)) {
        return "meccha".to_string();
    }
    name.to_string()
}

/// `text` with every Meccha command line in it (`meccha sessions list`,
/// `meccha -r 3f2a`) under the name the user typed. The product's own name
/// is left alone.
pub fn as_typed(text: &str) -> String {
    name_commands(text, program_name())
}

fn name_commands(text: &str, name: &str) -> String {
    static COMMAND: OnceLock<regex::Regex> = OnceLock::new();
    if name == "meccha" || !text.contains("meccha") {
        return text.to_string();
    }
    let command = COMMAND.get_or_init(|| {
        let names: Vec<&str> = crate::cli_help::GROUPS.iter().flat_map(|(_, names)| names.iter().copied()).collect();
        regex::Regex::new(&format!(
            r#"(^|\x1b\[[0-9;]*m|[^\w./@-])meccha($|`|\x1b\[| (?:-|"|\[|<|\x1b\[|(?:{})\b))"#,
            names.join("|")
        ))
        .expect("valid regex")
    });
    command.replace_all(text, |c: &regex::Captures| format!("{}{name}{}", &c[1], &c[2])).into_owned()
}

// ── Printing ─────────────────────────────────────────────────────────────

/// Which terminal stream a block was last printed on: 0 none, 1 stdout,
/// 2 stderr. A blank line opens the output and separates the two.
static LAST: AtomicU8 = AtomicU8::new(0);

/// Print a block for people on stdout.
pub fn put(text: &str) {
    if crate::live::on() {
        crate::live::print(text);
    } else if !text.is_empty() {
        open(1, std::io::stdout().is_terminal());
        write_or_leave(&mut std::io::stdout().lock(), text);
    }
}

/// Print a block for people on stderr.
pub fn put_err(text: &str) {
    if !text.is_empty() {
        open(2, std::io::stderr().is_terminal());
        let mut err = std::io::stderr().lock();
        let _ = err.write_all(text.as_bytes());
        let _ = err.flush();
    }
}

/// Print exactly `text` on stdout: JSON, a document, a path to copy.
pub fn raw(text: &str) {
    if crate::live::on() {
        return crate::live::print(text);
    }
    write_or_leave(&mut std::io::stdout().lock(), text);
}

pub fn raw_line(text: &str) {
    raw(&format!("{text}\n"));
}

/// Open the block for a command that writes its own lines to stdout.
pub fn begin() {
    open(1, std::io::stdout().is_terminal());
}

/// The blank line before output on a terminal, once.
fn open(stream: u8, terminal: bool) {
    if terminal && LAST.swap(stream, Ordering::SeqCst) != stream {
        let line: &[u8] = b"\n";
        let _ = if stream == 1 { std::io::stdout().write_all(line) } else { std::io::stderr().write_all(line) };
    }
}

/// The blank line after it, when a command printed anything for people.
pub fn close() {
    match LAST.swap(0, Ordering::SeqCst) {
        1 => write_or_leave(&mut std::io::stdout().lock(), "\n"),
        2 => put_plain_err("\n"),
        _ => {}
    }
}

fn put_plain_err(text: &str) {
    let _ = std::io::stderr().lock().write_all(text.as_bytes());
}

/// A reader that left (`mech sessions list | head`) ends the command
/// quietly, as it does any program.
fn write_or_leave(out: &mut dyn Write, text: &str) {
    let written = out.write_all(text.as_bytes()).and_then(|()| out.flush());
    if written.is_err_and(|e| e.kind() == std::io::ErrorKind::BrokenPipe) {
        crate::tools::shell::leave_for_good();
        std::process::exit(128 + 13);
    }
}

/// `terminal` for a person, `piped` when stdout is read by a program.
pub fn pick<T>(terminal: T, piped: T) -> T {
    if layout_width().is_some() { terminal } else { piped }
}

// ── Notices and errors (stderr) ──────────────────────────────────────────

fn stderr_width() -> Option<usize> {
    std::io::stderr().is_terminal().then(theme::content_width)
}

fn stderr_color() -> bool {
    crate::render::stderr_color_enabled(crate::cli::no_color_requested())
}

/// `  ⚠ text` on stderr.
pub fn warn(text: &str) {
    warn_as(text, &theme::status_warn(text, false));
}

/// [`warn`], with the exact bytes a redirected stderr has always had.
pub fn warn_as(text: &str, piped: &str) {
    match stderr_width() {
        Some(width) => put_err(&marked(Check::Warn, text, width, stderr_color())),
        None => put_err(piped),
    }
}

/// `  · text` on stderr: something to know that is not a problem.
pub fn note_as(text: &str, piped: &str) {
    match stderr_width() {
        Some(width) => put_err(&marked(Check::Info, text, width, stderr_color())),
        None => put_err(piped),
    }
}

/// [`warn`] and what to do about it.
pub fn warn_next(text: &str, next: &str) {
    let color = stderr_color();
    let width = stderr_width();
    let mut out = match width {
        Some(width) => marked(Check::Warn, text, width, color),
        None => format!("  {} {text}\n", glyph::WARN),
    };
    if !next.is_empty() {
        match width {
            Some(_) => out.push_str(&next_step_at(next, 4, width, color)),
            None => out.push_str(&format!("    {}\n", next.replace('`', ""))),
        }
    }
    put_err(&out);
}

/// `  ✗ what`, muted details, and the next step on its own line.
pub fn error_text(what: &str, details: &[String], next: Option<&str>, width: usize, color: bool) -> String {
    let mut out = marked(Check::Fail, what, width, color);
    for detail in details {
        out.push_str(&hint_lines(detail, "    ", "    ", width, color));
    }
    if let Some(next) = next {
        out.push_str(&next_step_at(next, 4, Some(width), color));
    }
    out
}

/// An error that knows its next step. It reads as `what · next` wherever
/// errors are plain text.
#[derive(Debug)]
pub struct WithNext {
    pub what: String,
    pub next: String,
}

impl std::fmt::Display for WithNext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} · {}", self.what, self.next)
    }
}

impl std::error::Error for WithNext {}

pub fn error_next(what: impl Into<String>, next: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(WithNext { what: what.into(), next: next.into() })
}

/// A marked line for people: the state as a glyph, the text to read beside
/// it, wrapped under itself.
fn marked(state: Check, text: &str, width: usize, color: bool) -> String {
    let rows = wrap_named(text, width.saturating_sub(5));
    let mut out = String::new();
    for (i, row) in rows.iter().enumerate() {
        let lead = if i == 0 { state.glyph(color) } else { " ".to_string() };
        out.push_str(&format!("  {lead} {}\n", row.replace('`', "")));
    }
    out
}

fn wrap_named(text: &str, width: usize) -> Vec<String> {
    as_typed(text).lines().flat_map(|l| theme::wrap_hint(l, width.max(16))).collect()
}

/// Muted lines with their commands in primary text and without backticks.
fn hint_lines(text: &str, lead: &str, hang: &str, width: usize, color: bool) -> String {
    let rows = wrap_named(text, width.saturating_sub(theme::visible_width(lead) + 1));
    // A lone backtick is just a character.
    let spans = text.matches('`').count() % 2 == 0;
    let mut in_code = false;
    let mut out = String::new();
    for (i, row) in rows.iter().enumerate() {
        out.push_str(if i == 0 { lead } else { hang });
        if spans {
            for (n, part) in row.split('`').enumerate() {
                in_code ^= n > 0;
                if !part.is_empty() {
                    out.push_str(&paint_hex(if in_code { TEXT } else { MUTED }, part, color));
                }
            }
        } else {
            out.push_str(&muted(row, color));
        }
        out.push('\n');
    }
    out
}

/// Whether stdout may use color (TTY, no NO_COLOR, no --no-color).
pub fn stdout_color(no_color: bool) -> bool {
    crate::theme::styling_enabled(no_color, std::io::stdout().is_terminal())
}

/// Width to lay out for (terminal width capped at the content width), or `None` when stdout is not a terminal (pipes get
/// full, untruncated lines).
pub fn layout_width() -> Option<usize> {
    if std::io::stdout().is_terminal() {
        Some(theme::content_width())
    } else {
        None
    }
}

fn fit(text: &str, room: Option<usize>) -> String {
    match room {
        Some(room) => theme::truncate_visible(text, room),
        None => text.to_string(),
    }
}

pub fn muted(text: &str, color: bool) -> String {
    paint_hex(MUTED, text, color)
}

/// A muted follow-up line (a note under a result) at `indent` columns,
/// wrapped to the terminal between ` · ` segments and words, never inside
/// a `code` span, so the terminal never hard-wraps it mid-word. Piped
/// output keeps it on one line, as written.
pub fn follow_up(text: &str, indent: usize, color: bool) -> String {
    follow_up_at(text, indent, layout_width(), color)
}

fn follow_up_at(text: &str, indent: usize, width: Option<usize>, color: bool) -> String {
    let lead = " ".repeat(indent);
    match width {
        Some(w) => hint_lines(text, &lead, &lead, w, color),
        None => format!("{lead}{}\n", muted(text, color)),
    }
}

/// What to do next, the last line of a block: `  → mech doctor --full`.
/// Piped output has it as a follow-up at `indent`.
pub fn next_step(text: &str, indent: usize, color: bool) -> String {
    next_step_at(text, indent, layout_width(), color)
}

pub fn next_step_at(text: &str, indent: usize, width: Option<usize>, color: bool) -> String {
    match width {
        Some(w) => hint_lines(text, &format!("  {} ", paint_hex(BRAND, glyph::ARROW, color)), "    ", w, color),
        None => follow_up_at(text, indent, None, color),
    }
}

/// Status of one doctor-style check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Check {
    Ok,
    Fail,
    Warn,
    Info,
}

impl Check {
    fn glyph(self, color: bool) -> String {
        match self {
            Check::Ok => paint_hex(theme::SUCCESS, glyph::CHECK, color),
            Check::Fail => paint_hex(theme::ERROR, glyph::CROSS, color),
            Check::Warn => paint_hex(theme::WARNING, glyph::WARN, color),
            Check::Info => paint_hex(MUTED, glyph::DOT, color),
        }
    }
}

pub const CHECK_LABEL_WIDTH: usize = 20;

/// One result: `  ✓ Mission stopped · 3f2a9c01`. Piped output keeps the
/// columns it has always had (`  ✓ Label               38ms  detail`).
pub fn check_row(state: Check, label: &str, ms: Option<u64>, detail: &str, color: bool) -> String {
    match layout_width() {
        Some(width) => result_row(state, label, detail, width, color),
        None => piped_check_row(state, label, ms, detail, color),
    }
}

fn result_row(state: Check, label: &str, detail: &str, width: usize, color: bool) -> String {
    let label_w = theme::str_width(label);
    let whole = theme::str_width(detail) + label_w + 8 <= width;
    if detail.is_empty() || (whole && !detail.contains('\n')) {
        let detail = if detail.is_empty() { String::new() } else { format!(" {}", muted(&format!("· {detail}"), color)) };
        return format!("  {} {label}{detail}\n", state.glyph(color));
    }
    marked(state, label, width, color) + &hint_lines(detail, "    ", "    ", width, color)
}

/// One row of a list of checks: `  ✓ Provider     anthropic · host   2ms`.
/// The label and the detail have a column each; the time follows, muted.
pub fn check_line(state: Check, label: &str, label_w: usize, detail: &str, ms: Option<u64>, width: usize, color: bool) -> String {
    let indent = 4 + label_w + 2;
    let parts = wrap_segments(detail, width.saturating_sub(indent + if ms.is_some() { 9 } else { 1 }).max(16));
    let mut out = format!("  {} {}{}", state.glyph(color), label, " ".repeat(label_w.saturating_sub(theme::str_width(label)) + 2));
    for (i, part) in parts.iter().enumerate() {
        if i > 0 {
            out.push_str(&format!("\n{}", " ".repeat(indent)));
        }
        out.push_str(part);
        if let (0, Some(ms)) = (i, ms) {
            out.push_str(&format!("   {}", muted(&theme::format_duration(ms), color)));
        }
    }
    let mut out = out.trim_end().to_string();
    out.push('\n');
    out
}

fn piped_check_row(state: Check, label: &str, ms: Option<u64>, detail: &str, color: bool) -> String {
    if ms.is_none() && detail.is_empty() {
        return format!("  {} {label}\n", state.glyph(color));
    }
    let time = ms.map(theme::format_duration).unwrap_or_default();
    let pad = " ".repeat(CHECK_LABEL_WIDTH.saturating_sub(theme::str_width(label)));
    let detail = if detail.is_empty() { String::new() } else { format!("  {}", muted(detail, color)) };
    format!("  {} {label}{pad}{}{detail}\n", state.glyph(color), muted(&format!("{time:>6}"), color))
}

/// Wrap `a · b · c` lists between segments so no line ends in a separator;
/// fall back to word wrapping for plain text.
fn wrap_segments(text: &str, width: usize) -> Vec<String> {
    if !text.contains(" · ") {
        return theme::wrap_plain(text, width).into_iter().filter(|l| !l.trim().is_empty()).collect();
    }
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    for seg in text.split(" · ") {
        let candidate = if current.is_empty() { seg.to_string() } else { format!("{current} · {seg}") };
        if theme::str_width(&candidate) > width && !current.is_empty() {
            lines.push(std::mem::take(&mut current));
            current = seg.to_string();
        } else {
            current = candidate;
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

/// Indented follow-up line under a check: the error in red, or a muted hint.
pub fn check_detail(text: &str, error: bool, color: bool) -> String {
    let pad = " ".repeat(4);
    let lines: Vec<String> = match layout_width() {
        Some(w) => text
            .lines()
            .flat_map(|l| theme::wrap_plain(l, w.saturating_sub(5).max(20)))
            .collect(),
        None => text.lines().map(|l| l.to_string()).collect(),
    };
    let mut out = String::new();
    for line in lines {
        let painted = if error { paint_hex(theme::ERROR, &line, color) } else { muted(&line, color) };
        out.push_str(&format!("{pad}{painted}\n"));
    }
    out
}

/// A bold section title at the two-column margin.
pub fn title(text: &str, color: bool) -> String {
    format!("  {}\n", paint_bold(theme::TEXT, text, color))
}

/// A section title and a muted fact about it, such as a count.
pub fn title_with(text: &str, fact: &str, width: usize, color: bool) -> String {
    let text = theme::truncate_visible(text, width.saturating_sub(theme::str_width(fact) + 6));
    format!("  {}   {}\n", paint_bold(TEXT, &text, color), muted(fact, color))
}

/// [`relative_time`] in the fewest columns: `now`, `5m`, `2h`, `3d`.
pub fn age(rfc3339: &str, now: chrono::DateTime<chrono::Utc>) -> String {
    let text = relative_time(rfc3339, now);
    if text == "just now" { "now".to_string() } else { text.trim_end_matches(" ago").to_string() }
}

/// Human relative time for an RFC 3339 timestamp: `just now`, `5m ago`,
/// `2h ago`, `3d ago`, then a short date.
pub fn relative_time(rfc3339: &str, now: chrono::DateTime<chrono::Utc>) -> String {
    let Ok(when) = chrono::DateTime::parse_from_rfc3339(rfc3339) else {
        return rfc3339.to_string();
    };
    let when = when.with_timezone(&chrono::Utc);
    let secs = (now - when).num_seconds();
    if secs < 0 {
        return "just now".to_string();
    }
    match secs {
        0..=59 => "just now".to_string(),
        60..=3599 => format!("{}m ago", secs / 60),
        3600..=86_399 => format!("{}h ago", secs / 3600),
        86_400..=604_799 => format!("{}d ago", secs / 86_400),
        _ => {
            let local = when.with_timezone(&chrono::Local);
            if local.format("%Y").to_string() == now.with_timezone(&chrono::Local).format("%Y").to_string() {
                local.format("%b %-d").to_string()
            } else {
                local.format("%Y-%m-%d").to_string()
            }
        }
    }
}

/// Left-aligned table with a muted header row (none when every header is
/// empty). Cells may contain ANSI; widths are measured visibly. `right` marks right-aligned columns. The last column
/// is never padded.
pub fn table(headers: &[&str], rows: &[Vec<String>], right: &[bool], color: bool) -> String {
    let cols = headers.len();
    let mut widths: Vec<usize> = headers.iter().map(|h| theme::str_width(h)).collect();
    for row in rows {
        for (i, cell) in row.iter().enumerate().take(cols) {
            widths[i] = widths[i].max(theme::visible_width(cell));
        }
    }
    // On a terminal a row is one line: the widest column gives way.
    if let Some(room) = layout_width() {
        fit_widths(&mut widths, room.saturating_sub(3 + 2 * cols.saturating_sub(1)));
    }
    let fmt_row = |cells: Vec<String>| -> String {
        let cells: Vec<String> = cells.iter().zip(&widths).map(|(c, w)| theme::truncate_visible(c, *w)).collect();
        let mut line = String::from("  ");
        for (i, cell) in cells.iter().enumerate() {
            let w = theme::visible_width(cell);
            let pad = widths[i].saturating_sub(w);
            let last = i + 1 == cols;
            if right.get(i).copied().unwrap_or(false) {
                line.push_str(&" ".repeat(pad));
                line.push_str(cell);
            } else {
                line.push_str(cell);
                if !last {
                    line.push_str(&" ".repeat(pad));
                }
            }
            if !last {
                line.push_str("  ");
            }
        }
        line.trim_end().to_string() + "\n"
    };
    let mut out = String::new();
    if headers.iter().any(|h| !h.is_empty()) {
        out.push_str(&fmt_row(headers.iter().map(|h| muted(h, color)).collect()));
    }
    for row in rows {
        out.push_str(&fmt_row(row.clone()));
    }
    out
}

/// Narrow the widest columns, one column at a time, until they fit `room`
/// (never under 8, so every column still says something).
fn fit_widths(widths: &mut [usize], room: usize) {
    while widths.iter().sum::<usize>() > room {
        match widths.iter_mut().max() {
            Some(widest) if *widest > 8 => *widest -= 1,
            _ => break,
        }
    }
}

/// `theme::kv_rows` with long values wrapped under their own column on a
/// terminal, whole when piped.
pub fn kv_rows(rows: &[(&str, String)], color: bool) -> String {
    let Some(width) = layout_width() else { return theme::kv_rows(rows, color) };
    let key_w = rows.iter().map(|(k, _)| theme::str_width(k)).max().unwrap_or(0);
    let room = width.saturating_sub(4 + key_w + 2 + 1).max(20);
    let mut lines: Vec<(&str, String)> = Vec::new();
    for (key, value) in rows {
        for (i, part) in theme::wrap_plain(value, room).into_iter().enumerate() {
            lines.push((if i == 0 { key } else { "" }, part));
        }
    }
    theme::kv_rows(&lines, color)
}

/// Two-column `name  description` list; descriptions are muted and cut to the
/// terminal width so each entry is one line.
pub fn name_list(rows: &[(String, String)], color: bool) -> String {
    let name_w = rows.iter().map(|(n, _)| theme::str_width(n)).max().unwrap_or(0);
    let room = layout_width().map(|w| w.saturating_sub(name_w + 7).max(12));
    let mut out = String::new();
    for (name, desc) in rows {
        let pad = " ".repeat(name_w.saturating_sub(theme::str_width(name)) + 2);
        let desc = first_sentence(desc);
        out.push_str(&format!(
            "    {}{pad}{}\n",
            name,
            muted(&fit(&desc, room), color)
        ));
    }
    out
}

/// The first sentence of a description (up to the first `. `).
pub fn first_sentence(text: &str) -> String {
    theme::first_sentence(text)
}

/// Animated one-line spinner (`  ● label…`) on stdout while an async step
/// runs. Disabled when stdout is not a color TTY; the line is erased on stop.
pub struct Spinner {
    task: Option<tokio::task::JoinHandle<()>>,
}

impl Spinner {
    pub fn start(label: &str, enabled: bool) -> Self {
        Self::spawn(label, enabled, false)
    }

    /// Like `start`, with the elapsed time shown after the label.
    pub fn start_timed(label: &str, enabled: bool) -> Self {
        Self::spawn(label, enabled, true)
    }

    fn spawn(label: &str, enabled: bool, timed: bool) -> Self {
        if !enabled {
            return Self { task: None };
        }
        open(1, true);
        let label = label.to_string();
        let started = std::time::Instant::now();
        let task = tokio::spawn(async move {
            let mut shown = String::new();
            loop {
                let elapsed = if timed && !crate::motion::screen_reader() {
                    format!(" ({}s)", started.elapsed().as_secs())
                } else {
                    String::new()
                };
                let line = format!(
                    "\r\x1b[2K  {} {}",
                    theme::working_mark(started.elapsed(), true),
                    paint_hex(MUTED, &format!("{label}…{elapsed}"), true)
                );
                if line != shown {
                    let mut out = std::io::stdout().lock();
                    let _ = out.write_all(line.as_bytes());
                    let _ = out.flush();
                    shown = line;
                }
                tokio::time::sleep(crate::motion::tick()).await;
            }
        });
        Self { task: Some(task) }
    }

    pub fn stop(mut self) {
        self.clear();
    }

    fn clear(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
            let mut out = std::io::stdout().lock();
            let _ = out.write_all(b"\r\x1b[2K");
            let _ = out.flush();
        }
    }
}

impl Drop for Spinner {
    fn drop(&mut self) {
        self.clear();
    }
}

/// A one-line progress readout (`  ● Downloading meccha 0.9.0… 3.1 / 8.4 MB
/// (37%)`) redrawn in place, as often as [`crate::motion::tick`] says. Like `Spinner`, it draws
/// only on a color TTY and erases itself when cleared.
pub struct ProgressLine {
    enabled: bool,
    started: std::time::Instant,
    last: Option<std::time::Instant>,
    drawn: bool,
}

impl ProgressLine {
    pub fn new(enabled: bool) -> Self {
        Self { enabled, started: std::time::Instant::now(), last: None, drawn: false }
    }

    /// Redraws with `label` and `detail`; `force` skips the rate limit (the
    /// final update).
    pub fn draw(&mut self, label: &str, detail: &str, force: bool) {
        if !self.enabled {
            return;
        }
        let now = std::time::Instant::now();
        if !force && self.last.is_some_and(|t| now.duration_since(t) < crate::motion::tick()) {
            return;
        }
        self.last = Some(now);
        open(1, true);
        let line = format!(
            "\r\x1b[2K  {} {}",
            theme::working_mark(self.started.elapsed(), true),
            paint_hex(MUTED, &format!("{label}… {detail}"), true)
        );
        let mut out = std::io::stdout().lock();
        let _ = out.write_all(line.as_bytes());
        let _ = out.flush();
        self.drawn = true;
    }

    pub fn clear(&mut self) {
        if self.drawn {
            let mut out = std::io::stdout().lock();
            let _ = out.write_all(b"\r\x1b[2K");
            let _ = out.flush();
            self.drawn = false;
        }
    }
}

impl Drop for ProgressLine {
    fn drop(&mut self) {
        self.clear();
    }
}

/// A thin rule used to frame previews (e.g. a proposed skill).
pub fn rule(color: bool) -> String {
    let width = theme::content_width().saturating_sub(4).clamp(10, 76);
    format!("  {}\n", paint_hex(SUBTLE, &"─".repeat(width), color))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::parse_from_rfc3339("2026-12-21T12:00:00Z").unwrap().with_timezone(&chrono::Utc)
    }

    #[test]
    fn relative_times_are_compact() {
        assert_eq!(relative_time("2026-12-21T11:59:30Z", now()), "just now");
        assert_eq!(relative_time("2026-12-21T11:55:00Z", now()), "5m ago");
        assert_eq!(relative_time("2026-12-21T09:00:00-00:00", now()), "3h ago");
        assert_eq!(relative_time("2026-12-18T12:00:00Z", now()), "3d ago");
        assert_eq!(relative_time("2024-01-02T12:00:00Z", now()), "2024-01-02");
        assert_eq!(relative_time("garbage", now()), "garbage");
    }

    #[test]
    fn table_aligns_columns_without_color() {
        let rows = vec![
            vec!["abc".to_string(), "2h ago".to_string(), "40".to_string(), "hey".to_string()],
            vec!["de".to_string(), "just now".to_string(), "2".to_string(), "Greeting".to_string()],
        ];
        let out = table(&["ID", "UPDATED", "MSGS", "TITLE"], &rows, &[false, false, true, false], false);
        assert_eq!(
            out,
            "  ID   UPDATED   MSGS  TITLE\n  abc  2h ago      40  hey\n  de   just now     2  Greeting\n"
        );
    }

    #[test]
    fn tables_give_up_width_from_the_widest_column_first() {
        let mut widths = vec![8, 7, 40, 60];
        fit_widths(&mut widths, 70);
        assert_eq!(widths.iter().sum::<usize>(), 70);
        assert_eq!(&widths[..2], &[8, 7], "short columns are whole: {widths:?}");
        let mut tight = vec![8, 9, 10];
        fit_widths(&mut tight, 5);
        assert_eq!(tight, vec![8, 8, 8], "never to nothing");
    }

    #[test]
    fn check_rows_align_labels() {
        let a = piped_check_row(Check::Ok, "Provider reachable", Some(38), "", false);
        assert_eq!(a, "  ✓ Provider reachable    38ms\n");
        let b = piped_check_row(Check::Fail, "Tool call", None, "x", false);
        assert_eq!(b, "  ✗ Tool call                   x\n");
        // For a person the time follows, and one result needs no column.
        let row = |label, detail, ms| check_line(Check::Ok, label, 11, detail, ms, 100, false);
        assert_eq!(row("Provider", "anthropic · host", Some(2)), "  ✓ Provider     anthropic · host   2ms\n");
        assert_eq!(row("Permissions", "default", None), "  ✓ Permissions  default\n");
        assert_eq!(result_row(Check::Ok, "Sent", "3f2a", 100, false), "  ✓ Sent · 3f2a\n");
    }

    #[test]
    fn commands_go_by_the_name_the_user_typed_and_the_product_keeps_its_own() {
        let named = |text| name_commands(text, "mech");
        assert_eq!(named("Start it with `meccha daemon start`"), "Start it with `mech daemon start`");
        assert_eq!(named("watch it in `meccha` · meccha -r 3f2a"), "watch it in `mech` · mech -r 3f2a");
        assert_eq!(named("meccha -p \"x\", or git diff | meccha -p \"y\""), "mech -p \"x\", or git diff | mech -p \"y\"");
        assert_eq!(named("\x1b[1mmeccha\x1b[0m [OPTIONS]"), "\x1b[1mmech\x1b[0m [OPTIONS]");
        for kept in ["Updated meccha 0.9.0 → 0.10.0", "~/.config/meccha/sessions", ".meccha/skills", "Building meccha from ~/src/meccha", "meccha 0.12.0 is current"] {
            assert_eq!(named(kept), kept);
        }
        let name = |arg0: &str| name_of(Some(std::ffi::OsStr::new(arg0)));
        assert_eq!(name("/home/me/.cargo/bin/mech"), "mech");
        assert_eq!(name("meccha.exe"), "meccha");
        assert_eq!(name("/tmp/odd name\u{1b}"), "meccha");
    }

    #[test]
    fn next_steps_come_after_an_arrow_with_commands_unquoted() {
        assert_eq!(next_step_at("Start it with `meccha daemon start`", 4, Some(80), false), "  → Start it with meccha daemon start\n");
        assert_eq!(next_step_at("Start it with `meccha daemon start`", 4, None, false), "    Start it with `meccha daemon start`\n");
        let error = error_text("Unknown option --x", &[], Some("See `meccha --help`"), 80, false);
        assert_eq!(error, "  ✗ Unknown option --x\n  → See meccha --help\n");
    }

    /// Prose printed past this kit is how the commands drifted apart.
    #[test]
    fn the_commands_print_through_the_kit_only() {
        for (file, source) in [
            ("app.rs", include_str!("app.rs")),
            ("bench/cli.rs", include_str!("bench/cli.rs")),
            ("cli.rs", include_str!("cli.rs")),
            ("cli_help.rs", include_str!("cli_help.rs")),
            ("oneshot.rs", include_str!("oneshot.rs")),
            ("talk/cli.rs", include_str!("talk/cli.rs")),
        ] {
            let code = source.split("#[cfg(test)]").next().unwrap();
            for (n, line) in code.lines().enumerate() {
                let direct = ["print!(", "println!("].iter().any(|m| line.contains(m)) && !line.trim_start().starts_with("//");
                assert!(!direct, "{file}:{} prints directly: use cli_out (put, raw, warn)", n + 1);
            }
        }
    }

    #[test]
    fn rows_without_time_or_detail_have_no_trailing_spaces() {
        assert_eq!(piped_check_row(Check::Info, "Daemon not running", None, "", false), "  · Daemon not running\n");
    }

    #[test]
    fn follow_ups_wrap_to_the_terminal_and_stay_whole_when_piped() {
        let hint = "Add .meccha/skills/<name>/SKILL.md, or run `meccha evolve --apply` after a session";
        let narrow = follow_up_at(hint, 2, Some(60), false);
        assert!(narrow.lines().count() > 1, "{narrow}");
        assert!(narrow.lines().all(|l| l.starts_with("  ") && theme::str_width(l) < 60), "{narrow}");
        assert!(narrow.contains("meccha evolve --apply") && !narrow.contains('`'), "{narrow}");
        assert_eq!(follow_up_at(hint, 2, None, false), format!("  {hint}\n"));
    }

    #[test]
    fn segment_lists_wrap_between_items() {
        assert_eq!(
            wrap_segments("0 memory files · 0 skills · 0 commands · 9 agents", 27),
            vec!["0 memory files · 0 skills", "0 commands · 9 agents"]
        );
    }

    #[test]
    fn first_sentence_trims_descriptions() {
        assert_eq!(first_sentence("Fast explorer. Use for finding files."), "Fast explorer");
        assert_eq!(first_sentence("Single line."), "Single line");
    }
}
