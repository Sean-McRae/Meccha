//! The live region: rows at the bottom of the terminal that are redrawn in
//! place, under text that scrolls away as usual.
//!
//! The stage knows what is on screen, cell by cell. Drawing a frame sends
//! the runs of cells that differ and nothing else; an unchanged frame sends
//! nothing. All methods return bytes, so whoever owns the terminal writes
//! them (see [`Stage::send`]).

use crate::cells::{write_glyph, Row, Style};
use std::io::Write;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const SYNC_BEGIN: &str = "\x1b[?2026h";
pub const SYNC_END: &str = "\x1b[?2026l";
/// Erase the cursor's row and everything below it. Plain `\x1b[J` in the
/// top-left corner makes tmux push the whole screen into scrollback.
pub const CLEAR_BELOW: &str = "\x1b[2K\x1b7\x1b[1B\x1b[J\x1b8";

/// Unchanged cells between two changed runs that are cheaper to send again
/// than to step over.
const BRIDGE: usize = 6;
/// A write that takes this long means the terminal cannot keep up.
const SLOW_WRITE: Duration = Duration::from_millis(40);
/// Time between frames then.
const SLOW_FRAME: Duration = Duration::from_millis(250);
/// Quick writes in a row that end it.
const QUICK_WRITES: u8 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    pub cols: usize,
    pub rows: usize,
}

type Draw = dyn Fn(Instant) -> (String, Option<Instant>) + Send + Sync;

/// One row of a frame, as text with SGR styles.
#[derive(Clone)]
pub enum Line {
    Still(String),
    /// A row that depends on the time: its text now, and when it will
    /// change next (`None`: not by itself).
    Moving(Arc<Draw>),
}

impl Line {
    pub fn moving(draw: impl Fn(Instant) -> (String, Option<Instant>) + Send + Sync + 'static) -> Self {
        Line::Moving(Arc::new(draw))
    }
}

impl From<String> for Line {
    fn from(text: String) -> Self {
        Line::Still(text)
    }
}

impl From<&str> for Line {
    fn from(text: &str) -> Self {
        Line::Still(text.to_string())
    }
}

/// What the region shows.
#[derive(Clone, Default)]
pub struct Frame {
    pub lines: Vec<Line>,
    /// Row and column of the terminal's cursor; hidden when `None`.
    pub caret: Option<(usize, usize)>,
    /// The first line that keeps its place on screen when the region holds
    /// its height: lines before it are held from above, the others from
    /// below.
    pub anchor: usize,
}

impl Frame {
    pub fn of(lines: Vec<String>) -> Self {
        Self { lines: lines.into_iter().map(Line::Still).collect(), caret: None, anchor: 0 }
    }
}

type Paint = dyn Fn(Instant) -> (Vec<String>, Option<Instant>) + Send + Sync;

/// Something that moves in the text just above the region: it is painted in
/// place until anything is printed, the terminal is resized or it scrolls
/// away. Then it stays as it is.
pub struct Picture {
    /// Rows from its first one down to the region.
    pub up: usize,
    pub col: usize,
    /// Its rows, all as wide as each other, at a time; and when they change.
    pub draw: Arc<Paint>,
    /// The rows it is left with.
    pub rest: Vec<String>,
    /// The rows on screen.
    pub shown: Vec<String>,
}

pub struct Stage {
    frame: Frame,
    picture: Option<Picture>,
    /// The most rows the region has had since the picture came.
    reach: usize,
    /// The rows on screen; empty when the region is not drawn.
    shown: Vec<Row>,
    /// Where the cursor rests: a row of `shown` and its column.
    at: (usize, usize),
    /// Terminal size at the last drawing.
    size: Size,
    cursor_hidden: bool,
    /// The text above ended with a newline, so the region has a row of its
    /// own to start on.
    fresh: bool,
    /// Rows above and below the anchor that the region does not give back.
    held: Option<(usize, usize)>,
    /// What empty cells look like.
    canvas: Style,
    /// When the frame changes by itself.
    due: Option<Instant>,
    drawn_at: Option<Instant>,
    slow: bool,
    quick_writes: u8,
}

