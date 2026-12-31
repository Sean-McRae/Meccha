//! The prompt: one editor for every moment of a session. It waits between
//! turns, stays live while one runs, while a prompt is polished and while a
//! `!` command works, and keeps its draft, its undo steps and its queue
//! from one to the next.
//!
//! [`Composer`] is the state and what keys do to it. What needs more than
//! the prompt (sending, stopping, opening something) it leaves to its owner
//! as [`Asked`]: the REPL's loop between turns ([`read`]), the turn's
//! reader thread otherwise (`crate::input`). Both draw it through
//! [`Composer::field`], and `crate::bottom` puts it on screen.

pub(crate) mod editor;
pub(crate) mod history;
pub(crate) mod paste;
pub(crate) mod view;

use crate::bottom::Field as Bottom;
use crate::dictate::{self, words::Shown, Dictation, Fed};
use crate::input::{Key, KeyReader};
use crate::line::{self, Working};
use crate::interactive::complete::{self, Menu, MenuKind, MenuNav};
use crate::theme;
use editor::{composer_edit, LineEditor};
use history::History;
use meccha_stage::Line;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::io::IsTerminal as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

/// How long `press ctrl+c again to exit` and the like stay, and count.
pub(crate) const ARMED_FOR: Duration = Duration::from_millis(1500);
const REFUSED_FOR: Duration = Duration::from_millis(600);

/// What a key asks of whoever owns the prompt.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Asked {
    /// Send this draft (trimmed, its pastes still marks).
    Send(String),
    /// Send what was said in voice mode: words, never a command.
    Said(String),
    /// Stop the turn.
    Stop,
    /// Between turns: end what is watched along or recorded.
    StopWatching,
    /// Leave Meccha.
    Exit,
    ClearScreen,
    Transcript,
    /// The agents running in the background.
    Agents,
    /// Ctrl+Z.
    Suspend,
    /// The oldest thing that needs the person.
    Attention,
    /// The draft in `$EDITOR`.
    Edit,
    /// The person came back and things changed: say what.
    CatchUp,
}

/// Something the footer says for a moment.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Note {
    ExitAgain,
    ClearAgain,
    NothingNeedsYou,
    NoEditor,
}

impl Note {
    fn text(self) -> &'static str {
        match self {
            Note::ExitAgain => "Press ctrl+c again to exit",
            Note::ClearAgain => "Press esc again to clear",
            Note::NothingNeedsYou => "Nothing needs you",
            Note::NoEditor => "Set $EDITOR to edit the prompt there",
        }
    }
}

/// Going through earlier prompts with ↑ and ↓.
struct Browse {
    at: usize,
    /// The entry as it was put into the field: changed, it is a new draft.
    text: String,
    /// The draft to come back to.
    draft: (String, usize),
}

/// Ctrl+R.
#[derive(Default)]
struct Search {
    query: String,
    at: Option<usize>,
    draft: (String, usize),
}

/// What an empty prompt says and what stands beside its footer.
#[derive(Clone, Default)]
pub(crate) struct Around {
    pub placeholder: String,
    /// Where that does not fit.
    pub placeholder_short: Option<String>,
    /// `Context left until auto-compact: 12%`, and its colour.
    pub context_note: Option<(String, &'static str)>,
}

#[derive(Default)]
pub(crate) struct Composer {
    pub(crate) editor: LineEditor,
    pub(crate) nav: MenuNav,
    /// The dictation into the draft, while one runs.
    pub(crate) voice: Option<Dictation>,
    pub(crate) history: History,
    /// Messages for the model that wait for its next step.
    pub(crate) messages: VecDeque<String>,
    pub(crate) around: Around,
    /// A turn (or anything like one) is running.
    pub(crate) busy: bool,
    /// Something is watched along or recorded: Esc ends it, also between turns.
    pub(crate) watched: bool,
    /// What the turn's footer says instead of its own.
    pub(crate) hint: Option<String>,
    /// The keys go somewhere else for now (the agent panel).
    pub(crate) away: bool,
    pub(crate) color: bool,
    /// What is being done, said in the row over the line.
    work: Option<Working>,
    pub(crate) line: line::Line,
    /// Until when the line says that Enter was refused.
    refused: Option<Instant>,
    browse: Option<Browse>,
    search: Option<Search>,
    note: Option<(Note, Instant)>,
    shortcuts: bool,
    /// Ctrl+X was pressed: the next key completes it.
    prefix: bool,
    asked: VecDeque<Asked>,
    scroll: Cell<usize>,
    /// The menu for the draft and cursor it was made for.
    menu: RefCell<Option<MenuMade>>,
}

struct MenuMade {
    text: String,
    cursor: usize,
    files: u64,
    menu: Option<Menu>,
}

impl Composer {
    pub(crate) fn new() -> Self {
        Self { editor: LineEditor::multiline(), ..Self::default() }
    }

    /// Asks for something as a key would.
    pub(crate) fn asks_for(&mut self, what: Asked) {
        self.asked.push_back(what);
    }

