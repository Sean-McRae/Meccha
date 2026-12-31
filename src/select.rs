//! Arrow-key selection dialogs drawn inline at the bottom of the scrollback.
//!
//! A [`Dialog`] owns the keyboard and a block of screen lines. Each call to
//! [`Dialog::select`] draws a list (with a title it hangs from a colored
//! spine), redraws it in place on every key, and erases itself when answered,
//! so the caller can leave a single summary line with [`Dialog::print`].
//!
//! Keys: ↑/↓ (or k/j, Tab/Shift+Tab) move, Enter confirms, number keys jump
//! and confirm, Space toggles in multi-select, Esc cancels, Ctrl+C
//! interrupts, Ctrl+O expands a trimmed body into a scrollable view. Rows
//! marked editable accept inline text while focused. Rows with a letter of
//! their own (`y`, `a`, `n`) are answered by it when it is pressed alone
//! (see `Lone`).

use crate::input::{Key, KeyReader, LineEditor};
use crate::dictate::words::{self, Look, Shown};
use crate::dictate::{self, Dictation, Fed};
use crate::theme::{self, glyph};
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
    /// Leaves everything as it is, as closing the dialog does.
    pub closes: bool,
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

    pub fn closes(mut self) -> Self {
        self.closes = true;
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
    /// What the dialog is; `None` draws only the list, without a spine.
    pub title: Option<String>,
    /// Muted text after the title (e.g. `1 of 3`).
    pub title_right: Option<String>,
    /// It asks for permission: the spine is amber.
    pub asks: bool,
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
    /// focused; each row shows its letter in place of a number. In a dialog
    /// that asks for permission a letter answers only when it is pressed
    /// alone (see `Lone`). Elsewhere a shortcut to a plain row confirms it;
    /// one to an editable row focuses it and types the key.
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
    /// Checked while no key comes: `true` closes the dialog unanswered.
    pub give_up: Option<&'a dyn Fn() -> bool>,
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
    /// The letter of a row (`y`, `a`, `n`): see [`Lone`].
    Letter(usize),
    /// A deliberate note: focus the note row and type it there.
    Note,
    /// The dialog's own key (navigation, answers, Esc).
    Dialog,
}

/// Approval dialogs open on their own while the user may be typing a
/// message, so anything typed in the middle of typing (letters, digits,
/// Enter, pastes, and the line-editing keys: a Ctrl+U right after `/mi`
/// clears that line) goes to the composer draft and never answers. At rest
/// the keyboard is the dialog's: the letter of a row answers when it stays
/// alone, other letters except j/k jump to the note row and type there, as a
/// paste does, and digits and Enter answer.
fn route_key(key: &Key, typing: bool, hotkeys: &[(char, usize)]) -> Route {
    let letter = |ch: &char| hotkeys.iter().find(|(k, _)| *k == ch.to_ascii_lowercase()).map(|&(_, index)| index);
    match key {
        Key::Char(_) | Key::Enter | Key::Paste(_) if typing => Route::Draft,
        key if typing && crate::input::is_draft_edit(key) => Route::Draft,
        Key::Char(ch) if letter(ch).is_some() => Route::Letter(letter(ch).unwrap_or_default()),
        Key::Char(ch) if !ch.is_ascii_digit() && !matches!(ch, 'j' | 'k' | ' ') => Route::Note,
        Key::Paste(_) => Route::Note,
        _ => Route::Dialog,
    }
}

/// How long the letter of a row must stay alone before it answers.
const LONE_LETTER: Duration = Duration::from_millis(400);

/// The letter of a row was pressed in a dialog that asks for permission. The
/// row is in focus at once, so Enter confirms it, but the letter itself
/// answers only when nothing follows it: "yes, but use npm" and "and also"
/// begin with a letter too, and a word never answers. What follows as text
/// goes to the note, the first letter with it.
struct Lone {
    key: Key,
    /// The row that was in focus before.
    back: usize,
    /// When it answers. None: someone has a message half written, so the
    /// letter may be its next one and only Enter answers.
    at: Option<std::time::Instant>,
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
            asks: false,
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
            give_up: None,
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
    /// `SelectSpec::give_up` said nobody will answer.
    GaveUp,
}

static DIALOG_LOCK: Mutex<()> = Mutex::new(());

