//! How a draft is laid out and painted: words wrap at word ends under the
//! first one, a paste reads as its label, and a tall draft shows the part
//! around the cursor.

use super::paste;
use crate::dictate::words::{Look, Shown};
use crate::theme;
use meccha_stage::width::{cluster_width, clusters, escape_len, str_width};
use std::borrow::Cow;
use std::ops::Range;

/// The chevron and the space behind it; every row of the draft starts there.
pub(crate) const LEAD: usize = 2;

/// How a cluster of the draft looks.
fn face(cluster: &str) -> Cow<'_, str> {
    if let Some(label) = paste::mark_of(cluster).and_then(paste::label_of) {
        return Cow::Owned(label);
    }
    match cluster {
        "\t" => Cow::Borrowed("    "),
        "\n" => Cow::Borrowed(""),
        c => Cow::Borrowed(c),
    }
}

fn face_width(cluster: &str) -> usize {
    match paste::mark_of(cluster) {
        Some(_) => str_width(&face(cluster)),
        None if cluster == "\t" => 4,
        None => cluster_width(cluster),
    }
}

fn width_of(text: &str) -> usize {
    clusters(text).map(|(_, c)| face_width(c)).sum()
}

/// The rows `text` takes in `room` columns, as byte ranges of it (without
/// the newline that ends a line), and the cursor's row and column. Rows
/// break after the last space that fits, or inside a word longer than a
/// row.
pub(crate) fn wrap(text: &str, cursor: usize, room: usize) -> (Vec<Range<usize>>, (usize, usize)) {
    let room = room.max(1);
    let mut rows: Vec<Range<usize>> = Vec::new();
    let mut line_start = 0;
    for line in text.split('\n') {
        let (mut start, mut width, mut space) = (line_start, 0, None);
        for (at, cluster) in clusters(line) {
            let at = line_start + at;
            let w = face_width(cluster);
            // Spaces hang over the edge instead of starting a row.
            if width + w > room && at > start && cluster != " " {
                // (A wide script breaks before any character.)
                let anywhere = cluster.chars().next().is_some_and(theme::breaks_anywhere) || paste::mark_of(cluster).is_some();
                let end = if anywhere { at } else { space.filter(|s| *s > start).unwrap_or(at) };
                rows.push(start..end);
                start = end;
                width = width_of(&text[start..at]);
                space = None;
            }
            width += w;
            if cluster == " " || paste::mark_of(cluster).is_some() {
                space = Some(at + cluster.len());
            }
        }
        rows.push(start..line_start + line.len());
        line_start += line.len() + 1;
    }
    let last_of_line = |row: &Range<usize>| row.end == text.len() || text[row.end..].starts_with('\n');
    let row = rows.iter().position(|r| r.contains(&cursor) || (r.end == cursor && last_of_line(r))).unwrap_or(rows.len() - 1);
    // Behind a full row it stands in the column that is kept free.
    let col = width_of(&text[rows[row].start..cursor.max(rows[row].start)]).min(room);
    (rows, (row, col))
}

/// The byte a step up or down from `cursor` leads to, at the same column
/// where the row is long enough; `None` on the first (last) row.
pub(crate) fn step(text: &str, cursor: usize, room: usize, up: bool) -> Option<usize> {
    let (rows, (row, col)) = wrap(text, cursor, room);
    let to = rows.get(if up { row.checked_sub(1)? } else { row + 1 })?;
    let mut left = col;
    let mut at = to.start;
    for (i, cluster) in clusters(&text[to.clone()]) {
        let Some(rest) = left.checked_sub(face_width(cluster)) else { break };
        left = rest;
        at = to.start + i + cluster.len();
    }
    // The end of a wrapped row is where the next one starts.
    if at == to.end && at > to.start && !(at == text.len() || text[at..].starts_with('\n')) {
        at = to.start + clusters(&text[to.clone()]).next_back().map_or(0, |(i, _)| i);
    }
    Some(at)
}

/// How a run of the draft is painted when nothing is marked in it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Ink {
    Text,
    Tint(&'static str),
    Command,
    Mention,
    Paste,
    /// What a search looks for.
    Found,
    Marked(Look),
}

