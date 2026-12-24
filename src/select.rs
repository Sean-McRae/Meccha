//! Arrow-key selection dialogs drawn inline at the bottom of the scrollback.
//!
//! A [`Dialog`] owns the keyboard and a block of screen lines. Each call to
//! [`Dialog::select`] draws a list (optionally inside a rounded frame), redraws
//! it in place on every key, and erases itself when answered, so the caller
//! can leave a single summary line with [`Dialog::print`].
//!
//! Keys: ↑/↓ (or k/j, Tab/Shift+Tab) move, Enter confirms, number keys jump
//! and confirm, Space toggles in multi-select, Esc cancels, Ctrl+C
//! interrupts, Ctrl+O expands a trimmed body into a scrollable view. Rows
//! marked editable accept inline text while focused.

use crate::input::{Key, KeyReader, LineEditor};
use crate::dictate::words::{self, Look, Shown};
use crate::dictate::{self, Dictation, Fed};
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
    /// Pre-styled sample shown after the label's first line when it fits
    /// (e.g. a theme's colors).
    pub sample: Option<String>,
}

/// A label row with `` `code` `` spans (e.g. the rule in "don't ask again
/// for `cargo test` commands") in `CODE_INLINE`, backticks removed.
/// `in_code` carries an open span across wrapped rows.
fn paint_label(part: &str, label_color: &str, focused: bool, in_code: &mut bool, color: bool) -> String {
    let paint = |text: &str, code: bool| -> String {
        if text.is_empty() {
            return String::new();
        }
        let hex = if code { theme::CODE_INLINE } else { label_color };
        if focused {
            theme::paint_bold(hex, text, color)
        } else {
            theme::paint_hex(hex, text, color)
        }
    };
    if !part.contains('`') && !*in_code {
        return paint(part, false);
    }
    let mut out = String::new();
    for (i, piece) in part.split('`').enumerate() {
        if i > 0 {
            *in_code = !*in_code;
        }
        out.push_str(&paint(piece, *in_code));
    }
    out
}

/// Typed text shown on its own line under the row's label while focused.
#[derive(Clone, Debug)]
pub struct ChoiceInput {
    /// Dim text shown while nothing has been typed.
    pub placeholder: String,
    /// Shown as `•` per character (API keys).
    pub secret: bool,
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

    pub fn sample(mut self, styled: impl Into<String>) -> Self {
        self.sample = Some(styled.into());
        self
    }

    pub fn editable(mut self, placeholder: impl Into<String>) -> Self {
        self.input = Some(ChoiceInput {
            placeholder: placeholder.into(),
            secret: false,
        });
        self
    }

