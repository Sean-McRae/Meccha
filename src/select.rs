//! Arrow-key selection dialogs drawn inline at the bottom of the scrollback.
//!
//! A [`Dialog`] owns the keyboard and a block of screen lines. Each call to
//! [`Dialog::select`] draws a list (optionally inside a rounded frame), redraws
//! it in place on every key, and erases itself when answered, so the caller
//! can leave a single summary line with [`Dialog::print`].
//!
//! Keys: ↑/↓ (or k/j, Tab/Shift+Tab) move, Enter confirms, number keys jump
//! and confirm, Space toggles in multi-select, Esc cancels, Ctrl+C
//! interrupts. Rows marked editable accept inline text while focused.

use crate::input::{Key, KeyReader, LineEditor};
use crate::theme::{self, glyph};
use std::io::{IsTerminal, Write};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

/// One selectable row.
#[derive(Clone, Debug, Default)]
pub struct Choice {
    pub label: String,
    pub description: Option<String>,
    /// Makes the row accept typed text while focused.
    pub input: Option<ChoiceInput>,
}

#[derive(Clone, Debug)]
pub struct ChoiceInput {
    /// Dim text shown while nothing has been typed.
    pub placeholder: String,
    /// `true`: typed text replaces the label ("Other" rows).
    /// `false`: typed text appears on its own line under the label.
    pub replaces_label: bool,
}

impl Choice {
    pub fn new(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            ..Self::default()
        }
    }

    pub fn describe(mut self, description: impl Into<String>) -> Self {
        let description = description.into();
        if !description.trim().is_empty() {
            self.description = Some(description);
        }
        self
    }

    pub fn editable(mut self, placeholder: impl Into<String>, replaces_label: bool) -> Self {
        self.input = Some(ChoiceInput {
            placeholder: placeholder.into(),
            replaces_label,
        });
        self
    }
}

/// Lays out the content above the choices for a given body width.
pub type BodyFn<'a> = Box<dyn Fn(usize) -> Vec<String> + 'a>;

/// Everything a selection needs to draw itself.
pub struct SelectSpec<'a> {
    /// Frame title; `None` draws without a frame.
    pub title: Option<String>,
    /// Muted text at the right end of the frame's top border (e.g. `1/3`).
    pub title_right: Option<String>,
    /// Content above the question, laid out for the given width (each line
    /// must fit). May be trimmed to fit the screen height.
    pub body: Option<BodyFn<'a>>,
    /// The question, shown right above the choices.
    pub question: Option<String>,
    pub choices: Vec<Choice>,
    pub multi: bool,
    pub initial: usize,
    /// Single-key shortcuts that confirm a row (e.g. `y` → 0), only when no
    /// editable row is focused.
    pub hotkeys: Vec<(char, usize)>,
    /// Footer key hints shown under the choices.
    pub hints: Vec<(&'static str, &'static str)>,
    pub color: bool,
}