    /// What the last keys asked for, oldest first.
    pub(crate) fn take_asked(&mut self) -> Vec<Asked> {
        self.asked.drain(..).collect()
    }

    // ── Menus ──

    fn made_menu(&self) -> Option<Menu> {
        let (text, cursor, files) = (self.editor.text.as_str(), self.editor.cursor, complete::files_seen());
        let mut kept = self.menu.borrow_mut();
        if !kept.as_ref().is_some_and(|m| m.text == text && m.cursor == cursor && m.files == files) {
            *kept = Some(MenuMade { text: text.to_string(), cursor, files, menu: complete::menu_at(text, cursor) });
        }
        kept.as_ref().and_then(|m| m.menu.clone())
    }

    /// The menu on screen: it has items, Esc did not close it, and the text
    /// is not one that came from the history as it is.
    pub(crate) fn open_menu(&self) -> Option<Menu> {
        if self.browse.is_some() || self.search.is_some() {
            return None;
        }
        self.nav.visible(self.made_menu())
    }

    fn no_files(&self) -> bool {
        self.browse.is_none() && self.made_menu().is_some_and(|m| m.kind == MenuKind::File && m.items.is_empty() && !self.nav.is_dismissed(&m))
    }

    fn complete(&mut self, menu: &Menu) {
        let (text, cursor) = complete::apply_completion(&self.editor.text, self.editor.cursor, menu, self.nav.selected(menu));
        self.editor.set(text);
        self.editor.cursor = cursor;
    }

    // ── Keys ──

    pub(crate) fn key(&mut self, key: &Key) {
        // The microphone is that of the talk while one is on.
        if self.voice.is_none() && crate::interactive::talk_ui::key(key) {
            return;
        }
        let fed = dictate::feed(&mut self.voice, key, &mut self.editor);
        self.fed(fed, Some(key));
    }

    /// Move the dictation on.
    pub(crate) fn tick(&mut self) {
        if let Some(ended) = dictate::tick(&mut self.voice, &mut self.editor) {
            self.fed(Fed::Ended(ended), None);
        }
    }

    fn fed(&mut self, fed: Fed, key: Option<&Key>) {
        match fed {
            Fed::Used => {}
            Fed::Pass => {
                if let Some(key) = key {
                    self.press(key);
                }
            }
            // The words are in the draft: now the keys that waited for them.
            Fed::Ended(ended) => {
                let before = self.editor.text.clone();
                for key in &ended.keys {
                    self.press(key);
                }
                dictate::note_follows(&before, &self.editor.text);
                if ended.send {
                    crate::voice_mode::spoke(&paste::expand(&self.editor.text));
                    self.press(&Key::Enter);
                }
            }
        }
    }

    fn press(&mut self, key: &Key) {
        if matches!(key, Key::Unknown | Key::Release(_) | Key::CursorPos { .. } | Key::Mouse { .. }) {
            return;
        }
        self.line.settle();
        self.refused = None;
        let armed = self.note.take().filter(|(_, until)| *until > Instant::now()).map(|(note, _)| note);
        if self.search.is_some() && self.search_key(key) {
            return;
        }
        if std::mem::take(&mut self.prefix) {
            match key {
                Key::Ctrl('e') => return self.asked.push_back(Asked::Edit),
                Key::Ctrl('u') => return self.apply(&Key::Ctrl('_')),
                _ => {}
            }
        }
        self.act(key, armed);
        if !self.editor.text.is_empty() {
            self.shortcuts = false;
        }
        if self.browse.as_ref().is_some_and(|b| b.text != self.editor.text) {
            self.browse = None;
        }
        let menu = self.made_menu();
        self.nav.follow(&self.editor.text, menu.as_ref());
    }

    fn apply(&mut self, key: &Key) {
        composer_edit(&mut self.editor, key, &std::env::current_dir().unwrap_or_default());
    }

    fn arm(&mut self, note: Note) {
        self.note = Some((note, Instant::now() + ARMED_FOR));
    }