/// The runs of `text`, in order and without gaps.
fn inks(shown: &Shown, found: Option<&Range<usize>>) -> Vec<(Range<usize>, Ink)> {
    let text = shown.text.as_str();
    let base = tint(text).map_or(Ink::Text, Ink::Tint);
    let mut runs: Vec<(Range<usize>, Ink)> = Vec::new();
    let mut push = |range: Range<usize>, ink: Ink| match runs.last_mut() {
        Some((last, before)) if *before == ink && last.end == range.start => last.end = range.end,
        _ => runs.push((range, ink)),
    };
    let command = crate::input::names_command(text).then(|| text.find(char::is_whitespace).unwrap_or(text.len()));
    let mut mention = false;
    let mut between = true;
    for (at, c) in text.char_indices() {
        if c.is_whitespace() {
            (mention, between) = (false, true);
        } else if std::mem::replace(&mut between, false) {
            mention = c == '@' && text[at + 1..].chars().next().is_some_and(|c| !c.is_whitespace());
        }
        let marked = shown.marks.iter().find(|(range, _)| range.contains(&at)).map(|(_, look)| Ink::Marked(*look));
        let ink = match marked {
            Some(ink) => ink,
            None if found.is_some_and(|f| f.contains(&at)) => Ink::Found,
            None if paste::is_mark(c) => Ink::Paste,
            None if command.is_some_and(|end| at < end) => Ink::Command,
            None if mention && base == Ink::Text => Ink::Mention,
            None => base,
        };
        push(at..at + c.len_utf8(), ink);
    }
    runs
}

/// The colour of a line that is not for the model.
pub(crate) fn tint(line: &str) -> Option<&'static str> {
    match line.as_bytes().first()? {
        b'!' => Some(theme::MODE_SHELL),
        b'#' => Some(theme::MODE_MEMORY),
        _ => None,
    }
}

fn paint(text: &str, ink: Ink, color: bool) -> String {
    let text: String = clusters(text).map(|(_, c)| face(c)).collect();
    match ink {
        Ink::Text => theme::paint_hex(theme::TEXT, &text, color),
        Ink::Tint(hex) => theme::paint_hex(hex, &text, color),
        Ink::Command | Ink::Found => theme::paint_bold(theme::BRAND, &text, color),
        Ink::Mention => theme::paint_hex(theme::LAVENDER, &text, color),
        Ink::Paste | Ink::Marked(Look::Changing) => theme::paint_hex(theme::MUTED, &text, color),
        Ink::Marked(Look::Doubt) => theme::style_hex(Some(theme::TEXT), None, "4", &text, color),
        Ink::Marked(Look::Picked) => theme::style_hex(Some(theme::TEXT), None, "7", &text, color),
    }
}

/// A draft to lay out.
pub(crate) struct Field<'a> {
    pub shown: &'a Shown,
    /// Shown while the draft is empty.
    pub placeholder: &'a str,
    /// What a search found in it.
    pub found: Option<Range<usize>>,
    /// Columns, chevron included; the last one is kept free.
    pub width: usize,
    /// Rows shown at once, and rows taken at least.
    pub most: usize,
    pub least: usize,
    /// The first row shown last time.
    pub scroll: usize,
    /// The words come from an open microphone.
    pub listening: bool,
    pub color: bool,
}

pub(crate) struct Laid {
    pub rows: Vec<String>,
    /// Row and column of the cursor in `rows`.
    pub caret: (usize, usize),
    pub scroll: usize,
    /// `rows 12–20 of 64`, when not all of it is shown.
    pub part: Option<String>,
}

/// Columns the draft's text gets in a field `width` columns wide.
pub(crate) fn room(width: usize) -> usize {
    width.saturating_sub(LEAD + 1).max(4)
}