impl Default for Stage {
    fn default() -> Self {
        Self::new()
    }
}

impl Stage {
    pub const fn new() -> Self {
        Self {
            frame: Frame { lines: Vec::new(), caret: None, anchor: 0 },
            picture: None,
            reach: 0,
            shown: Vec::new(),
            at: (0, 0),
            size: Size { cols: 0, rows: 0 },
            cursor_hidden: false,
            fresh: true,
            held: None,
            canvas: Style { fg: crate::cells::Color::Default, bg: crate::cells::Color::Default, attributes: 0 },
            due: None,
            drawn_at: None,
            slow: false,
            quick_writes: 0,
        }
    }

    /// What to show from the next [`Stage::draw`] on.
    pub fn set(&mut self, frame: Frame) {
        self.frame = frame;
    }

    pub fn frame(&self) -> &Frame {
        &self.frame
    }

    /// Whether the region is on screen.
    pub fn is_drawn(&self) -> bool {
        !self.shown.is_empty()
    }

    /// Whether there is anything to draw.
    pub fn is_empty(&self) -> bool {
        self.frame.lines.is_empty()
    }

    /// While on, the region never gets smaller: what goes away leaves empty
    /// rows, and text printed above takes them.
    pub fn hold(&mut self, on: bool) {
        self.held = on.then(|| self.held.unwrap_or((0, 0)));
    }

    /// The style of plain and empty cells, as an SGR sequence (or nothing).
    pub fn set_canvas(&mut self, sgr: &str) {
        let mut style = Style::default();
        if let Some(params) = sgr.strip_prefix("\x1b[").and_then(|s| s.strip_suffix('m')) {
            style.apply(params);
        }
        if style != self.canvas {
            self.canvas = style;
            // Every cell looks different now.
            self.size = Size { cols: 0, rows: 0 };
        }
    }

    /// The text above stopped in the middle of a line, or not.
    pub fn set_fresh(&mut self, fresh: bool) {
        self.fresh = fresh;
    }

    pub fn is_fresh(&self) -> bool {
        self.fresh
    }

    /// When the region wants to be drawn again.
    pub fn due(&self) -> Option<Instant> {
        let due = self.due?;
        Some(match self.drawn_at {
            Some(at) if self.slow => due.max(at + SLOW_FRAME),
            _ => due,
        })
    }

    /// The rows the cursor stands below the region's first one, and how many
    /// rows there are.
    pub fn cursor_place(&self) -> Option<(usize, usize)> {
        self.is_drawn().then_some((self.at.0, self.shown.len()))
    }

    /// The line of the frame shown in row `row` of the region.
    pub fn line_at(&self, row: usize) -> Option<usize> {
        let (above, _) = self.padding(self.frame.lines.len());
        let skipped = self.skipped(above);
        (row + skipped).checked_sub(above).filter(|line| *line < self.frame.lines.len())
    }

    // ── Laying out ──

    /// Empty rows above and below the frame while the region holds its
    /// height.
    fn padding(&self, lines: usize) -> (usize, usize) {
        let anchor = self.frame.anchor.min(lines);
        match self.held {
            Some((above, below)) if lines > 0 => (above.saturating_sub(anchor), below.saturating_sub(lines - anchor)),
            _ => (0, 0),
        }
    }

    /// Rows cut off at the top when the terminal is too low.
    fn skipped(&self, above: usize) -> usize {
        let (_, below) = self.padding(self.frame.lines.len());
        (above + self.frame.lines.len() + below).saturating_sub(self.size.rows.saturating_sub(1).max(1))
    }