    fn act(&mut self, key: &Key, armed: Option<Note>) {
        let empty = self.editor.text.is_empty();
        match key {
            Key::Enter => self.enter(),
            Key::AltEnter | Key::Ctrl('j') => self.editor.insert_text("\n"),
            Key::Esc => self.escape(armed),
            // A draft is cleared first; ctrl+y brings it back.
            Key::Ctrl('c') if !empty => {
                dictate::forget_cut();
                self.editor.clear();
            }
            Key::Ctrl('c') if self.busy => self.asked.push_back(Asked::Stop),
            Key::Ctrl('c') if armed == Some(Note::ExitAgain) => self.asked.push_back(Asked::Exit),
            Key::Ctrl('c') => {
                self.shortcuts = false;
                self.arm(Note::ExitAgain);
            }
            Key::Ctrl('d') if empty && !self.busy => self.asked.push_back(Asked::Exit),
            Key::BackTab => crate::input::cycle_turn_mode(),
            Key::Ctrl('l') => self.asked.push_back(Asked::ClearScreen),
            Key::Ctrl('o') => self.asked.push_back(Asked::Transcript),
            Key::Ctrl('z') => self.asked.push_back(Asked::Suspend),
            Key::Ctrl('g') => {
                if crate::attention::oldest().is_none() && crate::attention::waiting_decisions().is_empty() {
                    self.arm(Note::NothingNeedsYou);
                } else {
                    self.asked.push_back(Asked::Attention);
                }
            }
            Key::Ctrl('x') => self.prefix = true,
            Key::Ctrl('r') if self.history.len() > 0 => {
                self.shortcuts = false;
                self.search = Some(Search { draft: (self.editor.text.clone(), self.editor.cursor), ..Search::default() });
            }
            Key::Char('?') if empty => self.shortcuts = !self.shortcuts,
            Key::Tab => match self.open_menu() {
                Some(menu) => self.complete(&menu),
                // `/hepl` + Tab takes the suggestion.
                None => match complete::turn_unknown_command(&self.editor.text) {
                    Some(Some(guess)) => self.editor.set(format!("{guess} ")),
                    _ => drop(self.editor.next_doubt()),
                },
            },
            Key::Up | Key::Down | Key::Ctrl('p' | 'n') => self.vertical(matches!(key, Key::Up | Key::Ctrl('p'))),
            Key::Alt('<') if self.history.len() > 0 => self.recall(0),
            Key::Alt('>') => self.leave_history(),
            key => self.apply(key),
        }
    }

    /// Speak into the draft.
    pub(crate) fn talk(&mut self) {
        dictate::begin(&mut self.voice, &self.editor, false);
    }

    fn enter(&mut self) {
        let cursor = self.editor.cursor;
        // `\` and Enter: a new line, in terminals without another key for it.
        if self.editor.text[..cursor].ends_with('\\') {
            self.editor.text.replace_range(cursor - 1..cursor, "\n");
            return;
        }
        // An unknown `/command` stays (the footer says so) instead of
        // vanishing into an error.
        if complete::turn_unknown_command(&self.editor.text).is_some() {
            self.refused = Some(Instant::now() + REFUSED_FOR);
            return;
        }
        if let Some(menu) = self.open_menu() {
            let runs = (menu.kind != MenuKind::File).then(|| complete::menu_enter(&self.editor.text, &menu, self.nav.selected(&menu))).flatten();
            match runs {
                Some(text) => self.editor.set(text),
                None => return self.complete(&menu),
            }
        }
        let text = self.editor.text.trim().to_string();
        if text.is_empty() {
            // Nothing typed: what an interrupted turn left waiting goes now.
            if let Some(next) = (!self.busy).then(|| self.messages.pop_front()).flatten() {
                self.editor.take();
                self.line.glint = Some((Instant::now(), false));
                self.asked.push_back(Asked::Send(next));
            }
            return;
        }
        self.editor.take();
        self.browse = None;
        self.scroll.set(0);
        dictate::clear_note();
        self.history.add(&text);
        // Speaking is for now, not for after the turn.
        if crate::interactive::talk_ui::at_once(&text) {
            return;
        }
        if crate::interactive::voice_ui::starts_at_once(&text) {
            return self.talk();
        }
        self.line.glint = Some((Instant::now(), false));
        self.asked.push_back(Asked::Send(text));
    }

    fn escape(&mut self, armed: Option<Note>) {
        if let Some(menu) = self.open_menu() {
            return self.nav.dismiss(&menu);
        }
        if std::mem::take(&mut self.shortcuts) || armed == Some(Note::ExitAgain) {
            return;
        }
        if self.busy {
            return self.asked.push_back(Asked::Stop);
        }
        // The draft stays: it has nothing to do with this.
        if std::mem::take(&mut self.watched) {
            return self.asked.push_back(Asked::StopWatching);
        }
        if self.editor.text.is_empty() {
            return;
        }
        if armed == Some(Note::ClearAgain) {
            // The draft is one ↑ away.
            let text = self.editor.text.trim().to_string();
            self.history.add(&text);
            self.browse = None;
            return self.editor.clear();
        }
        self.arm(Note::ClearAgain);
    }

    // ── ↑ and ↓ ──