impl Field<'_> {
    pub(crate) fn lay(&self) -> Laid {
        let Shown { text, cursor, .. } = self.shown;
        let color = self.color;
        let room = room(self.width);
        let hex = tint(text).unwrap_or(if self.listening { theme::MODE_VOICE } else { theme::BRAND });
        let pointer = theme::paint_bold(hex, theme::glyph::POINTER, color);
        if text.is_empty() {
            let hint = theme::paint_hex(theme::MUTED, &theme::truncate_visible(self.placeholder, room), color);
            let mut rows = vec![format!("{pointer} {hint}")];
            rows.resize(self.least.max(1), String::new());
            return Laid { rows, caret: (0, LEAD), scroll: 0, part: None };
        }
        let cursor = (*cursor).min(text.len());
        let (ranges, (row, col)) = wrap(text, cursor, room);
        let most = self.most.max(1);
        let last = ranges.len().saturating_sub(most);
        let scroll = self.scroll.clamp((row + 1).saturating_sub(most), row).min(last);
        let inks = inks(self.shown, self.found.as_ref());
        let mut rows: Vec<String> = Vec::new();
        for (index, range) in ranges.iter().enumerate().skip(scroll).take(most) {
            let mut line = match index {
                0 => format!("{pointer} "),
                // More of it above.
                _ if index == scroll => theme::paint_hex(theme::SUBTLE, "… ", color),
                _ => "  ".to_string(),
            };
            for (run, ink) in &inks {
                let part = run.start.max(range.start)..run.end.min(range.end);
                if part.start < part.end {
                    line.push_str(&paint(&text[part], *ink, color));
                }
            }
            rows.push(theme::truncate_visible(&line, self.width));
        }
        let part = (ranges.len() > most).then(|| format!("rows {}–{} of {}", scroll + 1, scroll + rows.len(), ranges.len()));
        rows.resize(rows.len().max(self.least.min(most)), String::new());
        Laid { rows, caret: (row - scroll, LEAD + col), scroll, part }
    }
}

/// `row` with its cell at column `col` inverted: a cursor for a view that
/// draws its own.
fn with_cursor(row: &str, col: usize) -> String {
    let (mut at, mut width) = (0, 0);
    while at < row.len() {
        let skip = escape_len(&row[at..]);
        if skip > 0 {
            at += skip;
            continue;
        }
        let Some((_, cluster)) = clusters(&row[at..]).next() else { break };
        if width >= col {
            return format!("{}\x1b[7m{cluster}\x1b[27m{}", &row[..at], &row[at + cluster.len()..]);
        }
        width += cluster_width(cluster);
        at += cluster.len();
    }
    format!("{row}{}\x1b[7m \x1b[27m", " ".repeat(col.saturating_sub(width)))
}

/// The prompt of a full-screen view: the row a voice rises in (`bars`), the
/// two lines around the draft (`line` is the upper one), and `below`.
/// `cursor`: the keys go there.
pub(crate) fn boxed(field: Field, line: crate::line::State, bars: Option<String>, cursor: bool, below: Vec<String>) -> Vec<String> {
    let hex = theme::SUBTLE;
    let laid = field.lay();
    let line = crate::line::Line::new(line).draw(field.width, hex, None, field.color, std::time::Instant::now()).0;
    let mut rows = vec![bars.unwrap_or_default(), line];
    rows.extend(laid.rows.into_iter().enumerate().map(|(at, row)| if cursor && at == laid.caret.0 { with_cursor(&row, laid.caret.1) } else { row }));
    rows.push(rule(field.width, hex, laid.part.as_deref().map(|part| (part, theme::MUTED)), field.color));
    rows.extend(below);
    rows
}