    /// The frame's rows at `now` and where the cursor goes.
    fn layout(&mut self, now: Instant) -> (Vec<Row>, Option<(usize, usize)>) {
        self.due = None;
        // The last column stays empty: a full row waits to wrap, and joins
        // the next one when the terminal is resized.
        let columns = self.size.cols.saturating_sub(1).max(1);
        let mut rows = Vec::with_capacity(self.frame.lines.len());
        for line in &self.frame.lines {
            let row = match line {
                Line::Still(text) => Row::parse(text, columns),
                Line::Moving(draw) => {
                    let (text, next) = draw(now);
                    self.due = match (self.due, next) {
                        (Some(a), Some(b)) => Some(a.min(b)),
                        (a, b) => a.or(b),
                    };
                    Row::parse(&text, columns)
                }
            };
            rows.push(row.over(self.canvas));
        }
        let lines = rows.len();
        let anchor = self.frame.anchor.min(lines);
        // Held rows never cost the frame any of its own.
        let room = self.size.rows.saturating_sub(1).max(1).saturating_sub(lines);
        if let Some((above, below)) = &mut self.held {
            if lines > 0 {
                let extra_below = below.saturating_sub(lines - anchor).min(room);
                let extra_above = above.saturating_sub(anchor).min(room - extra_below);
                (*above, *below) = (anchor + extra_above, lines - anchor + extra_below);
            }
        }
        let (above, below) = self.padding(lines);
        rows.splice(0..0, std::iter::repeat_n(Row::default(), above));
        rows.extend(std::iter::repeat_n(Row::default(), below));
        let skipped = if lines == 0 { 0 } else { self.skipped(above) };
        rows.drain(..skipped);
        let caret = self.frame.caret.map(|(row, col)| ((row + above).saturating_sub(skipped).min(rows.len().saturating_sub(1)), col.min(columns)));
        (rows, caret)
    }

    // ── Moving about ──

    /// From where the cursor rests to the region's first row, first column,
    /// after the terminal wrapped rows that no longer fit.
    fn to_top(&self, out: &mut String) {
        let up: usize = if self.shown.is_empty() {
            0
        } else {
            let cols = self.size.cols;
            let above: usize = self.shown[..self.at.0].iter().map(|row| row.rows_at(cols)).sum();
            above + self.shown[self.at.0].place_at(self.at.1, cols).0
        };
        out.push('\r');
        if up > 0 {
            out.push_str(&format!("\x1b[{up}A"));
        }
    }

    fn hide_cursor(&mut self, out: &mut String) {
        if !std::mem::replace(&mut self.cursor_hidden, true) {
            out.push_str("\x1b[?25l");
        }
    }

    fn show_cursor(&mut self, out: &mut String) {
        if std::mem::replace(&mut self.cursor_hidden, false) {
            out.push_str("\x1b[?25h");
        }
    }

    /// Erase with the canvas behind.
    fn erase_with(&self, sequence: &str, out: &mut String) {
        self.canvas.write_from(Style::default(), out);
        out.push_str(sequence);
        Style::default().write_from(self.canvas, out);
    }

    fn write_row(&self, row: &Row, out: &mut String) {
        // Rows are erased from their first column. tmux, for one, remembers
        // the widest text a row held when only its end is erased, and wraps
        // it by that width after a resize.
        self.erase_with("\x1b[2K", out);
        write_cells(row, 0, row.width(), out);
    }

    /// Every row from the region's first one, where the cursor is.
    fn paint_all(&mut self, rows: Vec<Row>, caret: Option<(usize, usize)>, out: &mut String) {
        for (index, row) in rows.iter().enumerate() {
            if index > 0 {
                out.push_str("\r\n");
            }
            self.write_row(row, out);
        }
        if rows.is_empty() {
            self.erase_with(CLEAR_BELOW, out);
            self.at = (0, 0);
            self.shown = rows;
            self.show_cursor(out);
            return;
        }
        // From behind the last row's text: below may be nothing but the edge.
        self.erase_with("\x1b[J", out);
        self.at = (rows.len() - 1, rows.last().map_or(0, Row::width));
        self.shown = rows;
        self.rest(caret, out);
    }