    /// In a menu, the selection; in the draft, a row; past its first or last
    /// row, the prompts before and after.
    fn vertical(&mut self, up: bool) {
        if let Some(menu) = self.open_menu() {
            return self.nav.step(&menu, up);
        }
        let empty = self.editor.text.is_empty();
        if self.browse.is_none() {
            let room = view::room(complete::composer_width());
            if let Some(at) = view::step(&self.editor.text, self.editor.cursor, room, up) {
                self.editor.cursor = at;
                return;
            }
            if empty && !up {
                if !self.busy && complete::agents_to_view() {
                    self.asked.push_back(Asked::Agents);
                }
                return;
            }
            // What waits is the newest thing typed.
            if empty && up {
                let queued = self.messages.pop_back().or_else(crate::input::take_last_command);
                if let Some(text) = queued {
                    return self.editor.set(text);
                }
            }
        }
        let at = self.browse.as_ref().map(|b| b.at);
        match (up, at) {
            (true, None) if self.history.len() > 0 => self.recall(self.history.len() - 1),
            (true, Some(at)) if at > 0 => self.recall(at - 1),
            (false, Some(at)) if at + 1 < self.history.len() => self.recall(at + 1),
            (false, Some(_)) => self.leave_history(),
            _ => {}
        }
    }

    fn recall(&mut self, at: usize) {
        let Some(text) = self.history.draft(at) else { return };
        let draft = self.browse.take().map_or_else(|| (self.editor.text.clone(), self.editor.cursor), |b| b.draft);
        self.editor.set(text.clone());
        self.browse = Some(Browse { at, text, draft });
    }

    fn leave_history(&mut self) {
        if let Some(browse) = self.browse.take() {
            self.editor.set(browse.draft.0);
            self.editor.cursor = browse.draft.1;
        }
    }

    // ── Ctrl+R ──

    /// A key while searching. False: the search is over, its find is in the
    /// draft, and the key goes on to what it always does.
    fn search_key(&mut self, key: &Key) -> bool {
        let Some(mut search) = self.search.take() else { return false };
        let newest = self.history.len();
        match key {
            Key::Char(c) => {
                search.query.push(*c);
                // The find stays while it still fits.
                search.at = self.history.find(&search.query, search.at.map_or(newest, |at| at + 1));
            }
            Key::Backspace | Key::Ctrl('h') => {
                search.query.pop();
                search.at = self.history.find(&search.query, newest);
            }
            Key::Ctrl('r') => search.at = self.history.find(&search.query, search.at.unwrap_or(newest)).or(search.at),
            Key::Ctrl('s') => search.at = search.at.and_then(|at| self.history.find_after(&search.query, at)).or(search.at),
            Key::Esc | Key::Ctrl('c' | 'g') => {
                self.editor.set(search.draft.0);
                self.editor.cursor = search.draft.1;
                return true;
            }
            _ => {
                let found = search.at.and_then(|at| self.history.draft(at));
                let moves = !matches!(key, Key::Enter | Key::Tab);
                match found {
                    Some(text) => self.editor.set(text),
                    None => {
                        self.editor.set(search.draft.0);
                        self.editor.cursor = search.draft.1;
                        // Nothing was found: Enter has nothing to run.
                        return !moves;
                    }
                }
                return *key == Key::Tab;
            }
        }
        self.search = Some(search);
        true
    }

    // ── Drawing ──

    /// The text as it stands on screen: with the words being spoken, or
    /// what a search has found.
    fn shown(&self) -> (Shown, Option<std::ops::Range<usize>>) {
        if let Some(voice) = &self.voice {
            return (voice.shown(&self.editor), None);
        }
        if let Some(search) = &self.search {
            let text = search.at.and_then(|at| self.history.text(at)).unwrap_or(if search.query.is_empty() { &search.draft.0 } else { "" });
            let found = history::place(text, &search.query);
            let cursor = found.as_ref().map_or(text.len(), |f| f.end);
            return (Shown { text: text.to_string(), cursor, marks: Vec::new() }, found);
        }
        (Shown::of(&self.editor), None)
    }

    /// What waits, one row each: `  1  check @app.py next    at the next step`.
    fn waiting(&self, commands: &[String], width: usize) -> Vec<String> {
        const MOST: usize = 4;
        let next = if self.busy { "at the next step" } else { "with your next message" };
        let messages = self.messages.iter().map(|text| (text, next));
        let all: Vec<(&String, &str)> = messages.chain(commands.iter().map(|text| (text, if crate::interactive::sets_up(text) { next } else { "after the turn" }))).collect();
        let shown = if all.len() > MOST { MOST - 1 } else { all.len() };
        let mut rows: Vec<String> = all[..shown]
            .iter()
            .enumerate()
            .map(|(index, (text, when))| {
                let text = paste::shown(text).split_whitespace().collect::<Vec<_>>().join(" ");
                let number = format!("  {}  ", index + 1);
                let room = width.saturating_sub(number.len() + when.len() + 4);
                let when = if room < 12 { "" } else { when };
                let room = if when.is_empty() { width.saturating_sub(number.len()) } else { room };
                let text = theme::paint_hex(theme::TEXT, &theme::truncate_visible(&text, room), self.color);
                format!("{}{text}    {}", theme::paint_hex(theme::WARNING, &number, self.color), theme::paint_hex(theme::MUTED, when, self.color))
            })
            .collect();
        if shown < all.len() {
            rows.push(theme::paint_hex(theme::MUTED, &format!("     … {} more", all.len() - shown), self.color));
        }
        rows
    }