impl<'a> SelectSpec<'a> {
    pub fn new(choices: Vec<Choice>, color: bool) -> Self {
        Self {
            title: None,
            title_right: None,
            body: None,
            question: None,
            choices,
            multi: false,
            initial: 0,
            hotkeys: Vec::new(),
            hints: Vec::new(),
            color,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SelectOutcome {
    /// Single choice, with the row's typed text (empty when none).
    Chosen { index: usize, text: String },
    /// Multi-select: checked rows in order, plus any typed text.
    Multi { indices: Vec<usize>, text: String },
    /// Esc.
    Cancelled,
    /// Ctrl+C. The running turn has been asked to stop.
    Interrupted,
}

static DIALOG_LOCK: Mutex<()> = Mutex::new(());

/// Exclusive, interactive dialog session. Dropping it erases anything still
/// drawn, shows the cursor, and releases deferred output.
pub struct Dialog {
    reader: KeyReader,
    painter: Painter,
    color: bool,
    _lock: MutexGuard<'static, ()>,
}

impl Dialog {
    /// Open a dialog, or `None` when stdin/stdout are not interactive
    /// terminals (callers fall back to a plain numbered prompt).
    pub fn open(color: bool) -> Option<Self> {
        if !std::io::stdout().is_terminal() {
            return None;
        }
        let lock = DIALOG_LOCK.lock().unwrap_or_else(|poison| poison.into_inner());
        // Let the renderer print the pending tool header and clear its live
        // region first: once the dialog flag is up, renderer output is
        // deferred, which would push the header below the dialog.
        crate::input::wait_prompt_ready(Duration::from_millis(250));
        crate::input::set_dialog_active(true);
        crate::input::clear_bottom_line();
        let Some(reader) = KeyReader::open() else {
            crate::input::set_dialog_active(false);
            crate::input::flush_deferred_output();
            return None;
        };
        let painter = Painter::default();
        painter.write("\r\x1b[K\x1b[?25l");
        Some(Self {
            reader,
            painter,
            color,
            _lock: lock,
        })
    }

    /// Print permanent text (e.g. the one-line outcome) after erasing the
    /// current frame. Lines must end with `\n`.
    pub fn print(&mut self, text: &str) {
        self.painter.erase();
        if !text.is_empty() {
            crate::input::note_scrollback_write();
        }
        let rendered = theme::paint_canvas(text, self.color).replace('\n', "\r\n");
        self.painter.write(&rendered);
    }

    /// Erase the dialog and repaint the bullet of the tool header printed
    /// directly above it (the renderer prints `● Name(target)` at column 0
    /// right before a permission dialog opens).
    pub fn recolor_header(&mut self, hex: &str) {
        self.painter.erase();
        let bullet = theme::paint_hex(hex, theme::glyph::BULLET, self.color);
        self.painter.write(&format!("\x1b[1A\r{bullet}\r\x1b[1B"));
    }

    pub fn select(&mut self, spec: &SelectSpec) -> SelectOutcome {
        let mut state = State::new(spec);
        loop {
            let (width, height) = screen_size();
            let lines = render(spec, &state, width, height);
            self.painter.draw(&lines, width, spec.color);
            let key = match self.reader.read(Duration::from_millis(200)) {
                Ok(Some(key)) => key,
                Ok(None) => continue, // re-check size; redraw is cheap and flicker-free
                Err(()) => {
                    self.painter.erase();
                    return SelectOutcome::Cancelled;
                }
            };
            if let Some(outcome) = state.handle(spec, key) {
                self.painter.erase();
                if outcome == SelectOutcome::Interrupted {
                    self.reader.interrupt_turn();
                }
                return outcome;
            }
        }
    }
}

impl Drop for Dialog {
    fn drop(&mut self) {
        self.painter.erase();
        self.painter.write("\x1b[?25h");
        crate::input::set_dialog_active(false);
        crate::input::flush_deferred_output();
    }
}

/// Terminal size (columns, rows) with sane floors.
fn screen_size() -> (usize, usize) {
    let width = theme::terminal_width();
    let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
    let rows = if unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut ws) } == 0 && ws.ws_row > 0 {
        ws.ws_row as usize
    } else {
        24
    };
    (width.max(20), rows.max(8))
}

// ── Painter ─────────────────────────────────────────────────────────────────

/// Draws a block of lines in place and remembers its height so it can be
/// redrawn or erased. Lines never exceed the width they were drawn for, so
/// one line is one row, unless the terminal was resized since.
#[derive(Default)]
struct Painter {
    /// Visible width of each drawn line.
    drawn: Vec<usize>,
    last: Vec<String>,
    last_width: usize,
}

/// Physical rows `widths` occupy on a terminal `width` columns wide.
fn rows_for(widths: &[usize], width: usize) -> usize {
    let width = width.max(1);
    widths.iter().map(|w| w.div_ceil(width).max(1)).sum()
}

impl Painter {
    fn write(&self, text: &str) {
        let mut out = std::io::stdout().lock();
        let _ = out.write_all(text.as_bytes());
        let _ = out.flush();
    }

    fn rewind(&self, width: usize) -> String {
        let rows = rows_for(&self.drawn, width);
        if rows == 0 {
            "\r".to_string()
        } else {
            format!("\r\x1b[{rows}A")
        }
    }

    fn draw(&mut self, lines: &[String], width: usize, color: bool) {
        if lines == self.last.as_slice() && width == self.last_width {
            return;
        }
        // Synchronized update: terminals that support it swap the frame
        // atomically; the rest overwrite line by line without clearing first.
        let mut out = String::from("\x1b[?2026h");
        out.push_str(&self.rewind(width));
        for line in lines {
            out.push_str("\x1b[2K");
            out.push_str(&theme::paint_canvas(line, color));
            out.push_str("\r\n");
        }
        out.push_str("\x1b[J\x1b[?2026l");
        self.write(&out);
        self.drawn = lines.iter().map(|l| theme::visible_width(l)).collect();
        self.last = lines.to_vec();
        self.last_width = width;
    }