/// Exclusive, interactive dialog session. Dropping it erases anything still
/// drawn, shows the cursor, and releases deferred output.
pub struct Dialog {
    /// None where the choice goes to a program that draws it (`live`).
    reader: Option<KeyReader>,
    painter: Painter,
    color: bool,
    _lock: Option<MutexGuard<'static, ()>>,
}

/// Keep dialogs from opening while the terminal is lent to another program:
/// they wait for their turn, as they do for each other.
pub(crate) fn hold_dialogs() -> std::sync::MutexGuard<'static, ()> {
    DIALOG_LOCK.lock().unwrap_or_else(|poison| poison.into_inner())
}

impl Dialog {
    /// Open a dialog, or `None` when stdin/stdout are not interactive
    /// terminals (callers fall back to a plain numbered prompt).
    pub fn open(color: bool) -> Option<Self> {
        if crate::live::on() {
            return Some(Self { reader: None, painter: Painter::new(color), color, _lock: None });
        }
        if crate::bottom::plain() {
            return None;
        }
        let lock = hold_dialogs();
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
        let painter = Painter::new(color);
        painter.write("\r\x1b[K");
        Some(Self {
            reader: Some(reader),
            painter,
            color,
            _lock: Some(lock),
        })
    }

    /// The next key, for a dialog that draws its own screen (the Terminal
    /// handover): `Ok(None)` after `timeout`, `Err(())` when input closed.
    pub(crate) fn read_key(&mut self, timeout: Duration) -> Result<Option<crate::input::Key>, ()> {
        self.reader.as_mut().ok_or(())?.read(timeout)
    }

    /// Draw a frame of the dialog's own, laid out for the terminal's width
    /// and height now.
    pub(crate) fn draw(&mut self, frame: impl FnOnce(usize, usize) -> Vec<String>) {
        if self.reader.is_none() {
            // Its caller asked in another way.
            return;
        }
        let (width, height) = screen_size();
        self.painter.draw(frame(width, height));
    }

    /// Print permanent text (e.g. the one-line outcome) after erasing the
    /// current frame. Lines must end with `\n`.
    pub fn print(&mut self, text: &str) {
        if self.reader.is_none() {
            return crate::bottom::write_stdout(text);
        }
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
        let Some(reader) = self.reader.as_mut() else {
            return crate::live::prompter::pick(spec);
        };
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
            self.painter.draw(frame.lines);
            let wait = |at: std::time::Instant| at.saturating_duration_since(std::time::Instant::now()).max(Duration::from_millis(1));
            let tick = match &state.lone {
                _ if state.voice.is_some() => dictate::FRAME,
                Some(Lone { at: Some(at), .. }) => wait(*at).min(Duration::from_millis(100)),
                _ => Duration::from_millis(100),
            };
            let read = reader.read(tick);
            let key = match read {
                Ok(Some(key)) => key,
                Ok(None) if state.lone_settled(std::time::Instant::now()) => {
                    self.painter.erase();
                    return state.confirm(spec, state.focus);
                }
                // Re-check the size; redraw only when something changed.
                Ok(None) => match state.voice_tick(spec) {
                    Some(outcome) => {
                        self.painter.erase();
                        return outcome;
                    }
                    None if state.voice.is_none() && spec.give_up.is_some_and(|f| f()) => {
                        self.painter.erase();
                        // What they had begun to write is theirs to go on with.
                        for (editor, choice) in state.editors.iter().zip(&spec.choices) {
                            if choice.input.as_ref().is_none_or(|input| !input.secret) && !editor.text.trim().is_empty() {
                                crate::input::append_to_draft(editor.text.trim());
                            }
                        }
                        return SelectOutcome::GaveUp;
                    }
                    None => continue,
                },
                Err(()) => {
                    self.painter.erase();
                    return SelectOutcome::Cancelled;
                }
            };
            // A letter that something follows was the start of a word.
            if let Some(first) = state.after_letter(spec, &key) {
                if let Some(first) = first {
                    to_draft(&first);
                    to_draft(&key);
                    last_typed = Some(std::time::Instant::now());
                }
                continue;
            }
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
                crate::input::suspend();
                continue;
            }
            let typing = last_typed.is_some_and(|at| at.elapsed() < TYPING_PAUSE);
            // A letter held back was the start of a word after all.
            if let Some(first) = state.early_word(&key, std::time::Instant::now()) {
                to_draft(&first);
                to_draft(&key);
                last_typed = Some(std::time::Instant::now());
                continue;
            }
            if spec.guards(opened.elapsed(), guard) && (is_type_ahead(&key) || (typing && crate::input::is_draft_edit(&key))) {
                // The letter of a row with nothing begun in the prompt is an
                // answer given too soon, not a message: it is held, and
                // counts for nothing unless a word follows.
                let answer = !spec.type_to_edit && matches!(route_key(&key, typing, &spec.hotkeys), Route::Letter(_));
                if answer && crate::input::draft_is_empty() {
                    state.early = Some((key, std::time::Instant::now()));
                    continue;
                }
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
                    Route::Letter(index) => {
                        let at = crate::input::draft_is_empty().then(|| std::time::Instant::now() + LONE_LETTER);
                        state.letter(spec, index, key, at);
                        continue;
                    }
                    Route::Dialog => {}
                }
            }
            if let Some(outcome) = state.handle(spec, key) {
                self.painter.erase();
                if outcome == SelectOutcome::Interrupted {
                    reader.interrupt_turn();
                }
                return outcome;
            }
        }
    }

    /// Ask the running turn to stop (the caller decided an answer means
    /// "stop and let me say what to do instead").
    pub fn interrupt_turn(&self) {
        match &self.reader {
            Some(reader) => reader.interrupt_turn(),
            None => crate::live::interrupt(),
        }
    }
}