    /// The prompt as rows, for a screen `width` columns wide and `height`
    /// rows high.
    pub(crate) fn field(&self, width: usize, height: usize) -> Bottom {
        let color = self.color;
        let commands = if self.busy { crate::input::queued_commands() } else { Vec::new() };
        let mut lines: Vec<Line> = Vec::new();
        let waiting = self.waiting(&commands, width);
        let work = self.work.as_ref().filter(|_| self.busy);
        if work.is_some() || !waiting.is_empty() {
            lines.push(Line::Still(String::new()));
        }
        lines.extend(waiting.into_iter().map(Line::Still));
        // The microphone is open: that is always to be seen.
        lines.extend(crate::interactive::talk_ui::row(width, color).map(Line::Still));
        let anchor = lines.len();
        // A voice rises from the line, in the row above it; at rest that row
        // stays free, so the line keeps its place.
        let bars = self.voice.as_ref().and_then(|voice| voice.bars(width, color));
        lines.extend(work.map(|work| work_row(work, width, color)));
        if work.is_none() || bars.is_some() {
            lines.push(Line::Still(bars.unwrap_or_default()));
        }

        let (shown, found) = self.shown();
        let listening = self.voice.as_ref().is_some_and(|v| v.open());
        let hex = view::tint(&shown.text).unwrap_or(theme::SUBTLE);
        lines.push(self.living_line(width, hex));

        // The part of the screen a draft may take, and what stands below it.
        let most = (height * 2 / 5).max(3).min(height.saturating_sub(5).max(1));
        let placeholder = match &self.around.placeholder_short {
            _ if listening || self.search.is_some() || self.shortcuts => "",
            _ if self.busy => "Message Meccha while it works",
            Some(short) if theme::str_width(&self.around.placeholder) > view::room(width) => short,
            _ => &self.around.placeholder,
        };
        let mut field = view::Field { shown: &shown, placeholder, found, width, most, least: 1, scroll: self.scroll.get(), listening, color };
        let mut laid = field.lay();
        if let Some(voice) = &self.voice {
            // Words that are revised may take a row less for a moment.
            field.least = voice.steady_rows(laid.rows.len(), width);
            laid = field.lay();
        }
        self.scroll.set(laid.scroll);
        let mut caret = (lines.len() + laid.caret.0, laid.caret.1);
        let text_rows = laid.rows.len();
        lines.extend(laid.rows.into_iter().map(Line::Still));
        lines.push(Line::Still(view::rule(width, hex, laid.part.as_deref().map(|part| (part, theme::MUTED)), color)));

        let menu_rows = height.saturating_sub(text_rows + 6).clamp(1, complete::menu_rows(&self.editor.text));
        let below = self.below(width, menu_rows);
        if let Some(col) = below.caret {
            caret = (lines.len(), col);
        }
        lines.extend(below.lines);
        Bottom { lines, caret: (!self.away).then_some(caret), anchor }
    }

    /// The line above the draft, with the mode written into it.
    fn living_line(&self, width: usize, hex: &'static str) -> Line {
        let state = self.voice.as_ref().map_or(self.line.state, |voice| voice.line());
        let line = line::Line { state, ..self.line };
        let (color, refused) = (self.color, self.refused);
        let mode = crate::input::turn_mode();
        Line::moving(move |now| {
            let refused = refused.filter(|until| now < *until);
            let label = match refused {
                Some(_) => Some(("no such command", theme::WARNING)),
                None => mode.as_ref().map(|(text, hex)| (text.as_str(), *hex)),
            };
            let (row, next) = line.draw(width, hex, label, color, now);
            (row, next.into_iter().chain(refused).min())
        })
    }

    /// The rows under the prompt: what the keys do now.
    fn below(&self, width: usize, menu_rows: usize) -> Below {
        let color = self.color;
        let text = self.editor.text.as_str();
        let muted = |text: &str| theme::paint_hex(theme::MUTED, text, color);
        let rows = |rows: Vec<String>| Below { lines: rows.into_iter().map(|r| Line::Still(theme::truncate_visible(&r, width))).collect(), caret: None };
        if let Some(voice) = &self.voice {
            return rows(voice.rows(width, false, color));
        }
        if let Some(hint) = self.hint.as_ref().filter(|_| self.away) {
            return rows(vec![format!("  {}", muted(hint))]);
        }
        if let Some(search) = &self.search {
            return self.search_row(search, width);
        }
        if let Some(menu) = self.open_menu() {
            return rows(complete::render_menu(&menu, self.nav.selected(&menu), width, menu_rows, color));
        }
        if self.no_files() {
            return rows(vec![format!("  {}", muted("No matching files"))]);
        }
        if self.shortcuts {
            return rows(complete::shortcuts_panel(width, color));
        }
        let browsing = self.browse.is_some();
        let (usage, unknown) = if browsing { (None, None) } else { (complete::usage_row(text, width, color), complete::turn_unknown_command(text)) };
        if let Some(usage) = usage {
            return rows(vec![usage]);
        }
        if let Some(guess) = unknown {
            return rows(vec![complete::no_command_row(guess.as_deref(), width, color)]);
        }
        let after = dictate::status::after_rows(text, &self.editor.doubts, width, color);
        let mut plain = after.unwrap_or_else(|| vec![self.footer(width)]);
        // Said for a moment, then the row reads as before.
        let first = theme::truncate_visible(&plain.remove(0), width);
        let first = match self.note {
            Some((note, until)) => {
                let note = theme::truncate_visible(&format!("  {}", muted(note.text())), width);
                Line::moving(move |now| if now < until { (note.clone(), Some(until)) } else { (first.clone(), None) })
            }
            None => Line::Still(first),
        };
        let mut below = rows(plain);
        below.lines.insert(0, first);
        below
    }