    fn erase(&mut self) {
        if self.drawn.is_empty() {
            return;
        }
        let (width, _) = screen_size();
        let out = format!("{}\x1b[J", self.rewind(width));
        self.write(&out);
        self.drawn.clear();
        self.last.clear();
    }
}

// ── State and keys ──────────────────────────────────────────────────────────

struct State {
    focus: usize,
    checked: Vec<bool>,
    editors: Vec<LineEditor>,
}

impl State {
    fn new(spec: &SelectSpec) -> Self {
        let n = spec.choices.len();
        Self {
            focus: spec.initial.min(n.saturating_sub(1)),
            checked: vec![false; n],
            editors: (0..n).map(|_| LineEditor::default()).collect(),
        }
    }

    fn editing(&self, spec: &SelectSpec) -> bool {
        spec.choices.get(self.focus).map(|c| c.input.is_some()).unwrap_or(false)
    }

    fn text(&self, index: usize) -> String {
        self.editors.get(index).map(|e| e.text.trim().to_string()).unwrap_or_default()
    }

    fn confirm(&mut self, spec: &SelectSpec, index: usize) -> SelectOutcome {
        if spec.multi {
            let mut indices: Vec<usize> = (0..spec.choices.len())
                .filter(|&i| self.checked[i] || (spec.choices[i].input.is_some() && !self.text(i).is_empty()))
                .collect();
            if indices.is_empty() {
                indices.push(index);
            }
            let text = indices
                .iter()
                .find(|&&i| spec.choices[i].input.is_some())
                .map(|&i| self.text(i))
                .unwrap_or_default();
            SelectOutcome::Multi { indices, text }
        } else {
            SelectOutcome::Chosen {
                index,
                text: self.text(index),
            }
        }
    }