impl Drop for Dialog {
    fn drop(&mut self) {
        if self.reader.is_none() {
            return;
        }
        self.painter.erase();
        self.painter.write("\x1b[?25h");
        crate::input::set_dialog_active(false);
        crate::input::flush_deferred_output();
    }
}

/// Terminal size (columns, rows) read fresh from the terminal (not cached:
/// a resize must be seen before the next redraw or erase).
fn screen_size() -> (usize, usize) {
    let size = crate::bottom::size();
    (size.cols.max(20), size.rows.max(8))
}

// ── Painter ─────────────────────────────────────────────────────────────────

/// The dialog's own stage: it stands where the prompt was, and leaves
/// nothing behind.
struct Painter {
    stage: meccha_stage::Stage,
    color: bool,
    /// The terminal's size at the last drawing.
    size: Option<meccha_stage::Size>,
}

impl Painter {
    fn new(color: bool) -> Self {
        Self { stage: meccha_stage::Stage::default(), color, size: None }
    }

    fn write(&self, text: &str) {
        crate::bottom::write_stdout_raw(text);
    }

    fn draw(&mut self, rows: Vec<String>) {
        if crate::bottom::left() {
            return;
        }
        // Like the prompt, once when the window is still: each drawing on the
        // way leaves half a question behind. The size can be seen here before
        // the signal is.
        let size = crate::bottom::size();
        if self.size.replace(size).is_some_and(|drawn| drawn != size) {
            crate::bottom::resized();
        }
        if crate::bottom::unsettled() {
            return;
        }
        if self.color {
            self.stage.set_canvas(&theme::canvas());
        }
        self.stage.set(meccha_stage::Frame::of(rows));
        let bytes = self.stage.draw(std::time::Instant::now(), size);
        self.stage.send(&mut std::io::stdout().lock(), &bytes);
    }