    fn search_row(&self, search: &Search, width: usize) -> Below {
        let color = self.color;
        let failed = !search.query.is_empty() && search.at.is_none();
        let label = if failed { "  no matching prompt: " } else { "  search history: " };
        let query = theme::paint_bold(if failed { theme::ERROR } else { theme::TEXT }, &search.query, color);
        let mut row = format!("{}{query}", theme::paint_hex(theme::MUTED, label, color));
        let caret = theme::str_width(label) + theme::str_width(&search.query);
        let hints = theme::key_hints(&[("enter", "to run"), ("tab", "to edit"), ("ctrl+r", "for older"), ("esc", "to cancel")], color);
        if caret + 4 + theme::visible_width(&hints) <= width {
            row.push_str("    ");
            row.push_str(&hints);
        }
        Below { lines: vec![Line::Still(row)], caret: Some(caret) }
    }

    fn footer(&self, width: usize) -> String {
        let color = self.color;
        let text = self.editor.text.as_str();
        let muted = |text: &str| theme::paint_hex(theme::MUTED, text, color);
        let waiting = !self.messages.is_empty();
        let kind = |name: &str, hex: &str, now: &str| {
            let then = if self.busy { "enter to run it after the turn" } else { now };
            format!("{}{}", theme::paint_hex(hex, name, color), muted(&format!(" · {then}")))
        };
        let left = if text.starts_with('!') {
            kind("shell mode", theme::MODE_SHELL, "enter to run")
        } else if text.starts_with('#') {
            kind("memory mode", theme::MODE_MEMORY, "enter to remember")
        } else if !text.is_empty() {
            let hints = [("enter", "to send"), ("ctrl+j", "for a new line"), ("ctrl+c", "to clear")];
            theme::key_hints(if width < 60 { &hints[..1] } else { &hints }, color)
        } else if self.busy {
            match &self.hint {
                _ if waiting || crate::input::queued_command_count() > 0 => muted("↑ to edit queued"),
                Some(hint) => muted(hint),
                None => String::new(),
            }
        } else if waiting {
            muted("enter to send the first one now · ↑ to edit the last")
        } else {
            complete::idle_footer(color)
        };
        let right = self.around.context_note.as_ref().filter(|_| !self.busy).map(|(text, hex)| theme::paint_hex(hex, text, color));
        // The person sees it for as long as it lasts.
        let right = right.or_else(|| crate::tools::computer::watches().then(|| muted("watching the desktop"))).unwrap_or_default();
        // First of all their camera and what else is watched along.
        let signs: Vec<String> = [crate::tools::watch::sign(), crate::tools::record::sign()].into_iter().flatten().collect();
        let right = if signs.is_empty() { right } else { theme::paint_hex(theme::MODE_SHELL, &format!("{} · esc to stop", signs.join(" · ")), color) };
        complete::footer_layout(&format!("  {left}"), &right, width)
    }
}

fn work_row(work: &Working, width: usize, color: bool) -> Line {
    let work = work.clone();
    Line::moving(move |now| work.row(width, color, now))
}

struct Below {
    lines: Vec<Line>,
    /// Column of the cursor, when it belongs on the first of them.
    caret: Option<usize>,
}

// ── The session's prompt ────────────────────────────────────────────────────

static SESSION: OnceLock<Arc<Mutex<Composer>>> = OnceLock::new();
/// The prompt is part of the bottom of the screen now.
static ON_SCREEN: AtomicBool = AtomicBool::new(false);
/// Something stands in it.
static TYPED: AtomicBool = AtomicBool::new(false);
/// Keys are read by [`read`]: the prompt waits for the person.
static WAITING: AtomicBool = AtomicBool::new(false);

pub(crate) fn session() -> Arc<Mutex<Composer>> {
    SESSION.get_or_init(|| Arc::new(Mutex::new(Composer::new()))).clone()
}

pub(crate) fn lock(composer: &Mutex<Composer>) -> MutexGuard<'_, Composer> {
    composer.lock().unwrap_or_else(|p| p.into_inner())
}