    /// An editable row whose text is masked (API keys).
    pub fn secret(mut self, placeholder: impl Into<String>) -> Self {
        self.input = Some(ChoiceInput {
            placeholder: placeholder.into(),
            secret: true,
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
    /// must fit). Trimmed to `body_limit` lines and to the screen height;
    /// Ctrl+O shows all of it in a scrollable view.
    pub body: Option<BodyFn<'a>>,
    /// Most body lines shown before `… +N lines (ctrl+o to expand)`.
    pub body_limit: usize,
    /// The question, shown right above the choices.
    pub question: Option<String>,
    pub choices: Vec<Choice>,
    pub multi: bool,
    pub initial: usize,
    /// Single-key shortcuts (e.g. `y` → 0), only when no editable row is
    /// focused. A shortcut to a plain row confirms it; one to an editable row
    /// focuses it and types the key.
    pub hotkeys: Vec<(char, usize)>,
    /// Footer key hints shown under the choices, most important last: at
    /// narrow widths hints are dropped from the front.
    pub hints: Vec<(&'static str, &'static str)>,
    pub color: bool,
    /// When true, typing any letter jumps to the first editable row and starts
    /// its text (natural for questions). When false, only hotkeys reach an
    /// editable row, so stray typing can never answer the dialog (approvals).
    pub type_to_edit: bool,
    /// `tab` on a plain row opens a note under it (approve with a note);
    /// the outcome carries the note as its text. Off: tab moves down.
    pub note_on_tab: bool,
    /// The person opened this dialog (`ctrl+g`), so the keys after it are for
    /// it. Off: it opened on its own, and keys that arrive with it were typed
    /// for something else (see `is_type_ahead`).
    pub opened_by_key: bool,
}

/// Placeholder of the note row `tab` opens (see `SelectSpec::note_on_tab`).
pub const NOTE_ON_TAB_PLACEHOLDER: &str = "Add a note for Meccha";

/// How long after opening a dialog ignores answer keys (see `is_type_ahead`).
const TYPE_AHEAD_GUARD: Duration = Duration::from_millis(350);
/// The same for one that had to wait while someone spoke and read it back.
const AFTER_SPEECH_GUARD: Duration = Duration::from_millis(1000);

/// After typing, how long the keyboard must be quiet before a digit or Enter
/// answers an approval dialog.
const TYPING_PAUSE: Duration = Duration::from_millis(700);

/// The text a key would type, for handing stray typing to the composer draft.
fn typed_text(key: &Key) -> Option<String> {
    match key {
        Key::Char(ch) => Some(ch.to_string()),
        Key::Paste(text) => Some(text.clone()),
        _ => None,
    }
}

/// Where a key that reached an approval dialog (one without type-to-edit)
/// goes.
#[derive(Debug, PartialEq, Eq)]
enum Route {
    /// Typed for the composer: the running turn's draft gets it.
    Draft,
    /// A deliberate note: focus the note row and type it there.
    Note,
    /// The dialog's own key (navigation, answers, Esc).
    Dialog,
}

/// Approval dialogs open on their own while the user may be typing a
/// message, so anything typed in the middle of typing (letters, digits,
/// Enter, pastes, and the line-editing keys: a Ctrl+U right after `/mi`
/// clears that line) goes to the composer draft and never answers. At rest
/// the keyboard is the dialog's: letters other than j/k jump to the note
/// row and type there, as a paste does, and digits and Enter answer.
fn route_key(key: &Key, typing: bool, hotkeys: &[(char, usize)]) -> Route {
    let hotkey = |ch: &char| hotkeys.iter().any(|(k, _)| *k == ch.to_ascii_lowercase());
    match key {
        Key::Char(ch) if hotkey(ch) => Route::Dialog,
        Key::Char(_) | Key::Enter | Key::Paste(_) if typing => Route::Draft,
        key if typing && crate::input::is_draft_edit(key) => Route::Draft,
        Key::Char(ch) if !ch.is_ascii_digit() && !matches!(ch, 'j' | 'k' | ' ') => Route::Note,
        Key::Paste(_) => Route::Note,
        _ => Route::Dialog,
    }
}

/// Hand a key typed for the composer to its draft: text is inserted, an
/// editing key edits it. False when the key does neither.
fn to_draft(key: &Key) -> bool {
    if let Some(text) = typed_text(key) {
        crate::input::append_to_draft(&text);
        true
    } else if crate::input::is_draft_edit(key) {
        crate::input::edit_draft(key);
        true
    } else {
        false
    }
}

/// Keys that could answer a dialog by accident when typed ahead. Navigation,
/// Esc, and Ctrl+C always work.
fn is_type_ahead(key: &Key) -> bool {
    matches!(key, Key::Char(_) | Key::Paste(_) | Key::Enter)
}

impl<'a> SelectSpec<'a> {
    /// Are keys still meant for what was on screen before the dialog? Only
    /// for one that opened on its own, and only for a moment.
    fn guards(&self, open_for: std::time::Duration, guard: std::time::Duration) -> bool {
        !self.opened_by_key && open_for < guard
    }

    pub fn new(choices: Vec<Choice>, color: bool) -> Self {
        Self {
            title: None,
            title_right: None,
            body: None,
            body_limit: usize::MAX,
            question: None,
            choices,
            multi: false,
            initial: 0,
            hotkeys: Vec::new(),
            hints: Vec::new(),
            color,
            type_to_edit: true,
            note_on_tab: false,
            opened_by_key: false,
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
        // A dialog needs the user: leave the agent panel's viewer first.
        crate::panel::close_viewer_and_wait();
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

    /// The next key, for a dialog that draws its own screen (the Terminal
    /// handover): `Ok(None)` after `timeout`, `Err(())` when input closed.
    pub(crate) fn read_key(&mut self, timeout: Duration) -> Result<Option<crate::input::Key>, ()> {
        self.reader.read(timeout)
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
        // Keys that arrive right as the dialog appears were typed for
        // something else (steering, the composer): never let them answer.
        let opened = std::time::Instant::now();
        let guard = if dictate::dialog_waited() { AFTER_SPEECH_GUARD } else { TYPE_AHEAD_GUARD };
        let mut last_typed: Option<std::time::Instant> = None;
        loop {
            let (width, height) = screen_size();
            let frame = render(spec, &state, width, height);
            state.scroll = state.scroll.min(frame.max_scroll);
            state.page = frame.page;
            self.painter.draw(&frame.lines, width, spec.color);
            let tick = if state.voice.is_some() { dictate::FRAME } else { Duration::from_millis(100) };
            let read = self.reader.read(tick);
            let key = match read {
                Ok(Some(key)) => key,
                // Re-check the size; redraw only when something changed.
                Ok(None) => match state.voice_tick(spec) {
                    Some(outcome) => {
                        self.painter.erase();
                        return outcome;
                    }
                    None => continue,
                },
                Err(()) => {
                    self.painter.erase();
                    return SelectOutcome::Cancelled;
                }
            };
            // Speech only ever fills in text: while someone speaks no key
            // answers, and what they say never does.
            if state.voice.is_some() || key == Key::Ctrl(dictate::TALK) {
                if let Some(outcome) = state.voice_key(spec, &key).or_else(|| state.voice_tick(spec)) {
                    self.painter.erase();
                    return outcome;
                }
                continue;
            }
            // Ctrl+Z stops Meccha until `fg`; the dialog is drawn again
            // below whatever the shell printed meanwhile.
            if key == Key::Ctrl('z') {
                self.painter.erase();
                if crate::input::suspend() {
                    self.painter.write("\x1b[?25l");
                }
                continue;
            }
            let typing = last_typed.is_some_and(|at| at.elapsed() < TYPING_PAUSE);
            if spec.guards(opened.elapsed(), guard) && (is_type_ahead(&key) || (typing && crate::input::is_draft_edit(&key))) {
                if !spec.type_to_edit && to_draft(&key) {
                    last_typed = Some(std::time::Instant::now());
                }
                continue;
            }
            // Approval dialogs open on their own while the user may be
            // typing a message (see `route_key`).
            if !spec.type_to_edit && !state.editing(spec) {
                match route_key(&key, typing, &spec.hotkeys) {
                    Route::Draft => {
                        to_draft(&key);
                        last_typed = Some(std::time::Instant::now());
                        continue;
                    }
                    Route::Note => {
                        // A dialog without a note row leaves the text to
                        // the composer, as before.
                        if !state.type_into_note(spec, &key) {
                            to_draft(&key);
                        }
                        continue;
                    }
                    Route::Dialog => {}
                }
            }
            if let Some(outcome) = state.handle(spec, key) {
                self.painter.erase();
                if outcome == SelectOutcome::Interrupted {
                    self.reader.interrupt_turn();
                }
                return outcome;
            }
        }
    }

    /// Ask the running turn to stop (the caller decided an answer means
    /// "stop and let me say what to do instead").
    pub fn interrupt_turn(&self) {
        self.reader.interrupt_turn();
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

/// Terminal size (columns, rows) read fresh from the terminal (not cached:
/// a resize must be seen before the next redraw or erase).
fn screen_size() -> (usize, usize) {
    let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
    let (cols, rows) = if unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut ws) } == 0 && ws.ws_col > 0 {
        (ws.ws_col as usize, ws.ws_row as usize)
    } else {
        (theme::terminal_width(), 24)
    };
    (cols.max(20), rows.max(8))
}

// ── Painter ─────────────────────────────────────────────────────────────────

/// Draws a block of lines in place and remembers exactly what it drew so it
/// can be redrawn or erased. Lines never exceed the width they were drawn
/// for; when the terminal is resized afterwards, reflowing terminals re-wrap
/// each drawn row, so the rows to rewind are recomputed at the new width.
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

/// Move from the row below a block of `rows` rows to the block's first row.
fn up(rows: usize) -> String {
    if rows == 0 {
        "\r".to_string()
    } else {
        format!("\r\x1b[{rows}A")
    }
}

/// Blank `rows` rows starting at the cursor's row and return to it. Rows are
/// cleared one by one instead of with "erase below": at the top-left corner
/// tmux turns "erase below" into "push the screen into scrollback", which
/// would leave the whole dialog in the history.
fn clear_rows(rows: usize) -> String {
    let mut out = String::from("\r\x1b[2K");
    for _ in 1..rows {
        out.push_str("\x1b[1B\x1b[2K");
    }
    if rows > 1 {
        out.push_str(&format!("\x1b[{}A", rows - 1));
    }
    out
}

impl Painter {
    fn write(&self, text: &str) {
        let mut out = std::io::stdout().lock();
        let _ = out.write_all(text.as_bytes());
        let _ = out.flush();
    }

    fn draw(&mut self, lines: &[String], width: usize, color: bool) {
        if lines == self.last.as_slice() && width == self.last_width {
            return;
        }
        let old_rows = rows_for(&self.drawn, width);
        // Synchronized update: terminals that support it swap the frame
        // atomically; the rest overwrite line by line without clearing first.
        let mut out = String::from("\x1b[?2026h");
        out.push_str(&up(old_rows));
        if width != self.last_width && old_rows > 0 {
            // The old frame re-wrapped: blank all of it before drawing, since
            // its fragments do not line up with the new rows.
            out.push_str(&clear_rows(old_rows));
        }
        for line in lines {
            out.push_str("\x1b[2K");
            out.push_str(&theme::paint_canvas(line, color));
            out.push_str("\r\n");
        }
        // Below the last line (never the top-left corner): safe to clear.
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
        let rows = rows_for(&self.drawn, width);
        let out = format!("\x1b[?2026h{}{}\x1b[?2026l", up(rows), clear_rows(rows));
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
    /// The body is shown in full, scrolled to `scroll` (Ctrl+O).
    expanded: bool,
    scroll: usize,
    /// Body rows visible in the expanded view, from the last render.
    page: usize,
    /// Plain rows whose note `tab` opened.
    notes: Vec<bool>,
    /// The dictation into the focused row's text, while one runs.
    voice: Option<Dictation>,
}

impl State {
    fn new(spec: &SelectSpec) -> Self {
        let n = spec.choices.len();
        Self {
            focus: spec.initial.min(n.saturating_sub(1)),
            checked: vec![false; n],
            editors: (0..n).map(|_| LineEditor::default()).collect(),
            expanded: false,
            scroll: 0,
            page: 1,
            notes: vec![false; n],
            voice: None,
        }
    }

    /// Whether the focused row takes text that may be spoken (never a
    /// masked one).
    fn speakable(&self, spec: &SelectSpec) -> bool {
        self.editing(spec) && !spec.choices[self.focus].input.as_ref().is_some_and(|input| input.secret)
    }

    /// A key while someone speaks, or the one that starts it: in the
    /// focused text, else in the row for it.
    fn voice_key(&mut self, spec: &SelectSpec, key: &Key) -> Option<SelectOutcome> {
        if self.voice.is_none() {
            if !dictate::settings().on || spec.choices.is_empty() {
                return None;
            }
            if !self.editing(spec) {
                match spec.choices.iter().position(|c| c.input.as_ref().is_some_and(|input| !input.secret)) {
                    Some(index) => self.focus = index,
                    None if spec.note_on_tab => self.notes[self.focus] = true,
                    None => return None,
                }
            }
            if !self.speakable(spec) {
                return None;
            }
            if dictate::may_start(std::time::Instant::now()) {
                dictate::begin(&mut self.voice, &self.editors[self.focus], true);
            }
            return None;
        }
        match dictate::feed(&mut self.voice, key, &mut self.editors[self.focus]) {
            Fed::Ended(ended) => self.voice_ended(spec, ended),
            Fed::Used | Fed::Pass => None,
        }
    }

    fn voice_tick(&mut self, spec: &SelectSpec) -> Option<SelectOutcome> {
        self.voice.as_ref()?;
        let ended = dictate::tick(&mut self.voice, &mut self.editors[self.focus])?;
        self.voice_ended(spec, ended)
    }

    /// The words are in the text: now the keys that waited for them.
    fn voice_ended(&mut self, spec: &SelectSpec, ended: dictate::Ended) -> Option<SelectOutcome> {
        let row = self.focus;
        if spec.multi {
            self.checked[row] = !self.editors[row].text.trim().is_empty();
        }
        let before = self.editors[row].text.clone();
        for key in ended.keys {
            if let Some(outcome) = self.handle(spec, key) {
                return Some(outcome);
            }
        }
        dictate::note_follows(&before, &self.editors[row].text);
        None
    }

    /// Focus the note row (the first editable one) and type `key` into it.
    /// False when the dialog has no note row.
    fn type_into_note(&mut self, spec: &SelectSpec, key: &Key) -> bool {
        let Some(index) = spec.choices.iter().position(|c| c.input.is_some()) else { return false };
        self.focus = index;
        let _ = self.editors[index].apply(key);
        if spec.multi {
            self.checked[index] = !self.editors[index].text.trim().is_empty();
        }
        true
    }

    fn editing(&self, spec: &SelectSpec) -> bool {
        spec.choices.get(self.focus).map(|c| c.input.is_some()).unwrap_or(false) || self.notes.get(self.focus).copied().unwrap_or(false)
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
        if key == Key::Ctrl('o') && spec.body.is_some() {
            self.expanded = !self.expanded;
            self.scroll = 0;
            return None;
        }
        if self.expanded {
            // The expanded body owns the vertical keys; Esc collapses it.
            let page = self.page.max(1);
            match key {
                Key::Esc => {
                    self.expanded = false;
                    return None;
                }
                Key::Up => self.scroll = self.scroll.saturating_sub(1),
                Key::Down => self.scroll += 1,
                Key::PageUp => self.scroll = self.scroll.saturating_sub(page),
                Key::PageDown => self.scroll += page,
                Key::Char('k') if !editing => self.scroll = self.scroll.saturating_sub(1),
                Key::Char('j') if !editing => self.scroll += 1,
                Key::Home if !editing => self.scroll = 0,
                Key::End if !editing => self.scroll = usize::MAX / 2,
                _ => return self.handle_list(spec, key, editing),
            }
            return None;
        }
        self.handle_list(spec, key, editing)
    }

    fn handle_list(&mut self, spec: &SelectSpec, key: Key, editing: bool) -> Option<SelectOutcome> {
        let n = spec.choices.len();
        match key {
            Key::Ctrl('c') => return Some(SelectOutcome::Interrupted),
            Key::Esc if !(self.notes.get(self.focus).copied().unwrap_or(false) && self.editors[self.focus].text.is_empty()) => {
                return Some(SelectOutcome::Cancelled)
            }
            Key::Ctrl('d') if !editing || self.editors[self.focus].text.is_empty() => {
                return Some(SelectOutcome::Cancelled)
            }
            // Tab on a plain row opens a note under it.
            Key::Tab if spec.note_on_tab && !spec.multi && spec.choices[self.focus].input.is_none() && !self.notes[self.focus] => {
                self.notes[self.focus] = true;
            }
            // Esc or an emptied note closes it again.
            Key::Esc if self.notes.get(self.focus).copied().unwrap_or(false) && self.editors[self.focus].text.is_empty() => {
                self.notes[self.focus] = false;
            }
            Key::Backspace if self.notes.get(self.focus).copied().unwrap_or(false) && self.editors[self.focus].text.is_empty() => {
                self.notes[self.focus] = false;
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
                let hotkey = spec.hotkeys.iter().find(|(k, _)| *k == lower).map(|&(_, i)| i).filter(|&i| i < n);
                if let Some(index) = hotkey.filter(|&i| spec.choices[i].input.is_none()) {
                    self.focus = index;
                    return Some(self.confirm(spec, index));
                }
                // Typing jumps to the editable row (the hotkey's, or the
                // first) and the key becomes the first character of the text.
                let fallback = || spec.choices.iter().position(|c| c.input.is_some()).filter(|_| spec.type_to_edit);
                let target = hotkey.or_else(fallback);
                if let Some(index) = target.filter(|_| !ch.is_control() && !ch.is_ascii_digit() && ch != ' ') {
                    self.focus = index;
                    let _ = self.editors[index].apply(&Key::Char(ch));
                    if spec.multi {
                        self.checked[index] = true;
                    }
                }
            }
            Key::Paste(text) => {
                if let Some(index) = spec.choices.iter().position(|c| c.input.is_some()).filter(|_| spec.type_to_edit) {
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

/// Width of the frame for a terminal `width` columns wide: the composer's
/// width (one column short of the edge), so a dialog lines up with the
/// rules it replaces and the welcome box above it.
pub fn frame_width(width: usize) -> usize {
    width.saturating_sub(1).min(theme::MAX_CONTENT_WIDTH).max(20)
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
    let typed = !editor.text.is_empty();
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
    let label_rows = theme::wrap_plain(&choice.label, text_w);
    let single = label_rows.len() == 1;
    let mut in_code = false;
    for (i, part) in label_rows.iter().enumerate() {
        let mut styled = paint_label(part, label_color, focused, &mut in_code, color);
        if let Some(sample) = choice.sample.as_ref().filter(|_| i == 0 && single) {
            if theme::str_width(part) + 2 + theme::visible_width(sample) <= text_w {
                styled.push_str("  ");
                styled.push_str(sample);
            }
        }
        if i == 0 {
            lines.push(head(&styled));
        } else {
            lines.push(format!("{indent}{styled}"));
        }
    }
    if let Some(description) = &choice.description {
        for part in theme::wrap_plain(description, text_w) {
            lines.push(format!("{indent}{}", theme::paint_hex(theme::MUTED, &part, color)));
        }
    }
    if state.notes.get(index).copied().unwrap_or(false) && choice.input.is_none() {
        for piece in spoken_lines(state, index, NOTE_ON_TAB_PLACEHOLDER, text_w, color) {
            lines.push(format!("{indent}{piece}"));
        }
    }
    if let Some(input) = &choice.input {
        if focused || typed {
            let pieces = if input.secret {
                // One bullet per character; the cursor maps to its index.
                let index = editor.text[..editor.cursor.min(editor.text.len())].chars().count();
                let masked = "•".repeat(editor.text.chars().count());
                let cursor = masked.char_indices().nth(index).map(|(i, _)| i).unwrap_or(masked.len());
                input_lines(&masked, cursor, focused, &input.placeholder, text_w, color, &[])
            } else {
                spoken_lines(state, index, &input.placeholder, text_w, color)
            };
            for piece in pieces {
                lines.push(format!("{indent}{piece}"));
            }
        }
    }
    lines
}

/// The text of row `index`, with the live words when someone speaks into it.
fn spoken_lines(state: &State, index: usize, placeholder: &str, width: usize, color: bool) -> Vec<String> {
    let focused = index == state.focus;
    let editor = &state.editors[index];
    let voice = state.voice.as_ref().filter(|_| focused);
    let shown = voice.map(|v| v.shown(editor)).unwrap_or_else(|| Shown::of(editor));
    let placeholder = if voice.is_some_and(|v| v.open()) { "" } else { placeholder };
    let mut lines = input_lines(&shown.text, shown.cursor, focused, placeholder, width, color, &shown.marks);
    if let Some(voice) = voice {
        lines.resize(voice.steady_rows(lines.len(), width), String::new());
    }
    lines
}

/// Typed text with a block cursor, wrapped by characters to `width`.
/// When empty and focused, the placeholder is shown dim behind the cursor.
/// `marks` are the spoken words that are still changing or in doubt.
fn input_lines(
    text: &str,
    cursor: usize,
    focused: bool,
    placeholder: &str,
    width: usize,
    color: bool,
    marks: &[(std::ops::Range<usize>, Look)],
) -> Vec<String> {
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
    let mut cells: Vec<(usize, String, bool)> = Vec::new();
    for (i, ch) in text.char_indices() {
        let shown = if ch == '\n' || ch == '\t' { ' ' } else { ch };
        cells.push((i, shown.to_string(), focused && i == cursor));
    }
    if focused && cursor >= text.len() {
        cells.push((text.len(), " ".to_string(), true));
    }
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut used = 0usize;
    for (at, cell, is_cursor) in cells {
        let w = theme::str_width(&cell).max(1);
        if used + w > width && used > 0 {
            lines.push(std::mem::take(&mut current));
            used = 0;
        }
        if is_cursor {
            current.push_str(&cursor_style(&cell));
        } else {
            current.push_str(&words::paint(&cell, at, marks, color, &|cell| theme::paint_hex(theme::TEXT, cell, color)));
        }
        used += w;
    }
    if !current.is_empty() || lines.is_empty() {
        lines.push(current);
    }
    lines
}

/// A laid-out dialog.
struct Frame {
    lines: Vec<String>,
    /// Largest useful body scroll offset in the expanded view.
    max_scroll: usize,
    /// Body rows shown per page in the expanded view.
    page: usize,
}

/// Key hints that fit in `width`, dropping the least important (first) ones.
fn fit_hints(hints: &[(&str, &str)], width: usize, color: bool) -> String {
    for start in 0..hints.len() {
        let line = theme::key_hints(&hints[start..], color);
        if theme::visible_width(&line) <= width {
            return line;
        }
    }
    theme::truncate_visible(&theme::key_hints(&hints[hints.len().saturating_sub(1)..], color), width)
}

/// Build the full frame: optional border, body, question, choices, hints.
/// Every returned line fits in `width` columns and the total fits in
/// `height - 1` rows.
fn render(spec: &SelectSpec, state: &State, width: usize, height: usize) -> Frame {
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
    // Speaking, and what it left to say, take the place of the key hints.
    let note = dictate::note(&state.editors[state.focus].text).filter(|_| state.editing(spec));
    let hints: Vec<String> = if let Some(voice) = &state.voice {
        voice.rows(width, None, color)
    } else if let Some(note) = note {
        dictate::status::message_rows(&note.text, note.hex, width, color)
    } else if spec.hints.is_empty() {
        Vec::new()
    } else {
        // Expanded, the arrows scroll the body and Esc collapses it: the
        // footer says so instead of describing the choice list.
        let hints: Vec<(&str, &str)> = if state.expanded && spec.body.is_some() {
            let mut hints: Vec<(&str, &str)> = spec
                .hints
                .iter()
                .map(|&(key, desc)| match key {
                    "↑↓" => (key, "to scroll"),
                    "esc" => (key, "to collapse"),
                    _ => (key, desc),
                })
                .collect();
            if !hints.iter().any(|(k, _)| *k == "↑↓") {
                hints.insert(0, ("↑↓", "to scroll"));
            }
            if !hints.iter().any(|(k, _)| *k == "esc") {
                hints.push(("esc", "to collapse"));
            }
            hints
        } else {
            spec.hints.clone()
        };
        vec![format!("  {}", fit_hints(&hints, width.saturating_sub(2), color))]
    };

    // Height budget: frame (2 borders + top/bottom padding) + body + blank +
    // question + choices + hints.
    let chrome = if framed { 4 } else { 0 } + hints.len();
    let gap = usize::from(!body.is_empty() && (!question.is_empty() || !choice_blocks.is_empty()));
    let budget = height.saturating_sub(1).max(6);
    let choice_rows: usize = choice_blocks.iter().map(Vec::len).sum();
    let fixed = chrome + question.len() + gap;
    let room_for_body = budget.saturating_sub(fixed + choice_rows);
    let muted = |s: &str| format!("  {}", theme::paint_hex(theme::MUTED, s, color));
    let mut max_scroll = 0;
    let mut page = 1;
    if state.expanded && !body.is_empty() {
        // Scrollable window over the whole body, with a status line.
        let total = body.len();
        page = room_for_body.saturating_sub(1).max(1);
        max_scroll = total.saturating_sub(page);
        let start = state.scroll.min(max_scroll);
        let end = (start + page).min(total);
        body = body[start..end].to_vec();
        let status = if total > page {
            format!("{}–{} of {total} · ctrl+o to collapse", start + 1, end)
        } else {
            "ctrl+o to collapse".to_string()
        };
        body.push(muted(&status));
    } else {
        // Trim to the limit and the room, keeping the head and a marker.
        let limit = spec.body_limit.min(room_for_body);
        if body.len() > limit {
            let keep = limit.saturating_sub(1);
            let hidden = body.len() - keep;
            body.truncate(keep);
            if limit > 0 {
                body.push(muted(&format!("{} (ctrl+o to expand)", theme::more_lines(hidden))));
            }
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
    lines.extend(hints);
    Frame { lines, max_scroll, page }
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

    #[test]
    fn a_dialog_opened_by_a_key_takes_the_next_key() {
        let mut spec = SelectSpec::new(vec![], false);
        assert!(spec.guards(Duration::ZERO, TYPE_AHEAD_GUARD) && !spec.guards(TYPE_AHEAD_GUARD, TYPE_AHEAD_GUARD));
        spec.opened_by_key = true;
        assert!(!spec.guards(Duration::ZERO, TYPE_AHEAD_GUARD));
    }

    #[test]
    fn speech_fills_in_the_text_and_never_answers() {
        use crate::voice::script::Script;
        let mut s = spec(&["Yes", "Always"]);
        s.choices.push(Choice::new("No").editable("note"));
        s.type_to_edit = false;
        let mut st = State::new(&s);
        st.focus = 2;
        st.voice = Some(Dictation::scripted(Script::saying("yes approve it").at_speed(30.0)));
        while st.voice.as_ref().is_some_and(|v| v.words_so_far() != "yes approve it") {
            assert_eq!(st.voice_tick(&s), None);
            std::thread::sleep(Duration::from_millis(2));
        }
        let shown = render(&s, &st, 80, 30).lines.join("\n");
        assert!(shown.contains("yes approve it") && shown.contains("●") && shown.contains("ctrl+t to finish"), "{shown}");
        // Enter, a digit and an arrow while speaking answer nothing.
        for key in [Key::Enter, Key::Char('1'), Key::BackTab] {
            assert_eq!(st.voice_key(&s, &key), None, "{key:?}");
        }
        while st.voice.is_some() {
            assert_eq!(st.voice_tick(&s), None);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!((st.focus, st.text(2).as_str()), (2, "yes approve it 1"));
        assert_eq!(st.handle(&s, Key::Enter), Some(SelectOutcome::Chosen { index: 2, text: "yes approve it 1".into() }));
    }

    #[test]
    fn nobody_speaks_into_a_masked_row() {
        let mut s = spec(&["Yes"]);
        s.choices.push(Choice::new("Key").secret("sk-…"));
        let mut st = State::new(&s);
        st.focus = 1;
        assert!(st.editing(&s) && !st.speakable(&s));
        s.choices[1] = Choice::new("Key").editable("text");
        assert!(st.speakable(&s));
    }

    #[test]
    fn editing_keys_typed_mid_word_go_to_the_draft_not_the_dialog() {
        let hotkeys = [('y', 0)];
        // In the middle of typing (`/mi` then Ctrl+U), editing keys belong
        // to the draft, as letters, digits and Enter do.
        for key in [Key::Ctrl('u'), Key::Backspace, Key::Ctrl('w'), Key::Char('x'), Key::Char('2'), Key::Enter] {
            assert_eq!(route_key(&key, true, &hotkeys), Route::Draft, "{key:?}");
        }
        // Navigation and hotkeys are never taken from the dialog.
        for key in [Key::Down, Key::Up, Key::Esc, Key::Char('y')] {
            assert_eq!(route_key(&key, true, &hotkeys), Route::Dialog, "{key:?}");
        }
    }

    #[test]
    fn letters_typed_at_rest_go_to_the_note_row() {
        // Typing at a dialog that is already up is a deliberate answer: `n`
        // (or any letter) starts the note, as the design says; j/k move,
        // digits and Enter answer, editing keys mean nothing.
        let hotkeys: [(char, usize); 0] = [];
        assert_eq!(route_key(&Key::Char('n'), false, &hotkeys), Route::Note);
        assert_eq!(route_key(&Key::Paste("use pnpm".into()), false, &hotkeys), Route::Note);
        for key in [Key::Char('j'), Key::Char('k'), Key::Char('1'), Key::Enter, Key::Ctrl('u'), Key::Backspace] {
            assert_eq!(route_key(&key, false, &hotkeys), Route::Dialog, "{key:?}");
        }
        let mut s = spec(&["Yes", "Always"]);
        s.choices.push(Choice::new("No").editable("note"));
        s.type_to_edit = false;
        let mut st = State::new(&s);
        assert!(st.type_into_note(&s, &Key::Char('n')));
        for ch in "o, use pnpm".chars() {
            st.handle(&s, Key::Char(ch));
        }
        assert_eq!(st.focus, 2);
        assert_eq!(st.handle(&s, Key::Enter), Some(SelectOutcome::Chosen { index: 2, text: "no, use pnpm".into() }));
        // A dialog without a note row takes no text (it stays the composer's).
        let s = spec(&["Yes", "No"]);
        let mut st = State::new(&s);
        assert!(!st.type_into_note(&s, &Key::Char('n')));
        assert_eq!(st.focus, 0);
    }

    fn spec(labels: &[&str]) -> SelectSpec<'static> {
        SelectSpec::new(labels.iter().map(|l| Choice::new(*l)).collect(), false)
    }

    #[test]
    fn tab_attaches_a_note_to_a_plain_answer() {
        let mut s = spec(&["Yes", "Yes, always", "No"]);
        let mut st = State::new(&s);
        // Off by default: tab does nothing.
        st.handle(&s, Key::Tab);
        assert!(!st.notes[0]);
        s.note_on_tab = true;
        let mut st = State::new(&s);
        st.handle(&s, Key::Tab);
        assert!(st.notes[0] && st.editing(&s));
        for c in "use --release".chars() {
            st.handle(&s, Key::Char(c));
        }
        assert_eq!(st.handle(&s, Key::Enter), Some(SelectOutcome::Chosen { index: 0, text: "use --release".into() }));
        // An empty note closes on Esc instead of cancelling.
        let mut st = State::new(&s);
        st.handle(&s, Key::Tab);
        assert_eq!(st.handle(&s, Key::Esc), None);
        assert!(!st.notes[0]);
        assert_eq!(st.handle(&s, Key::Enter), Some(SelectOutcome::Chosen { index: 0, text: String::new() }));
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
        s.choices.push(Choice::new("Other").editable("Type something"));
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
    fn stray_typing_cannot_reach_the_note_when_type_to_edit_is_off() {
        let mut s = spec(&["Yes", "Always"]);
        s.choices.push(Choice::new("No").editable("note"));
        s.hotkeys = vec![('y', 0), ('n', 2)];
        s.type_to_edit = false;
        let mut st = State::new(&s);
        for ch in "/status".chars() {
            assert_eq!(st.handle(&s, Key::Char(ch)), None);
        }
        assert_eq!(st.focus, 0, "focus must stay on Yes");
        // `n` still jumps to the note and types itself.
        st.handle(&s, Key::Char('n'));
        assert_eq!(st.focus, 2);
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
            vec![Choice::new(long).describe(long), Choice::new("short"), Choice::new("other").editable("Type")],
            false,
        );
        s.title = Some("Bash command".into());
        s.title_right = Some("1/3".into());
        s.question = Some("Do you want to proceed?".into());
        s.body = Some(Box::new(|w| (0..40).map(|i| "x".repeat(w.min(5 + i))).collect()));
        s.hints = vec![("enter", "to select"), ("esc", "to cancel")];
        let st = State::new(&s);
        for (width, height) in [(40, 12), (60, 20), (110, 40), (200, 50)] {
            let lines = render(&s, &st, width, height).lines;
            assert!(lines.len() < height, "{width}x{height}: {} lines", lines.len());
            for line in &lines {
                assert!(theme::visible_width(line) <= width, "{width}: {line:?}");
            }
            // The frame is a rectangle as wide as the composer's rules.
            if width <= 120 {
                assert_eq!(theme::visible_width(&lines[0]), width - 1);
                assert_eq!(theme::visible_width(&lines[1]), width - 1);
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
        // An 80-column frame row after narrowing to 50 takes two rows.
        assert_eq!(rows_for(&[80; 11], 50), 22);
        assert_eq!(rows_for(&[50; 13], 110), 13);
    }

    #[test]
    fn erase_never_uses_erase_below() {
        // "\e[J" at the top-left corner makes tmux push the screen into
        // scrollback; erasing clears row by row instead.
        let seq = clear_rows(3);
        assert!(!seq.contains("\x1b[J"));
        assert_eq!(seq.matches("\x1b[2K").count(), 3);
        assert!(seq.ends_with("\x1b[2A"));
    }

    #[test]
    fn hotkey_to_editable_row_types_the_key() {
        let mut s = spec(&["Yes", "Always"]);
        s.choices.push(Choice::new("No").editable("note"));
        s.hotkeys = vec![('y', 0), ('n', 2)];
        let mut st = State::new(&s);
        for ch in "no files 日本語 🎉 please".chars() {
            assert_eq!(st.handle(&s, Key::Char(ch)), None);
        }
        assert_eq!(st.focus, 2);
        // `y` inside the note is text, not "Yes".
        st.handle(&s, Key::Char('y'));
        assert_eq!(
            st.handle(&s, Key::Enter),
            Some(SelectOutcome::Chosen { index: 2, text: "no files 日本語 🎉 pleasey".into() })
        );
        // Outside the note, `y` still chooses Yes.
        let mut st = State::new(&s);
        assert_eq!(st.handle(&s, Key::Char('y')), Some(SelectOutcome::Chosen { index: 0, text: String::new() }));
    }

    fn long_body_spec() -> SelectSpec<'static> {
        let mut s = spec(&["Yes", "No"]);
        s.title = Some("Create file".into());
        s.body = Some(Box::new(|_| (1..=52).map(|i| format!("line {i}")).collect()));
        s.body_limit = 16;
        s.hints = vec![("↑↓", "to navigate"), ("enter", "to select"), ("esc", "to cancel")];
        s
    }

    #[test]
    fn long_body_collapses_with_expand_hint() {
        let s = long_body_spec();
        let st = State::new(&s);
        let frame = render(&s, &st, 80, 40);
        let text = frame.lines.join("\n");
        assert!(text.contains("line 15"));
        assert!(!text.contains("line 16 "));
        assert!(text.contains("… +37 lines (ctrl+o to expand)"), "{text}");
    }

    #[test]
    fn ctrl_o_expands_and_arrows_scroll() {
        let s = long_body_spec();
        let mut st = State::new(&s);
        st.handle(&s, Key::Ctrl('o'));
        assert!(st.expanded);
        let frame = render(&s, &st, 80, 30);
        assert!(frame.lines.len() < 30);
        assert!(frame.max_scroll > 0);
        st.page = frame.page;
        st.handle(&s, Key::PageDown);
        st.handle(&s, Key::Down);
        assert_eq!(st.scroll, frame.page + 1);
        // Focus did not move, and Esc only collapses.
        assert_eq!(st.focus, 0);
        let footer = frame.lines.last().unwrap();
        assert!(footer.contains("to scroll") && footer.contains("to collapse"), "{footer}");
        assert_eq!(st.handle(&s, Key::Esc), None);
        assert!(!st.expanded);
        st.handle(&s, Key::Ctrl('o'));
        st.scroll = 1000;
        let frame = render(&s, &st, 80, 30);
        assert!(frame.lines.join("\n").contains("line 52"));
        // Enter still answers while expanded.
        assert_eq!(st.handle(&s, Key::Enter), Some(SelectOutcome::Chosen { index: 0, text: String::new() }));
    }

    #[test]
    fn narrow_hints_keep_the_way_out() {
        let hints = [("↑↓", "to navigate"), ("enter", "to select"), ("esc", "to cancel")];
        let fitted = fit_hints(&hints, 36, false);
        assert!(fitted.contains("esc to cancel"), "{fitted}");
        assert!(theme::visible_width(&fitted) <= 36);
        assert!(fit_hints(&hints, 80, false).contains("to navigate"));
    }
}