    /// Leave the cursor where typing happens, or out of sight.
    fn rest(&mut self, caret: Option<(usize, usize)>, out: &mut String) {
        match caret {
            Some(to) => {
                self.move_to(to, out);
                self.show_cursor(out);
            }
            None => {
                self.hide_cursor(out);
                // It may have been on a row that is gone.
                if self.at.0 >= self.shown.len() {
                    self.move_to((self.shown.len() - 1, 0), out);
                }
            }
        }
    }

    /// Move within the rows on screen.
    fn move_to(&mut self, (row, col): (usize, usize), out: &mut String) {
        if row < self.at.0 {
            out.push_str(&format!("\x1b[{}A", self.at.0 - row));
        } else if row > self.at.0 {
            out.push_str(&format!("\x1b[{}B", row - self.at.0));
        }
        if col != self.at.1 {
            // By column number: right whatever the terminal made of the
            // glyphs before it.
            out.push_str(&if col == 0 { "\r".to_string() } else { format!("\x1b[{}G", col + 1) });
        }
        self.at = (row, col);
    }

    /// Send only what differs from the rows on screen.
    fn paint_changes(&mut self, rows: Vec<Row>, caret: Option<(usize, usize)>, out: &mut String) {
        let old = std::mem::take(&mut self.shown);
        let mut changed = (0..rows.len().max(old.len())).filter(|i| rows.get(*i) != old.get(*i)).peekable();
        // Typing changes the row the cursor is on; anything else moves it.
        let first = changed.peek().copied();
        if first.is_some_and(|row| row != self.at.0) || changed.clone().nth(1).is_some() || caret.is_none() {
            self.hide_cursor(out);
        }
        for index in changed {
            let Some(row) = rows.get(index) else {
                // The rest of the old rows.
                self.move_to((index, 0), out);
                self.erase_with(if index == 0 { CLEAR_BELOW } else { "\x1b[2K\x1b[J" }, out);
                break;
            };
            let Some(before) = old.get(index) else {
                // One more row than there was.
                self.move_to((index - 1, self.at.1), out);
                out.push_str("\r\n");
                self.write_row(row, out);
                self.at = (index, row.width());
                continue;
            };
            if row.width() < before.width() {
                self.move_to((index, 0), out);
                self.write_row(row, out);
                self.at = (index, row.width());
                continue;
            }
            for (from, to) in changed_runs(before, row) {
                self.move_to((index, from), out);
                write_cells(row, from, to, out);
                self.at = (index, to);
            }
        }
        self.shown = rows;
        self.rest(caret, out);
    }

    // ── A picture above ──

    /// Let `picture` move above the region from the next drawing on.
    pub fn set_picture(&mut self, picture: Picture) {
        self.picture = Some(picture);
        self.reach = 0;
    }

    /// Leave the picture as it rests, for good.
    fn settle_picture(&mut self) -> String {
        let mut out = String::new();
        if let Some(mut picture) = self.picture.take() {
            let rest = std::mem::take(&mut picture.rest);
            self.paint_picture(&mut picture, rest, &mut out);
        }
        out
    }

    /// From wherever the cursor rests, and back.
    fn paint_picture(&self, picture: &mut Picture, rows: Vec<String>, out: &mut String) {
        if picture.shown == rows || picture.up + self.reach.max(self.shown.len()) >= self.size.rows {
            return;
        }
        out.push_str("\x1b7");
        for (index, row) in rows.iter().enumerate().filter(|(i, row)| picture.shown.get(*i) != Some(row)) {
            let Some(up) = (picture.up + self.at.0).checked_sub(index).filter(|up| *up > 0) else { continue };
            out.push_str(&format!("\x1b8\x1b[{up}A\x1b[{}G{row}", picture.col + 1));
        }
        out.push_str("\x1b8");
        picture.shown = rows;
    }