/// Lay the prompt out for the screen as it is and draw what changed.
pub(crate) fn refresh(composer: &Composer) {
    if on_screen() {
        TYPED.store(!composer.editor.text.is_empty() || composer.voice.is_some() || composer.search.is_some(), Ordering::SeqCst);
        crate::bottom::set_field(Some(composer.field(complete::composer_width(), crate::bottom::terminal_height())));
        crate::bottom::draw();
    }
}

/// Put the session's prompt on screen, or take it off.
pub(crate) fn show(on: bool) {
    let on = on && !crate::bottom::plain();
    ON_SCREEN.store(on, Ordering::SeqCst);
    if on {
        redraw();
    } else {
        crate::bottom::set_field(None);
        crate::bottom::draw();
    }
}

/// Something around the prompt changed (its files, what needs the person,
/// the size of the window).
pub(crate) fn redraw() {
    if on_screen() {
        refresh(&lock(&session()));
    }
}

/// Something stands in the prompt.
pub(crate) fn typed() -> bool {
    TYPED.load(Ordering::SeqCst)
}

pub(crate) fn on_screen() -> bool {
    ON_SCREEN.load(Ordering::SeqCst)
}

/// The rows the prompt takes; `None` when it is not on screen.
pub(crate) fn rows() -> Option<usize> {
    on_screen().then(|| lock(&session()).field(complete::composer_width(), crate::bottom::terminal_height()).lines.len())
}

/// Where the turn stands, for the prompt under it: what its footer says
/// when it has nothing to say itself, and whether the keys go to the agent
/// panel. The caller draws.
pub(crate) fn turn(hint: Option<String>, away: bool) {
    if on_screen() {
        let composer = session();
        let mut composer = lock(&composer);
        composer.hint = hint;
        composer.away = away;
        crate::bottom::set_field(Some(composer.field(complete::composer_width(), crate::bottom::terminal_height())));
    }
}

/// What is being done now, for the row over the prompt and the line under
/// that. Without a prompt on screen they stand alone. The caller draws.
pub(crate) fn work(work: Working, state: line::State) {
    let width = complete::composer_width();
    let composer = session();
    let mut composer = lock(&composer);
    composer.line.become_(state);
    if on_screen() {
        composer.work = Some(work);
        crate::bottom::set_field(Some(composer.field(width, crate::bottom::terminal_height())));
    } else {
        let (line, color) = (composer.line, composer.color);
        let line = Line::moving(move |now| line.draw(width, theme::SUBTLE, None, color, now));
        let lines = vec![Line::Still(String::new()), work_row(&work, width, color), line];
        crate::bottom::set_field(Some(Bottom { lines, caret: None, anchor: 1 }));
    }
}

/// It ended by itself, well or not: the line says so once.
pub(crate) fn finished(good: bool) {
    let composer = session();
    let mut composer = lock(&composer);
    composer.work = None;
    composer.line.become_(line::State::Done { at: Instant::now(), good });
}

/// Nothing is being done any more.
pub(crate) fn rest() {
    let composer = session();
    let mut composer = lock(&composer);
    composer.busy = false;
    composer.work = None;
    composer.line.become_(line::State::Rest);
}

/// The model has taken in what was waiting: it runs back along the line.
pub(crate) fn delivered() {
    lock(&session()).line.glint = Some((Instant::now(), true));
    redraw();
}

/// Print a line above the prompt while it waits for the person. False when
/// it does not, or nobody would see it.
pub(crate) fn say(row: &str) -> bool {
    if crate::live::on() {
        crate::live::notice(row);
        return true;
    }
    if !WAITING.load(Ordering::SeqCst) || crate::bottom::dialog_active() {
        return false;
    }
    crate::bottom::write_stdout(&format!("\n{row}\n"));
    true
}

/// Wait for the person: keys go to the session's prompt until one asks for
/// something. `None`: the terminal is gone.
pub(crate) fn read() -> Option<Asked> {
    if crate::live::on() {
        // Something waits, or is to be said: the caller looks.
        return crate::live::waiting::wait().then_some(Asked::CatchUp);
    }
    let composer = session();
    if crate::bottom::plain() {
        return read_line(&composer);
    }
    let mut reader = KeyReader::open()?;
    {
        let mut composer = lock(&composer);
        composer.busy = false;
        composer.away = false;
        composer.hint = None;
    }
    crate::bottom::begin_live_region();
    crate::bottom::hold(true);
    show(true);
    crate::bottom::probe_widths();
    WAITING.store(true, Ordering::SeqCst);
    let asked = read_from(&composer, &mut reader);
    WAITING.store(false, Ordering::SeqCst);
    asked
}

/// Let someone still speaking finish before the screen goes to something
/// that would not show the open microphone.
pub(crate) fn finish_speaking() {
    let composer = session();
    if lock(&composer).voice.is_none() {
        return;
    }
    let Some(mut reader) = KeyReader::open() else {
        lock(&composer).voice = None;
        return;
    };
    show(true);
    while lock(&composer).voice.is_some() {
        let key = reader.read(dictate::FRAME);
        let mut composer = lock(&composer);
        match key {
            Ok(Some(key)) => composer.key(&key),
            Ok(None) => {}
            Err(()) => composer.voice = None,
        }
        composer.tick();
        refresh(&composer);
    }
}