    /// Apply one key; `Some` when the selection is finished.
    fn handle(&mut self, spec: &SelectSpec, key: Key) -> Option<SelectOutcome> {
        let n = spec.choices.len();
        if n == 0 {
            return Some(SelectOutcome::Cancelled);
        }
        let editing = self.editing(spec);
        match key {
            Key::Ctrl('c') => return Some(SelectOutcome::Interrupted),
            Key::Esc => return Some(SelectOutcome::Cancelled),
            Key::Ctrl('d') if !editing || self.editors[self.focus].text.is_empty() => {
                return Some(SelectOutcome::Cancelled)
            }
            Key::Up | Key::BackTab | Key::Ctrl('p') => self.focus = (self.focus + n - 1) % n,
            Key::Down | Key::Tab | Key::Ctrl('n') => self.focus = (self.focus + 1) % n,
            Key::PageUp => self.focus = 0,
            Key::PageDown => self.focus = n - 1,
            // Enter submits; a multi-select with nothing checked takes the focused row.
            Key::Enter => return Some(self.confirm(spec, self.focus)),
            // While an editable row is focused, keys edit its text.
            key if editing => {
                let _ = self.editors[self.focus].apply(&key);
                if spec.multi {
                    let has_text = !self.editors[self.focus].text.trim().is_empty();
                    self.checked[self.focus] = has_text;
                }
            }
            Key::Home => self.focus = 0,
            Key::End => self.focus = n - 1,
            Key::Char('k') => self.focus = (self.focus + n - 1) % n,
            Key::Char('j') => self.focus = (self.focus + 1) % n,
            Key::Char(' ') if spec.multi => self.checked[self.focus] = !self.checked[self.focus],
            Key::Char(ch) if ch.is_ascii_digit() && ch != '0' => {
                let index = ch as usize - '1' as usize;
                if index < n {
                    self.focus = index;
                    // Editable rows only take focus, so the user can type.
                    if spec.choices[index].input.is_none() {
                        if !spec.multi {
                            return Some(self.confirm(spec, index));
                        }
                        self.checked[index] = !self.checked[index];
                    }
                }
            }
            Key::Char(ch) => {
                let lower = ch.to_ascii_lowercase();
                if let Some(&(_, index)) = spec.hotkeys.iter().find(|(k, _)| *k == lower) {
                    if index < n {
                        self.focus = index;
                        if spec.choices[index].input.is_none() {
                            return Some(self.confirm(spec, index));
                        }
                    }
                } else if !ch.is_control() {
                    // Typing on a list that has an editable row jumps there.
                    if let Some(index) = spec.choices.iter().position(|c| c.input.is_some()) {
                        if !ch.is_ascii_digit() && ch != ' ' {
                            self.focus = index;
                            let _ = self.editors[index].apply(&Key::Char(ch));
                            if spec.multi {
                                self.checked[index] = true;
                            }
                        }
                    }
                }
            }
            Key::Paste(text) => {
                if let Some(index) = spec.choices.iter().position(|c| c.input.is_some()) {
                    self.focus = index;
                    let _ = self.editors[index].apply(&Key::Paste(text));
                    if spec.multi {
                        self.checked[index] = !self.editors[index].text.trim().is_empty();
                    }
                }
            }
            _ => {}
        }
        None
    }
}

// ── Layout ──────────────────────────────────────────────────────────────────

/// Width of the frame for a terminal `width` columns wide.
pub fn frame_width(width: usize) -> usize {
    width.min(theme::MAX_CONTENT_WIDTH).max(20)
}

/// Width available to content inside the frame (after `│ ` + two-column
/// indent and ` │`).
pub fn body_width(width: usize) -> usize {
    frame_width(width).saturating_sub(6).max(10)
}

/// One rendered choice: its lines and which of them belong to it.
fn render_choice(spec: &SelectSpec, state: &State, index: usize, width: usize) -> Vec<String> {
    let color = spec.color;
    let choice = &spec.choices[index];
    let focused = index == state.focus;
    let number_w = spec.choices.len().to_string().len();
    let number = format!("{:<w$}", format!("{}.", index + 1), w = number_w + 1);
    let checkbox = if spec.multi {
        if state.checked[index] {
            format!("{} ", glyph::CHECKBOX_ON)
        } else {
            format!("{} ", glyph::CHECKBOX_OFF)
        }
    } else {
        String::new()
    };
    let pointer = if focused {
        theme::paint_bold(theme::BRAND_BRIGHT, glyph::POINTER, color)
    } else {
        " ".to_string()
    };
    let prefix_w = 2 + theme::str_width(&number) + 1 + theme::str_width(&checkbox);
    let text_w = width.saturating_sub(prefix_w).max(6);
    let indent = " ".repeat(prefix_w);
    let label_color = if focused { theme::BRAND_BRIGHT } else { theme::TEXT };
    let mut lines = Vec::new();

    let editor = &state.editors[index];
    let input = choice.input.as_ref();
    let typed = !editor.text.is_empty();
    // Rows whose label is replaced by the typed text.
    let inline_text = input.map(|i| i.replaces_label).unwrap_or(false) && (typed || focused);
    let head = |first: &str| {
        let check = if spec.multi {
            let hex = if state.checked[index] { theme::SUCCESS } else { theme::MUTED };
            theme::paint_hex(hex, &checkbox, color)
        } else {
            String::new()
        };
        format!(
            "{pointer} {}{check}{first}",
            theme::paint_hex(if focused { theme::BRAND_BRIGHT } else { theme::MUTED }, &format!("{number} "), color)
        )
    };
    if inline_text {
        let pieces = input_lines(
            &editor.text,
            editor.cursor,
            focused,
            &input.unwrap().placeholder,
            text_w,
            color,
        );
        for (i, piece) in pieces.into_iter().enumerate() {
            if i == 0 {
                lines.push(head(&piece));
            } else {
                lines.push(format!("{indent}{piece}"));
            }
        }
    } else {
        for (i, part) in theme::wrap_plain(&choice.label, text_w).iter().enumerate() {
            let styled = if focused {
                theme::paint_bold(label_color, part, color)
            } else {
                theme::paint_hex(label_color, part, color)
            };
            if i == 0 {
                lines.push(head(&styled));
            } else {
                lines.push(format!("{indent}{styled}"));
            }
        }
    }
    if let Some(description) = &choice.description {
        for part in theme::wrap_plain(description, text_w) {
            lines.push(format!("{indent}{}", theme::paint_hex(theme::MUTED, &part, color)));
        }
    }
    if let Some(input) = input {
        if !input.replaces_label && (focused || typed) {
            for piece in input_lines(&editor.text, editor.cursor, focused, &input.placeholder, text_w, color) {
                lines.push(format!("{indent}{piece}"));
            }
        }
    }
    lines
}

/// Typed text with a block cursor, wrapped by characters to `width`.
/// When empty and focused, the placeholder is shown dim behind the cursor.
fn input_lines(text: &str, cursor: usize, focused: bool, placeholder: &str, width: usize, color: bool) -> Vec<String> {
    // Reverse video is an attribute, not a color, so it is kept under NO_COLOR.
    let cursor_style = |s: &str| format!("\x1b[7m{s}\x1b[27m");
    if text.is_empty() {
        let mut parts = theme::wrap_plain(placeholder, width.saturating_sub(1));
        if focused {
            // Cursor sits on the placeholder's first character.
            let first = parts[0].clone();
            let mut chars = first.chars();
            let head = chars.next().map(|c| c.to_string()).unwrap_or_else(|| " ".to_string());
            let rest: String = chars.collect();
            parts[0] = format!("{}{}", cursor_style(&head), theme::paint_hex(theme::MUTED, &rest, color));
            for part in parts.iter_mut().skip(1) {
                *part = theme::paint_hex(theme::MUTED, part, color);
            }
        } else {
            for part in parts.iter_mut() {
                *part = theme::paint_hex(theme::MUTED, part, color);
            }
        }
        return parts;
    }
    // Lay out characters, marking the cursor cell; a cursor at the end is a
    // trailing reversed space.
    let mut cells: Vec<(String, bool)> = Vec::new();
    for (i, ch) in text.char_indices() {
        let shown = if ch == '\n' || ch == '\t' { ' ' } else { ch };
        cells.push((shown.to_string(), focused && i == cursor));
    }
    if focused && cursor >= text.len() {
        cells.push((" ".to_string(), true));
    }
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut used = 0usize;
    for (cell, is_cursor) in cells {
        let w = theme::str_width(&cell).max(1);
        if used + w > width && used > 0 {
            lines.push(std::mem::take(&mut current));
            used = 0;
        }
        if is_cursor {
            current.push_str(&cursor_style(&cell));
        } else {
            current.push_str(&theme::paint_hex(theme::TEXT, &cell, color));
        }
        used += w;
    }
    if !current.is_empty() || lines.is_empty() {
        lines.push(current);
    }
    lines
}

/// Build the full frame: optional border, body, question, choices, hints.
/// Every returned line fits in `width` columns and the total fits in
/// `height - 1` rows.
fn render(spec: &SelectSpec, state: &State, width: usize, height: usize) -> Vec<String> {
    let color = spec.color;
    let framed = spec.title.is_some();
    let inner = if framed { body_width(width) } else { width.saturating_sub(4).max(10) };

    let mut choice_blocks: Vec<Vec<String>> = (0..spec.choices.len())
        .map(|i| render_choice(spec, state, i, inner + 2))
        .collect();
    let mut question: Vec<String> = Vec::new();
    if let Some(q) = &spec.question {
        for part in theme::wrap_plain(q, inner) {
            question.push(format!("  {}", theme::paint_bold(theme::TEXT, &part, color)));
        }
    }
    let mut body: Vec<String> = spec
        .body
        .as_ref()
        .map(|f| f(inner).into_iter().map(|l| format!("  {l}")).collect())
        .unwrap_or_default();
    let hints = if spec.hints.is_empty() {
        None
    } else {
        Some(theme::truncate_visible(&theme::key_hints(&spec.hints, color), width.saturating_sub(2)))
    };

    // Height budget: frame (2 borders + top/bottom padding) + body + blank +
    // question + choices + hints.
    let chrome = if framed { 4 } else { 0 } + usize::from(hints.is_some()) * 1;
    let gap = usize::from(!body.is_empty() && (!question.is_empty() || !choice_blocks.is_empty()));
    let budget = height.saturating_sub(1).max(6);
    let choice_rows: usize = choice_blocks.iter().map(Vec::len).sum();
    let fixed = chrome + question.len() + gap;
    // Trim the body first, keeping its head and a `… +N lines` marker.
    let room_for_body = budget.saturating_sub(fixed + choice_rows);
    if body.len() > room_for_body {
        let keep = room_for_body.saturating_sub(1);
        let hidden = body.len() - keep;
        body.truncate(keep);
        if room_for_body > 0 {
            body.push(format!(
                "  {}",
                theme::paint_hex(theme::MUTED, &format!("… +{hidden} lines"), color)
            ));
        }
    }
    // Then window the choices around the focused row.
    let room_for_choices = budget.saturating_sub(fixed + body.len()).max(1);
    let mut options: Vec<String> = Vec::new();
    if choice_rows <= room_for_choices {
        for block in choice_blocks.drain(..) {
            options.extend(block);
        }
    } else {
        let mut start = state.focus;
        let mut end = state.focus + 1;
        let mut used = choice_blocks[state.focus].len();
        let room = room_for_choices.saturating_sub(2).max(1);
        loop {
            let mut grew = false;
            if end < choice_blocks.len() && used + choice_blocks[end].len() <= room {
                used += choice_blocks[end].len();
                end += 1;
                grew = true;
            }
            if start > 0 && used + choice_blocks[start - 1].len() <= room {
                start -= 1;
                used += choice_blocks[start].len();
                grew = true;
            }
            if !grew {
                break;
            }
        }
        // Align with the labels: pointer, space, number column, space.
        let label_col = 2 + spec.choices.len().to_string().len() + 2;
        let more = |n: usize, arrow: &str| {
            format!(
                "{}{}",
                " ".repeat(label_col),
                theme::paint_hex(theme::MUTED, &format!("{arrow} {n} more"), color)
            )
        };
        if start > 0 {
            options.push(more(start, "↑"));
        }
        for block in &choice_blocks[start..end] {
            options.extend(block.iter().cloned());
        }
        if end < choice_blocks.len() {
            options.push(more(choice_blocks.len() - end, "↓"));
        }
        // A single oversized row: clip it.
        options.truncate(room_for_choices);
    }

    let mut content: Vec<String> = Vec::new();
    content.extend(body.iter().cloned());
    if gap == 1 && !body.is_empty() {
        content.push(String::new());
    }
    content.extend(question);
    content.extend(options);

    let mut lines = Vec::new();
    if framed {
        let fw = frame_width(width);
        lines.push(top_border(
            spec.title.as_deref().unwrap_or(""),
            spec.title_right.as_deref(),
            fw,
            color,
        ));
        let pad_inner = fw.saturating_sub(4);
        let side = |text: &str| {
            let fitted = theme::truncate_visible(text, pad_inner);
            format!(
                "{}{}{}",
                theme::paint_hex(theme::LAVENDER, "│ ", color),
                theme::pad_visible(&fitted, pad_inner),
                theme::paint_hex(theme::LAVENDER, " │", color)
            )
        };
        lines.push(side(""));
        for line in &content {
            lines.push(side(line));
        }
        lines.push(side(""));
        lines.push(theme::paint_hex(
            theme::LAVENDER,
            &format!("╰{}╯", "─".repeat(fw.saturating_sub(2))),
            color,
        ));
    } else {
        for line in content {
            lines.push(theme::truncate_visible(&line, width));
        }
    }
    if let Some(hints) = hints {
        lines.push(format!("  {hints}"));
    }
    lines
}

/// `╭─ Title ─────────── 1/3 ─╮`
fn top_border(title: &str, right: Option<&str>, width: usize, color: bool) -> String {
    let max_title = width.saturating_sub(8 + right.map(|r| theme::str_width(r) + 3).unwrap_or(0));
    let title = theme::truncate_visible(title, max_title.max(4));
    let title_w = theme::visible_width(&title);
    let right_w = right.map(|r| theme::str_width(r) + 2).unwrap_or(0);
    // ╭─ + space + title + space + fill + [space right space ─] + ╮
    let used = 3 + title_w + 1 + right_w + usize::from(right.is_some()) + 1;
    let fill = width.saturating_sub(used);
    let mut out = String::new();
    out.push_str(&theme::paint_hex(theme::LAVENDER, "╭─ ", color));
    out.push_str(&theme::paint_bold(theme::LAVENDER, &title, color));
    out.push_str(&theme::paint_hex(theme::LAVENDER, &format!(" {}", "─".repeat(fill)), color));
    if let Some(right) = right {
        out.push_str(&theme::paint_hex(theme::MUTED, &format!(" {right} "), color));
        out.push_str(&theme::paint_hex(theme::LAVENDER, "─", color));
    }
    out.push_str(&theme::paint_hex(theme::LAVENDER, "╮", color));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(labels: &[&str]) -> SelectSpec<'static> {
        SelectSpec::new(labels.iter().map(|l| Choice::new(*l)).collect(), false)
    }

