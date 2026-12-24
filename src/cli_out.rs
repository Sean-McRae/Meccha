//! Formatting helpers for Meccha's non-interactive commands (doctor, config,
//! sessions, mcp, agents, skills, init, evolve, update).
//!
//! Output follows the design system: two-column indent, `✓ / ✗ / ⚠` status
//! glyphs, muted secondary text, and no decoration. Every helper takes a
//! `color` flag so piped output stays plain.

use meccha::theme::{self, glyph, paint_bold, paint_hex, MUTED, SUBTLE};
use std::io::Write;
use std::time::Duration;

/// Whether stdout may use color (TTY, no NO_COLOR, no --no-color).
pub fn stdout_color(no_color: bool) -> bool {
    use std::io::IsTerminal;
    crate::theme::styling_enabled(no_color, std::io::stdout().is_terminal())
}

/// Width to lay out for (terminal width capped at the content width), or `None` when stdout is not a terminal (pipes get
/// full, untruncated lines).
pub fn layout_width() -> Option<usize> {
    use std::io::IsTerminal;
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

/// A muted follow-up line (a hint or next step) at `indent` columns,
/// wrapped to the terminal between ` · ` segments and words, never inside
/// a `code` span, so the terminal never hard-wraps it mid-word. Piped
/// output keeps it on one line.
pub fn follow_up(text: &str, indent: usize, color: bool) -> String {
    follow_up_at(text, indent, layout_width(), color)
}

fn follow_up_at(text: &str, indent: usize, width: Option<usize>, color: bool) -> String {
    let rows = match width {
        Some(w) => theme::wrap_hint(text, w.saturating_sub(indent + 1).max(20)),
        None => vec![text.to_string()],
    };
    rows.iter().map(|row| format!("{}{}\n", " ".repeat(indent), muted(row, color))).collect()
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

/// `  ✓ Label               38ms  detail`
pub fn check_row(state: Check, label: &str, ms: Option<u64>, detail: &str, color: bool) -> String {
    let time = ms.map(theme::format_duration).unwrap_or_default();
    let label_pad = CHECK_LABEL_WIDTH.saturating_sub(theme::str_width(label));
    let mut line = format!(
        "  {} {}{}{}",
        state.glyph(color),
        label,
        " ".repeat(label_pad),
        muted(&format!("{time:>6}"), color)
    );
    if !detail.is_empty() {
        // Detail column starts after "  ✓ " + label + 6-col time + 2 spaces.
        let indent = 4 + CHECK_LABEL_WIDTH + 6 + 2;
        let parts = match layout_width() {
            Some(w) => wrap_segments(detail, w.saturating_sub(indent + 1).max(16)),
            None => vec![detail.to_string()],
        };
        for (i, part) in parts.iter().enumerate() {
            if i == 0 {
                line.push_str("  ");
            } else {
                line.push('\n');
                line.push_str(&" ".repeat(indent));
            }
            line.push_str(&muted(part, color));
        }
    }
    // Nothing after the label: no padding either (no trailing spaces).
    if ms.is_none() && detail.is_empty() {
        line = format!("  {} {label}", state.glyph(color));
    }
    line.push('\n');
    line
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

/// Left-aligned table with a muted header row. Cells may contain ANSI; widths
/// are measured visibly. `right` marks right-aligned columns. The last column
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
    let mut out = fmt_row(headers.iter().map(|h| muted(h, color)).collect());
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

/// Animated one-line spinner (`  ✻ label…`) on stdout while an async step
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
        let label = label.to_string();
        let started = std::time::Instant::now();
        let task = tokio::spawn(async move {
            let mut frame = 0usize;
            loop {
                let g = glyph::SPINNER[frame % glyph::SPINNER.len()];
                let elapsed = if timed {
                    format!(" ({}s)", started.elapsed().as_secs())
                } else {
                    String::new()
                };
                let line = format!(
                    "\r\x1b[2K  {} {}",
                    paint_hex(theme::BRAND, g, true),
                    paint_hex(MUTED, &format!("{label}…{elapsed}"), true)
                );
                {
                    let mut out = std::io::stdout().lock();
                    let _ = out.write_all(line.as_bytes());
                    let _ = out.flush();
                }
                frame += 1;
                tokio::time::sleep(Duration::from_millis(90)).await;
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

/// A one-line progress readout (`  ✻ Downloading meccha 0.9.0… 3.1 / 8.4 MB
/// (37%)`) redrawn in place, at most every 80 ms. Like `Spinner`, it draws
/// only on a color TTY and erases itself when cleared.
pub struct ProgressLine {
    enabled: bool,
    frame: usize,
    last: Option<std::time::Instant>,
    drawn: bool,
}

impl ProgressLine {
    pub fn new(enabled: bool) -> Self {
        Self { enabled, frame: 0, last: None, drawn: false }
    }

    /// Redraws with `label` and `detail`; `force` skips the rate limit (the
    /// final update).
    pub fn draw(&mut self, label: &str, detail: &str, force: bool) {
        if !self.enabled {
            return;
        }
        let now = std::time::Instant::now();
        if !force && self.last.is_some_and(|t| now.duration_since(t) < Duration::from_millis(80)) {
            return;
        }
        self.last = Some(now);
        let g = glyph::SPINNER[self.frame % glyph::SPINNER.len()];
        self.frame += 1;
        let line = format!(
            "\r\x1b[2K  {} {}",
            paint_hex(theme::BRAND, g, true),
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
        let a = check_row(Check::Ok, "Provider reachable", Some(38), "", false);
        assert_eq!(a, "  ✓ Provider reachable    38ms\n");
        let b = check_row(Check::Fail, "Tool call", None, "x", false);
        assert!(b.starts_with("  ✗ Tool call           "));
    }

    #[test]
    fn rows_without_time_or_detail_have_no_trailing_spaces() {
        assert_eq!(check_row(Check::Info, "Daemon not running", None, "", false), "  · Daemon not running\n");
    }

    #[test]
    fn follow_ups_wrap_to_the_terminal_and_stay_whole_when_piped() {
        let hint = "Add .meccha/skills/<name>/SKILL.md, or run `meccha evolve --apply` after a session";
        let narrow = follow_up_at(hint, 2, Some(60), false);
        assert!(narrow.lines().count() > 1, "{narrow}");
        assert!(narrow.lines().all(|l| l.starts_with("  ") && theme::str_width(l) < 60), "{narrow}");
        assert!(narrow.contains("`meccha evolve --apply`"), "{narrow}");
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