/// The line just read is on the screen already.
static SHOWN: AtomicBool = AtomicBool::new(false);

/// Whether the line just read still has to be shown, asked once a line.
pub(crate) fn needs_echo() -> bool {
    !crate::live::on() && !SHOWN.swap(false, Ordering::SeqCst)
}

/// [`read`] where only lines can be read and nothing redrawn.
fn read_line(composer: &Mutex<Composer>) -> Option<Asked> {
    crate::bottom::write_stdout("\n> ");
    let mut line = String::new();
    if !matches!(std::io::stdin().read_line(&mut line), Ok(n) if n > 0) {
        return Some(Asked::Exit);
    }
    // The terminal shows what is typed into it by itself.
    let shown = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    SHOWN.store(shown, Ordering::SeqCst);
    let line = line.trim().to_string();
    lock(composer).history.add(&line);
    (!line.is_empty()).then_some(Asked::Send(line)).or(Some(Asked::Stop))
}

fn read_from(composer: &Mutex<Composer>, reader: &mut KeyReader) -> Option<Asked> {
    /// Without a dictation to follow, only keys matter.
    const FOREVER: Duration = Duration::from_secs(24 * 3600);
    loop {
        // Asked for while the last thing was being done.
        if let Some(asked) = lock(composer).asked.pop_front() {
            return Some(asked);
        }
        let dictates = lock(composer).voice.is_some();
        crate::presence::types(dictates || !lock(composer).editor.text.is_empty());
        // What is said in a talk comes without a key.
        let speaking = dictates || crate::voice_mode::on();
        let returns = crate::presence::returns();
        let key = reader.read(if speaking { dictate::FRAME } else { FOREVER }).ok()?;
        if crate::presence::returns() != returns && crate::catchup::due_now() {
            // Back with a key: one line above says what changed and the key
            // goes on. Back by focus alone: the whole account.
            match &key {
                Some(Key::Unknown) => return Some(Asked::CatchUp),
                Some(_) => {
                    if let Some((rows, away)) = crate::catchup::take_ready() {
                        let row = format!("  {}", crate::catchup::one_line(&rows, away));
                        say(&theme::paint_hex(theme::MUTED, &theme::truncate_visible(&row, complete::composer_width()), lock(composer).color));
                    }
                }
                None => {}
            }
        }
        let mut composer = lock(composer);
        if let Some(key) = &key {
            composer.watched = crate::tools::watch::sign().or_else(crate::tools::record::sign).is_some();
            composer.key(key);
        }
        composer.tick();
        refresh(&composer);
    }
}

// ── $EDITOR ─────────────────────────────────────────────────────────────────

/// `$VISUAL` or `$EDITOR`, with its arguments.
pub(crate) fn editor_program() -> Option<String> {
    ["VISUAL", "EDITOR"].iter().filter_map(|name| std::env::var(name).ok()).find(|value| !value.trim().is_empty())
}

/// Run the person's editor on `path` and wait for it.
pub(crate) fn run_editor(program: &str, path: &std::path::Path) -> std::io::Result<std::process::ExitStatus> {
    use meccha_sys::shell;
    let argv = shell::run_plain(&shell::with_file(program), Some(path));
    crate::input::QuietTypeahead::echoing(|| shell::command(&argv).status())
}

/// Ctrl+X Ctrl+E: the draft in the person's own editor, and back. Pastes
/// stand there as their labels.
pub(crate) fn edit_draft(composer: &Mutex<Composer>) {
    let Some(program) = editor_program() else {
        lock(composer).arm(Note::NoEditor);
        return;
    };
    let draft = lock(composer).editor.text.clone();
    let path = std::env::temp_dir().join(format!("meccha-prompt-{}.md", uuid::Uuid::new_v4().simple()));
    let edited = crate::input::with_screen(|| -> std::io::Result<String> {
        use std::io::Write as _;
        let mut file = meccha_sys::fs::private(std::fs::OpenOptions::new().write(true).create_new(true)).open(&path)?;
        file.write_all(paste::shown(&draft).as_bytes())?;
        drop(file);
        if !run_editor(&program, &path)?.success() {
            return Err(std::io::Error::other("the editor failed"));
        }
        std::fs::read_to_string(&path)
    });
    let _ = std::fs::remove_file(&path);
    // An editor left with an error (`:cq`) changes nothing.
    if let Ok(text) = edited {
        let text = crate::input::strip_terminal_sequences(&text.replace("\r\n", "\n"));
        let mut composer = lock(composer);
        composer.editor.set(paste::marks_back(text.trim_end_matches('\n'), &draft));
        composer.apply(&Key::End);
    }
}

#[cfg(test)]
mod tests;