/// A line across `width` columns, with `label` written into its right part.
/// Read aloud it would be noise: then only the label is there.
pub(crate) fn rule(width: usize, hex: &str, label: Option<(&str, &str)>, color: bool) -> String {
    const TAIL: usize = 5;
    if crate::motion::screen_reader() {
        return label.map_or_else(String::new, |(label, tint)| theme::paint_hex(tint, label, color));
    }
    let line = |n: usize| theme::paint_hex(hex, &"─".repeat(n), color);
    match label {
        Some((label, tint)) if str_width(label) + 2 + TAIL + 4 <= width => {
            let left = width - str_width(label) - 2 - TAIL;
            format!("{} {} {}", line(left), theme::paint_hex(tint, label, color), line(TAIL))
        }
        _ => line(width),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(text: &str, room: usize) -> Vec<&str> {
        wrap(text, 0, room).0.into_iter().map(|r| &text[r]).collect()
    }

    #[test]
    fn words_wrap_at_word_ends_and_every_byte_is_kept() {
        let text = "fix the typo in the parser\nand tests";
        assert_eq!(rows(text, 12), ["fix the typo ", "in the ", "parser", "and tests"]);
        assert_eq!(rows("abcdefghij", 4), ["abcd", "efgh", "ij"]);
        assert_eq!(rows("ab\n\ncd", 10), ["ab", "", "cd"]);
        // A space that no longer fits hangs over instead of starting a row.
        assert_eq!(rows("abcd efgh", 4), ["abcd ", "efgh"]);
        assert_eq!(rows("日本語日本語", 5), ["日本", "語日", "本語"]);
    }

    #[test]
    fn the_cursor_is_on_the_row_that_shows_it() {
        let text = "fix the typo in the parser";
        assert_eq!(wrap(text, 2, 12).1, (0, 2));
        // Where a row was broken it stands at the start of the next.
        assert_eq!(wrap(text, 13, 12).1, (1, 0));
        assert_eq!(wrap(text, text.len(), 12).1, (2, 6));
        assert_eq!(wrap("abcd", 4, 4).1, (0, 4));
        assert_eq!(wrap("abcde", 4, 4).1, (1, 0));
        assert_eq!(wrap("ab\ncd", 2, 4).1, (0, 2));
    }

    #[test]
    fn up_and_down_go_by_what_is_on_screen() {
        let text = "fix the typo in the parser";
        let up = step(text, text.len(), 12, true).unwrap();
        assert_eq!(&text[up..], " parser");
        assert_eq!(step(text, 3, 12, true), None);
        assert_eq!(step(text, 3, 12, false), Some(16));
        assert_eq!(step(text, text.len(), 12, false), None);
        assert_eq!(step("abcdef\nx", 5, 12, false), Some(8));
    }

    #[test]
    fn a_paste_reads_as_its_label_and_never_breaks() {
        let mark = paste::store("x\n".repeat(20));
        let label = paste::shown(&mark);
        let text = format!("look at {mark} please");
        let shown = Shown { text: text.clone(), cursor: text.len(), marks: Vec::new() };
        let field = Field { shown: &shown, placeholder: "", found: None, width: 40, most: 8, least: 0, scroll: 0, listening: false, color: false };
        let laid = field.lay();
        assert_eq!(laid.rows, [format!("❯ look at {label} "), "  please".to_string()]);
        assert_eq!(laid.caret, (1, 8));
    }

    #[test]
    fn a_tall_draft_shows_the_rows_around_the_cursor() {
        let text = (1..=30).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n");
        let shown = Shown { cursor: text.len(), text, marks: Vec::new() };
        let mut field = Field { shown: &shown, placeholder: "", found: None, width: 40, most: 5, least: 0, scroll: 0, listening: false, color: false };
        let laid = field.lay();
        assert_eq!(laid.rows, ["… line 26", "  line 27", "  line 28", "  line 29", "  line 30"]);
        assert_eq!((laid.caret, laid.part.as_deref()), ((4, 9), Some("rows 26–30 of 30")));
        // Moving inside what is shown scrolls nothing.
        let up = Shown { cursor: shown.text.find("line 27").unwrap(), ..shown.clone() };
        field.shown = &up;
        field.scroll = laid.scroll;
        assert_eq!(field.lay().caret, (1, 2));
        assert_eq!(field.lay().scroll, 25);
    }

    #[test]
    fn a_view_of_its_own_draws_the_cursor_where_it_is() {
        assert_eq!(with_cursor("\x1b[1m❯\x1b[0m teh", 3), "\x1b[1m❯\x1b[0m t\x1b[7me\x1b[27mh");
        assert_eq!(with_cursor("ab", 2), "ab\x1b[7m \x1b[27m");
    }

    #[test]
    fn the_mode_is_written_into_the_line() {
        let line = rule(30, theme::SUBTLE, Some(("plan", theme::MODE_PLAN)), false);
        assert_eq!(line, format!("{} plan ─────", "─".repeat(19)));
        assert_eq!(str_width(&line), 30);
        assert_eq!(rule(12, theme::SUBTLE, Some(("plan", theme::MODE_PLAN)), false), "─".repeat(12));
    }
}