    fn draw_picture(&mut self, now: Instant, out: &mut String) {
        self.reach = self.reach.max(self.shown.len());
        let Some(mut picture) = self.picture.take() else { return };
        let (rows, next) = (picture.draw)(now);
        self.paint_picture(&mut picture, rows, out);
        if picture.up + self.reach < self.size.rows {
            self.due = match (self.due, next) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            self.picture = Some(picture);
        }
    }

    // ── What the owner calls ──

    /// The bytes that bring the screen to the current frame; empty when it
    /// already shows it.
    pub fn draw(&mut self, now: Instant, size: Size) -> String {
        if !self.fresh || (self.frame.lines.is_empty() && self.shown.is_empty()) {
            return String::new();
        }
        let resized = std::mem::replace(&mut self.size, size) != size;
        if resized && self.is_drawn() {
            self.picture = None;
        }
        let (rows, caret) = self.layout(now);
        self.drawn_at = Some(now);
        let mut body = String::new();
        if resized || self.shown.is_empty() || rows.is_empty() {
            self.hide_cursor(&mut body);
            self.to_top(&mut body);
            self.paint_all(rows, caret, &mut body);
        } else {
            self.paint_changes(rows, caret, &mut body);
        }
        self.draw_picture(now, &mut body);
        in_sync(body)
    }

    /// The bytes that ask the terminal how wide it draws clusters
    /// ([`crate::width::PROBE`]), on a row that is drawn again after it.
    pub fn probe(&mut self) -> String {
        let mut out = String::new();
        let Some(row) = self.shown.iter().position(|row| row.width() == 0) else {
            return out;
        };
        let rest = self.at;
        self.move_to((row, 0), &mut out);
        out.push_str(crate::width::PROBE);
        self.write_row(&self.shown[row], &mut out);
        self.at = (row, usize::MAX);
        self.move_to(rest, &mut out);
        in_sync(out)
    }

    /// Print `text` above the region.
    pub fn print(&mut self, text: &str, now: Instant, size: Size) -> String {
        if text.is_empty() {
            return String::new();
        }
        let mut out = self.settle_picture();
        self.size = size;
        out.reserve(text.len() + 256);
        let ended = text.ends_with('\n');
        let body = text.strip_suffix('\n').unwrap_or(text);
        let mut lines = 0;
        let mut wraps = false;
        for line in body.split('\n') {
            let width = crate::width::visible_width(line);
            wraps |= width >= size.cols;
            lines += width.div_ceil(size.cols.max(1)).max(1);
        }
        let redraw = ended && !self.frame.lines.is_empty();
        if self.is_drawn() {
            self.hide_cursor(&mut out);
            self.to_top(&mut out);
            // Rows are written over what is there, so nothing goes blank in
            // between; a line that wraps, or no region after it, would leave
            // old text standing.
            if wraps || !redraw {
                self.erase_with(CLEAR_BELOW, &mut out);
            }
            self.shown.clear();
            self.at = (0, 0);
        }
        // Start every line on an erased row (see `write_row`).
        if self.fresh {
            self.erase_with("\x1b[2K", &mut out);
        }
        for (index, line) in body.split('\n').enumerate() {
            if index > 0 {
                out.push_str("\r\n");
                self.erase_with("\x1b[2K", &mut out);
            }
            out.push_str(line);
        }
        if ended {
            out.push_str("\r\n");
        }
        self.fresh = ended;
        if let Some((above, below)) = &mut self.held {
            let from_above = lines.min(above.saturating_sub(self.frame.anchor));
            *above -= from_above;
            *below = below.saturating_sub(lines - from_above);
        }
        if redraw {
            let (rows, caret) = self.layout(now);
            self.drawn_at = Some(now);
            self.paint_all(rows, caret, &mut out);
        } else {
            self.show_cursor(&mut out);
        }
        in_sync(out)
    }