    #[test]
    fn arrows_wrap_and_enter_confirms() {
        let s = spec(&["a", "b", "c"]);
        let mut st = State::new(&s);
        assert_eq!(st.handle(&s, Key::Up), None);
        assert_eq!(st.focus, 2);
        assert_eq!(st.handle(&s, Key::Down), None);
        assert_eq!(st.focus, 0);
        st.handle(&s, Key::Char('j'));
        assert_eq!(st.handle(&s, Key::Enter), Some(SelectOutcome::Chosen { index: 1, text: String::new() }));
    }

    #[test]
    fn numbers_confirm_and_escape_cancels() {
        let s = spec(&["a", "b", "c"]);
        let mut st = State::new(&s);
        assert_eq!(st.handle(&s, Key::Char('9')), None);
        assert_eq!(st.handle(&s, Key::Char('3')), Some(SelectOutcome::Chosen { index: 2, text: String::new() }));
        let mut st = State::new(&s);
        assert_eq!(st.handle(&s, Key::Esc), Some(SelectOutcome::Cancelled));
        assert_eq!(st.handle(&s, Key::Ctrl('c')), Some(SelectOutcome::Interrupted));
    }

    #[test]
    fn multi_select_toggles_and_submits() {
        let mut s = spec(&["a", "b", "c"]);
        s.multi = true;
        let mut st = State::new(&s);
        st.handle(&s, Key::Char(' '));
        st.handle(&s, Key::Char('3'));
        assert_eq!(
            st.handle(&s, Key::Enter),
            Some(SelectOutcome::Multi { indices: vec![0, 2], text: String::new() })
        );
    }