    fn erase(&mut self) {
        if crate::bottom::left() {
            return;
        }
        let bytes = self.stage.clear(crate::bottom::size());
        self.stage.send(&mut std::io::stdout().lock(), &bytes);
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
    /// The letter of the focused row, pressed and not yet followed.
    lone: Option<Lone>,
    /// The letter of a row that came before the question could be read.
    early: Option<(Key, std::time::Instant)>,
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
            lone: None,
            early: None,
        }
    }

    /// The letter held back, when `key` makes it the start of a word.
    fn early_word(&mut self, key: &Key, now: std::time::Instant) -> Option<Key> {
        let (first, at) = self.early.take()?;
        (typed_text(key).is_some() && *key != first && now.duration_since(at) < LONE_LETTER).then_some(first)
    }

    /// The letter of row `index` was pressed: focus it, and wait whether
    /// the letter stays alone.
    fn letter(&mut self, spec: &SelectSpec, index: usize, key: Key, at: Option<std::time::Instant>) {
        if index < spec.choices.len() {
            self.lone = Some(Lone { key, back: self.focus, at });
            self.focus = index;
        }
    }

    /// Did the letter stay alone long enough to be the answer?
    fn lone_settled(&self, now: std::time::Instant) -> bool {
        self.lone.as_ref().and_then(|lone| lone.at).is_some_and(|at| now >= at)
    }

    /// A key after a row's letter. Text makes both the start of a note:
    /// `Some(None)`, or `Some(Some(letter))` in a dialog without a note,
    /// where they belong to the composer. Any other key is the dialog's, with
    /// the letter's row in focus: `None`. The same letter again is no word
    /// but the answer meant, also beside a message half written.
    fn after_letter(&mut self, spec: &SelectSpec, key: &Key) -> Option<Option<Key>> {
        if let Some(lone) = self.lone.as_mut().filter(|lone| lone.key == *key) {
            lone.at = Some(std::time::Instant::now() + LONE_LETTER);
            return Some(None);
        }
        let lone = self.lone.take()?;
        typed_text(key)?;
        self.focus = lone.back;
        if self.type_into_note(spec, &lone.key) {
            let _ = self.editors[self.focus].apply(key);
            Some(None)
        } else {
            Some(Some(lone.key))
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

/// The columns of a dialog on a terminal `width` columns wide: the prompt's,
/// so it lines up with the lines it replaces.
fn dialog_width(width: usize) -> usize {
    width.saturating_sub(1).min(theme::MAX_CONTENT_WIDTH).max(18)
}

/// Columns of the spine and the space after it.
const SPINE: usize = 2;

/// Width available to content behind the spine and its two-column indent.
pub fn body_width(width: usize) -> usize {
    dialog_width(width).saturating_sub(SPINE + 2).max(10)
}

/// One rendered choice: its lines and which of them belong to it.
fn render_choice(spec: &SelectSpec, state: &State, index: usize, width: usize) -> Vec<String> {
    let color = spec.color;
    let choice = &spec.choices[index];
    let focused = index == state.focus;
    let number_w = spec.choices.len().to_string().len();
    let letter = spec.hotkeys.iter().find(|(_, row)| *row == index).map(|(key, _)| key.to_string());
    let number = format!("{:<w$}", letter.unwrap_or_else(|| format!("{}.", index + 1)), w = number_w + 1);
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
pub(crate) fn input_lines(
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

/// Build the full frame: title, body, question, choices, hints.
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
    // Columns for rows that bring their own indent.
    let row_w = inner + 2;
    // Speaking, and what it left to say, take the place of the key hints.
    // (That the words are here is plain to see.)
    let note = dictate::note(&state.editors[state.focus].text).filter(|note| state.editing(spec) && !note.landed);
    let hints: Vec<String> = if let Some(voice) = &state.voice {
        voice.rows(row_w, true, color)
    } else if let Some(note) = note {
        dictate::status::message_rows(&note.text, note.hex, row_w, color)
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
        vec![format!("  {}", fit_hints(&hints, inner, color))]
    };

    // However long a question is, the choices stay on screen.
    let most = height.saturating_sub(9).max(1);
    if question.len() > most {
        question.truncate(most);
        if let Some(last) = question.last_mut() {
            *last = format!("  {}", theme::paint_bold(theme::TEXT, "…", color));
        }
    }

    // Height budget: title + blank + body + blank + question + choices +
    // blank + hints. Where that is too much, the blank rows go first.
    let budget = height.saturating_sub(1).max(6);
    let choice_rows: usize = choice_blocks.iter().map(Vec::len).sum();
    let body_rows = body.len().min(spec.body_limit);
    let mut gap = usize::from(!body.is_empty() && (!question.is_empty() || !choice_blocks.is_empty()));
    let blanks = if framed { 1 + usize::from(!hints.is_empty()) } else { 0 };
    let rows = usize::from(framed) + hints.len() + question.len();
    let tight = budget < 16 && rows + blanks + gap + body_rows + choice_rows > budget;
    if tight {
        gap = 0;
    }
    let fixed = rows + gap + if tight { 0 } else { blanks };
    // What the choices are about is never pushed out by them: it keeps a
    // third of the room, or opened all but the choice in focus.
    let room = budget.saturating_sub(fixed);
    let kept_for_body = if body.is_empty() {
        0
    } else if state.expanded {
        room.saturating_sub(choice_rows.min(choice_blocks.get(state.focus).map_or(0, Vec::len) + 2))
    } else {
        body_rows.min(room / 3)
    };
    // Window the choices around the focused row.
    let room_for_choices = room.saturating_sub(kept_for_body).max(1);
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
    let room_for_body = room.saturating_sub(options.len());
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
        // Trim to the limit and the room: the middle goes, because how a
        // thing ends matters as much as how it starts.
        let limit = spec.body_limit.min(room_for_body);
        if body.len() > limit {
            let keep = limit.saturating_sub(1);
            let hidden = body.len() - keep;
            let tail = body.split_off(body.len() - keep / 3);
            body.truncate(keep - keep / 3);
            if limit > 0 {
                body.push(muted(&format!("{} (ctrl+o to expand)", theme::more_lines(hidden))));
            }
            body.extend(tail);
        }
    }

    let mut content: Vec<String> = Vec::new();
    content.extend(body.iter().cloned());
    if gap == 1 && !body.is_empty() {
        content.push(String::new());
    }
    content.extend(question);
    content.extend(options);

    let mut lines = if framed {
        let tone = if spec.asks { theme::AMBER } else { theme::BRAND };
        hanging(tone, spec.title.as_deref().unwrap_or(""), spec.title_right.as_deref(), &content, &hints, !tight, width, color)
    } else {
        content.extend(hints);
        content.iter().map(|line| theme::truncate_visible(line, width)).collect()
    };
    lines.truncate(budget);
    Frame { lines, max_scroll, page }
}

/// A title, `content` and a row of keys, hanging from a spine and open on
/// the right. For a screen reader the spine is left out.
fn hanging(tone: &str, title: &str, right: Option<&str>, content: &[String], hints: &[String], airy: bool, width: usize, color: bool) -> Vec<String> {
    let room = dialog_width(width) - SPINE;
    let right = right.map(|right| theme::paint_hex(theme::MUTED, &format!(" · {right}"), color)).unwrap_or_default();
    let title = theme::truncate_visible(title, room.saturating_sub(theme::visible_width(&right)));
    let mut rows = vec![format!("{}{right}", theme::paint_bold(theme::TEXT, &title, color))];
    if airy {
        rows.push(String::new());
    }
    rows.extend(content.iter().cloned());
    if !hints.is_empty() {
        if airy {
            rows.push(String::new());
        }
        rows.extend(hints.iter().cloned());
    }
    let spine = theme::paint_hex(tone, "┃", color);
    rows.into_iter()
        .map(|row| match theme::truncate_visible(&row, room) {
            row if crate::motion::screen_reader() => row,
            row if row.is_empty() => spine.clone(),
            row => format!("{spine} {row}"),
        })
        .collect()
}

/// A frame for a dialog that lays out its own rows (at most [`body_width`]
/// wide) and reads its own keys: see [`Dialog::draw`].
pub(crate) fn framed(title: &str, rows: &[String], hints: &[(&str, &str)], width: usize, color: bool) -> Vec<String> {
    let content: Vec<String> = rows.iter().map(|row| format!("  {row}")).collect();
    let hints = format!("  {}", fit_hints(hints, body_width(width), color));
    hanging(theme::BRAND, title, None, &content, &[hints], true, width, color)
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
        assert!(shown.contains("yes approve it") && shown.contains("●") && shown.contains("enter to finish"), "{shown}");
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
        // Navigation is never taken from the dialog; a row's letter is, in
        // the middle of typing.
        for key in [Key::Down, Key::Up, Key::Esc] {
            assert_eq!(route_key(&key, true, &hotkeys), Route::Dialog, "{key:?}");
        }
        assert_eq!(route_key(&Key::Char('y'), true, &hotkeys), Route::Draft);
        assert_eq!(route_key(&Key::Char('Y'), false, &hotkeys), Route::Letter(0));
    }

    #[test]
    fn a_letter_answers_alone_and_a_word_never_does() {
        let mut s = spec(&["Yes", "Always"]);
        s.choices.push(Choice::new("No").editable("note"));
        s.type_to_edit = false;
        s.hotkeys = vec![('y', 0), ('a', 1), ('n', 2)];
        let start = std::time::Instant::now();
        let press = |ch: char, index: usize, at| {
            let mut st = State::new(&s);
            st.letter(&s, index, Key::Char(ch), at);
            st
        };
        // Alone, it answers after a moment; before that it only shows where.
        let st = press('a', 1, Some(start + LONE_LETTER));
        assert_eq!((st.focus, st.lone_settled(start), st.lone_settled(start + LONE_LETTER)), (1, false, true));
        // A word goes to the note, whole.
        let mut st = press('y', 0, Some(start + LONE_LETTER));
        assert_eq!(st.after_letter(&s, &Key::Char('e')), Some(None));
        assert!(!st.lone_settled(start + LONE_LETTER * 9));
        assert_eq!((st.focus, st.text(2).as_str()), (2, "ye"));
        // Enter confirms the row at once; an arrow moves on from it.
        let mut st = press('a', 1, Some(start + LONE_LETTER));
        assert_eq!(st.after_letter(&s, &Key::Enter), None);
        assert_eq!(st.handle(&s, Key::Enter), Some(SelectOutcome::Chosen { index: 1, text: String::new() }));
        // Over a half-written message only Enter answers.
        assert!(!press('y', 0, None).lone_settled(start + LONE_LETTER * 9));
        // Without a note row both keys go back to the composer.
        let mut plain = spec(&["Yes", "No"]);
        plain.type_to_edit = false;
        let mut st = State::new(&plain);
        st.letter(&plain, 1, Key::Char('n'), None);
        assert_eq!(st.after_letter(&plain, &Key::Char('o')), Some(Some(Key::Char('n'))));
        assert_eq!(st.focus, 0);
    }

    #[test]
    fn a_letter_pressed_too_soon_or_twice_is_never_a_note() {
        let now = std::time::Instant::now();
        let s = SelectSpec::new(vec![Choice::new("Yes"), Choice::new("No").editable("why")], false);
        let mut st = State::new(&s);
        st.early = Some((Key::Char('y'), now));
        assert_eq!(st.early_word(&Key::Char('y'), now), None, "pressed again");
        assert!(st.early.is_none());
        st.early = Some((Key::Char('y'), now));
        assert_eq!(st.early_word(&Key::Char('e'), now), Some(Key::Char('y')), "a word begins");
        st.early = Some((Key::Char('y'), now));
        assert_eq!(st.early_word(&Key::Char('e'), now + LONE_LETTER), None, "long past");
        // Beside a half-written message one letter only marks the row; the
        // same again answers, and "No" gets no note.
        st.letter(&s, 0, Key::Char('y'), None);
        assert!(!st.lone_settled(now + LONE_LETTER * 9));
        assert_eq!(st.after_letter(&s, &Key::Char('y')), Some(None));
        assert_eq!((st.focus, st.text(1)), (0, String::new()));
        assert!(st.lone_settled(std::time::Instant::now() + LONE_LETTER));
    }

    #[test]
    fn rows_show_their_letters_and_a_long_body_keeps_its_end() {
        let mut s = spec(&["Yes", "No"]);
        s.title = Some("Run a command".into());
        s.hotkeys = vec![('y', 0), ('n', 1)];
        s.body = Some(Box::new(|_| (0..40).map(|i| format!("line {i}")).collect()));
        s.body_limit = 16;
        let lines = render(&s, &State::new(&s), 80, 40).lines.join("\n");
        assert!(lines.contains("❯ y  Yes") && lines.contains("  n  No"), "{lines}");
        assert!(lines.contains("line 0") && lines.contains("line 39") && lines.contains("+25 lines"), "{lines}");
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
        for (width, height) in [(30, 10), (40, 12), (60, 20), (110, 40), (200, 50)] {
            let lines = render(&s, &st, width, height).lines;
            assert!(lines.len() < height, "{width}x{height}: {} lines", lines.len());
            for line in &lines {
                assert!(theme::visible_width(line) <= width, "{width}: {line:?}");
            }
            // It hangs from its spine, says what it is first and which keys
            // answer last, and the choice in focus is on screen.
            assert!(lines.iter().all(|line| line.starts_with('┃')), "{lines:#?}");
            assert!(lines[0].starts_with("┃ Bash command · 1/3"), "{lines:#?}");
            assert!(lines.last().unwrap().contains("to cancel"), "{lines:#?}");
            assert!(lines.iter().any(|line| line.contains("❯ 1. a very long")), "{lines:#?}");
            // So is what it asks about, however small the window.
            assert!(lines.iter().any(|line| line.contains("xxxxx")), "{lines:#?}");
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
        // The start and the end stay; the middle is what waits.
        assert!(text.contains("line 10\n") && text.contains("line 48\n") && text.contains("line 52\n"), "{text}");
        assert!(!text.contains("line 11\n") && !text.contains("line 47\n"), "{text}");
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