    /// Take the last `rows` rows above the region back.
    pub fn retract(&mut self, rows: usize, now: Instant, size: Size) -> String {
        let mut out = self.settle_picture();
        self.size = size;
        self.hide_cursor(&mut out);
        self.to_top(&mut out);
        self.shown.clear();
        self.at = (0, 0);
        out.push_str(&format!("\x1b[{rows}A"));
        self.erase_with(CLEAR_BELOW, &mut out);
        if let Some((above, _)) = &mut self.held {
            *above += rows;
        }
        let (new, caret) = self.layout(now);
        self.paint_all(new, caret, &mut out);
        in_sync(out)
    }

    /// Take the region off the screen. The frame stays, for the next
    /// [`Stage::draw`]; [`Stage::clear`] forgets it as well.
    pub fn erase(&mut self, size: Size) -> String {
        let mut out = self.settle_picture();
        if self.is_drawn() {
            self.size = size;
            self.to_top(&mut out);
            self.erase_with(CLEAR_BELOW, &mut out);
            self.shown.clear();
            self.at = (0, 0);
        }
        self.show_cursor(&mut out);
        out
    }

    pub fn clear(&mut self, size: Size) -> String {
        self.frame = Frame::default();
        self.due = None;
        if self.held.is_some() {
            self.held = Some((0, 0));
        }
        self.erase(size)
    }

    /// The screen was changed by someone else: nothing of the region is on
    /// it, and the cursor stands where the region begins.
    pub fn forget(&mut self) {
        self.shown.clear();
        self.at = (0, 0);
    }

    /// Write `bytes`, and notice when the terminal cannot keep up.
    pub fn send(&mut self, out: &mut impl Write, bytes: &str) {
        if bytes.is_empty() {
            return;
        }
        let began = Instant::now();
        let _ = out.write_all(bytes.as_bytes());
        let _ = out.flush();
        if began.elapsed() >= SLOW_WRITE {
            (self.slow, self.quick_writes) = (true, 0);
        } else if self.slow {
            self.quick_writes += 1;
            self.slow = self.quick_writes < QUICK_WRITES;
        }
    }
}

fn in_sync(body: String) -> String {
    if body.is_empty() { body } else { format!("{SYNC_BEGIN}{body}{SYNC_END}") }
}

/// Write the cells `from..to` of `row`, colors merged, and end plain.
fn write_cells(row: &Row, from: usize, to: usize, out: &mut String) {
    let mut style = Style::default();
    for cell in &row.cells[from..to] {
        cell.style.write_from(style, out);
        style = cell.style;
        write_glyph(&cell.glyph, out);
    }
    if style != Style::default() {
        out.push_str("\x1b[0m");
    }
}

/// The runs of cells to send again, each from the first column of a glyph
/// to the end of one.
fn changed_runs(old: &Row, new: &Row) -> Vec<(usize, usize)> {
    use crate::cells::Glyph;
    let differs = |at: usize| old.cells.get(at) != new.cells.get(at);
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for at in (0..new.width()).filter(|at| differs(*at)) {
        match runs.last_mut() {
            Some((_, end)) if at <= *end + BRIDGE => *end = at + 1,
            _ => runs.push((at, at + 1)),
        }
    }
    let tail = |at: usize| new.cells.get(at).is_some_and(|c| c.glyph == Glyph::Tail);
    // Half of a wide glyph that stood there before goes with the other half.
    let old_tail = |at: usize| old.cells.get(at).is_some_and(|c| c.glyph == Glyph::Tail);
    let mut whole: Vec<(usize, usize)> = Vec::new();
    for (mut from, mut to) in runs {
        while from > 0 && (tail(from) || old_tail(from)) {
            from -= 1;
        }
        while tail(to) || (old_tail(to) && to < new.width()) {
            to += 1;
        }
        match whole.last_mut() {
            Some((_, end)) if from <= *end => *end = to.max(*end),
            _ => whole.push((from, to)),
        }
    }
    whole
}

#[cfg(test)]
mod tests;