    #[test]
    fn editable_row_takes_text() {
        let mut s = spec(&["Yes", "No"]);
        s.choices.push(Choice::new("Other").editable("Type something", true));
        let mut st = State::new(&s);
        // Typing a letter jumps to the editable row.
        st.handle(&s, Key::Char('h'));
        st.handle(&s, Key::Char('i'));
        assert_eq!(st.focus, 2);
        // j/k and digits are text while editing.
        st.handle(&s, Key::Char('j'));
        st.handle(&s, Key::Backspace);
        st.handle(&s, Key::Char('2'));
        assert_eq!(st.handle(&s, Key::Enter), Some(SelectOutcome::Chosen { index: 2, text: "hi2".into() }));
    }

    #[test]
    fn hotkeys_confirm() {
        let mut s = spec(&["Yes", "Always", "No"]);
        s.hotkeys = vec![('y', 0), ('n', 2)];
        let mut st = State::new(&s);
        assert_eq!(st.handle(&s, Key::Char('N')), Some(SelectOutcome::Chosen { index: 2, text: String::new() }));
    }

    #[test]
    fn frame_fits_width_and_height() {
        let long = "a very long option label that will certainly need to wrap across lines at narrow widths";
        let mut s = SelectSpec::new(
            vec![Choice::new(long).describe(long), Choice::new("short"), Choice::new("other").editable("Type", true)],
            false,
        );
        s.title = Some("Bash command".into());
        s.title_right = Some("1/3".into());
        s.question = Some("Do you want to proceed?".into());
        s.body = Some(Box::new(|w| (0..40).map(|i| "x".repeat(w.min(5 + i))).collect()));
        s.hints = vec![("enter", "select"), ("esc", "cancel")];
        let st = State::new(&s);
        for (width, height) in [(40, 12), (60, 20), (110, 40), (200, 50)] {
            let lines = render(&s, &st, width, height);
            assert!(lines.len() < height, "{width}x{height}: {} lines", lines.len());
            for line in &lines {
                assert!(theme::visible_width(line) <= width, "{width}: {line:?}");
            }
            // The frame is a rectangle.
            if width <= 120 {
                assert_eq!(theme::visible_width(&lines[0]), frame_width(width));
                assert_eq!(theme::visible_width(&lines[1]), frame_width(width));
            }
        }
    }

    #[test]
    fn hanging_indent_for_wrapped_labels() {
        let s = SelectSpec::new(vec![Choice::new("alpha beta gamma delta epsilon zeta eta theta")], false);
        let st = State::new(&s);
        let lines = render_choice(&s, &st, 0, 20);
        assert!(lines.len() > 1);
        assert!(lines[0].starts_with("❯ 1. "));
        assert!(lines[1].starts_with("     "));
    }

    #[test]
    fn rows_account_for_wrapping() {
        assert_eq!(rows_for(&[10, 0, 25], 10), 1 + 1 + 3);
    }
}
