//! A subagent's session, live, drawn as the main view draws a turn: the
//! transcript (the main view's renderer, see `render::screen`), the live
//! region (status line, running tools with a Bash command's tail, thinking
//! preview, queued messages), a composer that steers the agent, and the
//! agent panel. One header row names the agent and how to get back.
//!
//! Keys follow the main composer: Enter sends (the message reaches the agent
//! before its next model call), ↑ on an empty draft takes the newest queued
//! message back, ↓ goes to the agent panel, Ctrl+C clears a draft or, pressed
//! twice on an empty one, stops the agent. Esc goes back; nothing typed is
//! lost (drafts are kept per agent).

use crate::composer::view;
use crate::input::{Key, LineEditor};
use crate::panel::{self, Target};
use crate::render::screen::{AgentScreen, Ending};
use crate::theme::{self, glyph};
use crate::tools::SubagentRecord;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long a first Ctrl+C stays armed (as in the main composer).
const ARM: Duration = Duration::from_millis(1500);
/// Rows the wheel and ↑/↓ scroll the transcript by.
const WHEEL_ROWS: usize = 3;
/// A ↓ this soon after ↑/↓ scrolled is still scrolling (wheel turns arrive
/// as arrows), so overshooting the bottom does not enter the agent panel.
const SCROLL_BURST: Duration = Duration::from_millis(1000);

/// What the view asks of the viewer after a key.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Action {
    Stay,
    /// Back to where the view was opened from.
    Back,
    /// Close the viewer (back to the main view).
    Quit,
    /// Show another agent's session in this view.
    Open(String),
    /// Previous (-1) or next (+1) agent.
    Switch(isize),
    /// Every tool call in full (the detailed session document).
    Detail,
}

pub(super) struct LiveView {
    pub(super) id: String,
    screen: Arc<Mutex<AgentScreen>>,
    editor: LineEditor,
    /// Transcript rows scrolled up from the bottom (0 follows the agent).
    scroll: usize,
    /// Transcript rows shown in the last frame (the page size).
    page: usize,
    /// The agent panel has focus.
    focus: bool,
    selected: Option<Target>,
    /// Selectable panel targets in drawn order, and their screen rows.
    targets: Vec<Target>,
    target_rows: Vec<(usize, Target)>,
    armed: Option<Instant>,
    stop_requested: bool,
    /// Where dragged-in paths are made relative to.
    cwd: std::path::PathBuf,
    /// When ↑/↓ last scrolled the transcript.
    scrolled_at: Option<Instant>,
    /// How far the transcript can scroll up (from the last frame).
    max_scroll: usize,
    /// The dictation into the draft, while one runs.
    voice: Option<crate::dictate::Dictation>,
    /// `· Since you last looked (14m) · 23 tool calls · …`, under the header.
    since: Option<String>,
}

/// The "since you last looked" row for the next view of agent `id`.
static SINCE: std::sync::Mutex<Option<(String, String)>> = std::sync::Mutex::new(None);

/// Set by the panel before it opens an agent the user looked at before.
pub fn set_since_note(id: &str, note: Option<String>) {
    *SINCE.lock().unwrap_or_else(|p| p.into_inner()) = note.map(|n| (id.to_string(), n));
}

fn take_since_note(id: &str) -> Option<String> {
    let mut guard = SINCE.lock().unwrap_or_else(|p| p.into_inner());
    match guard.take() {
        Some((for_id, note)) if for_id == id => Some(note),
        _ => None,
    }
}

impl LiveView {
    pub(super) fn new(record: &SubagentRecord, color: bool, cwd: &std::path::Path) -> Self {
        let screen = crate::render::screen::for_record(record, color, cwd);
        let (text, cursor) = crate::agent_control::draft(&record.id);
        let mut editor = LineEditor::multiline();
        editor.set(text);
        editor.cursor = cursor.min(editor.text.len());
        Self {
            id: record.id.clone(),
            screen,
            editor,
            scroll: 0,
            page: 10,
            focus: false,
            selected: None,
            targets: Vec::new(),
            target_rows: Vec::new(),
            armed: None,
            stop_requested: false,
            cwd: cwd.to_path_buf(),
            scrolled_at: None,
            max_scroll: 0,
            voice: None,
            since: take_since_note(&record.id),
        }
    }

    /// Keep the draft for when this agent is viewed again.
    pub(super) fn save_draft(&mut self) {
        // Closed from outside while someone speaks: keep the words so far.
        if let Some(voice) = self.voice.take() {
            crate::dictate::words::insert(&mut self.editor, &voice.words_so_far());
        }
        crate::agent_control::set_draft(&self.id, &self.editor.text, self.editor.cursor);
    }

    /// Someone is speaking into the draft.
    pub(super) fn dictating(&self) -> bool {
        self.voice.is_some()
    }

    /// Move a running dictation on.
    pub(super) fn voice_tick(&mut self) -> Action {
        match crate::dictate::tick(&mut self.voice, &mut self.editor) {
            Some(ended) => self.voice_ended(ended),
            None => Action::Stay,
        }
    }

    fn voice_ended(&mut self, ended: crate::dictate::Ended) -> Action {
        let before = self.editor.text.clone();
        for key in ended.keys {
            let action = self.handle(key);
            if action != Action::Stay {
                return action;
            }
        }
        crate::dictate::note_follows(&before, &self.editor.text);
        if ended.send {
            return self.handle(Key::Enter);
        }
        Action::Stay
    }

    fn running(&self) -> bool {
        self.screen.lock().unwrap_or_else(|p| p.into_inner()).is_running()
    }

    fn armed(&self) -> bool {
        self.armed.map(|at| at.elapsed() < ARM).unwrap_or(false)
    }

    /// Mouse reporting is wanted only while the agent panel has focus (a
    /// click opens a row, the wheel moves the selection), as in the main
    /// view. The rest of the time the terminal keeps drag-to-select, and its
    /// wheel arrives as ↑/↓, which scroll the transcript.
    pub(super) fn wants_mouse(&self) -> bool {
        self.focus
    }

    /// True while the view needs redrawing on its own (spinner, live rows).
    pub(super) fn animating(&self) -> bool {
        self.running() || self.armed.is_some() || self.voice.is_some()
    }

    // ── Drawing ──

    pub(super) fn frame(&mut self, records: &[SubagentRecord], cols: usize, rows: usize, color: bool) -> Vec<String> {
        if self.armed.is_some() && !self.armed() {
            self.armed = None;
        }
        // The main view's layout width: one column short of the edge.
        let width = cols.saturating_sub(1).clamp(20, theme::MAX_CONTENT_WIDTH);
        let record = records.iter().find(|r| r.id == self.id);
        let screen = self.screen.clone();
        let mut screen = screen.lock().unwrap_or_else(|p| p.into_inner());
        let running = screen.is_running();
        let mut out = vec![self.header(record, &screen, cols, color)];
        if let Some(note) = self.since.as_ref().filter(|_| rows >= super::SPACED_ROWS) {
            out.push(theme::paint_hex(theme::MUTED, &theme::truncate_visible(note, width), color));
        }
        if rows >= super::SPACED_ROWS {
            out.push(String::new());
        }
        let avail = rows.saturating_sub(out.len());

        let live = screen.live(width, rows);
        let queued = crate::agent_control::queued(&self.id).len();
        let (agents, finished) = panel::agent_rows(records);
        let has_panel = !agents.is_empty();
        let hint = self.hint(running, queued, has_panel, screen.ending(), width);
        let resting = record.filter(|r| r.status != "running").map(|r| r.status.clone());
        let placeholder = match screen.ending() {
            None if resting.is_some() => "Message this agent to wake it",
            None => "Message this agent while it works",
            Some(Ending::Stopped) => "This agent was stopped",
            Some(Ending::Interrupted) => "This agent was interrupted",
            Some(Ending::Finished { .. }) => "This agent has finished",
        };
        let shown = match &self.voice {
            Some(voice) => voice.shown(&self.editor),
            None => crate::dictate::words::Shown::of(&self.editor),
        };
        let status = match &self.voice {
            Some(voice) => Some(voice.rows(width, false, color)),
            None => crate::dictate::status::after_rows(&self.editor.text, &self.editor.doubts, width, color).filter(|_| !self.focus),
        };
        let status = status.unwrap_or_else(|| vec![format!("  {}", theme::paint_hex(theme::MUTED, &hint, color))]);
        let listening = self.voice.as_ref().is_some_and(|v| v.open());
        let line = self.voice.as_ref().map_or_else(|| screen.line(), |v| v.line());
        let bars = self.voice.as_ref().and_then(|v| v.bars(width, color));
        let mut field = view::Field { shown: &shown, placeholder, found: None, width, most: (rows * 2 / 5).max(3), least: 1, scroll: 0, listening, color };
        if let Some(voice) = &self.voice {
            field.least = voice.steady_rows(field.lay().rows.len(), width);
        }
        let composer = view::boxed(field, line, bars, running && !self.focus, status);
        // The agent panel: up to two fifths of the screen, as in the main view.
        let room = avail.saturating_sub(composer.len() + 2);
        let mut panel_rows = Vec::new();
        let mut panel_targets = Vec::new();
        if has_panel && (room >= 3 || self.focus) {
            let budget = room.min((rows * 2 / 5).max(3)).max(2);
            let selected = if self.focus { self.selected.clone() } else { Some(Target::Agent(self.id.clone())) };
            let layout = panel::layout(&agents, finished, budget, width, selected.as_ref(), self.focus, color);
            self.targets = layout.all;
            panel_rows.push(String::new());
            panel_targets.push(None);
            panel_rows.extend(layout.rows);
            panel_targets.extend(layout.targets);
        } else {
            self.targets.clear();
        }
        // Live rows give way first, keeping their bottom (the status line).
        let fixed = composer.len() + panel_rows.len();
        let live_room = avail.saturating_sub(fixed + 1);
        let live: Vec<String> = live.iter().skip(live.len().saturating_sub(live_room)).cloned().collect();

        let transcript_h = avail.saturating_sub(live.len() + fixed);
        self.page = transcript_h.max(1);
        let transcript = screen.rows(width);
        let total = transcript.len();
        self.max_scroll = total.saturating_sub(transcript_h);
        self.scroll = self.scroll.min(self.max_scroll);
        let end = total - self.scroll;
        let start = end.saturating_sub(transcript_h);
        let mut shown: Vec<String> = transcript[start..end].to_vec();
        drop(screen);
        if self.scroll > 0 {
            if let Some(last) = shown.last_mut() {
                *last = theme::paint_hex(
                    theme::MUTED,
                    &format!("  ↓ {} more rows below · pgdn to scroll", self.scroll),
                    color,
                );
            }
        }
        out.extend(shown);
        out.extend(live);
        out.extend(composer);
        let panel_top = out.len();
        out.extend(panel_rows);
        self.target_rows = panel_targets
            .iter()
            .enumerate()
            .filter_map(|(i, t)| t.clone().map(|t| (panel_top + i, t)))
            .collect();
        if self.focus && self.targets.len() <= 1 {
            self.focus = false;
        }
        out.truncate(rows);
        while out.len() < rows {
            out.push(String::new());
        }
        out.into_iter().map(|row| theme::truncate_visible(&row, cols)).collect()
    }

    /// `● Audit ext/uri for memory bugs · Explore` and how to get back.
    fn header(&self, record: Option<&SubagentRecord>, screen: &AgentScreen, cols: usize, color: bool) -> String {
        let resting = record.filter(|r| r.status != "running" && screen.ending().is_none()).map(|r| r.status.clone());
        let (mark, hex) = match screen.ending() {
            None if resting.is_some() => (glyph::BULLET, theme::MUTED),
            None => (glyph::BULLET, theme::BRAND),
            Some(Ending::Finished { ok: true }) => (glyph::CHECK, theme::SUCCESS),
            Some(_) => (glyph::CROSS, theme::ERROR),
        };
        let (description, agent_type) = record
            .map(|r| (r.description.split_whitespace().collect::<Vec<_>>().join(" "), r.agent_type.clone()))
            .unwrap_or_default();
        let status = match screen.ending() {
            None => resting.map(|s| format!(" · {s}")).unwrap_or_default(),
            Some(Ending::Finished { ok: true }) => " · done".to_string(),
            Some(Ending::Finished { ok: false }) => " · failed".to_string(),
            Some(Ending::Stopped) => " · stopped".to_string(),
            Some(Ending::Interrupted) => " · interrupted".to_string(),
        };
        let elapsed = short_elapsed(screen.elapsed().as_secs());
        let facts = format!(" · {agent_type}{status} · {elapsed}");
        let right = theme::paint_hex(theme::MUTED, "esc to go back", color);
        let room = cols.saturating_sub(theme::visible_width(&right) + 4).max(8);
        let facts_w = theme::str_width(&facts);
        let (description, facts) = if theme::str_width(&description) + facts_w + 2 <= room {
            (description, facts)
        } else if facts_w + 12 <= room {
            (theme::truncate_visible(&description, room - facts_w - 2), facts)
        } else {
            (theme::truncate_visible(&description, room.saturating_sub(2)), String::new())
        };
        let left = format!(
            "{} {}{}",
            theme::paint_hex(hex, mark, color),
            theme::paint_bold(theme::TEXT, &description, color),
            theme::paint_hex(theme::MUTED, &facts, color)
        );
        // Flush with the transcript's bullets, `esc to go back` on the right.
        let span = cols.saturating_sub(1);
        let gap = span.saturating_sub(theme::visible_width(&left) + theme::visible_width(&right));
        if gap < 2 {
            return theme::truncate_visible(&left, span);
        }
        format!("{left}{}{right}", " ".repeat(gap))
    }

    /// The composer footer's left side, in the main composer's words.
    fn hint(&self, running: bool, queued: usize, has_panel: bool, ending: Option<&Ending>, width: usize) -> String {
        let parts: Vec<&str> = if self.focus {
            vec!["arrows select", "enter to view", "esc to go back"]
        } else if self.armed() {
            vec!["Press ctrl+c again to stop this agent"]
        } else if self.stop_requested && running {
            vec!["Stopping…"]
        } else if !self.editor.text.trim().is_empty() && running {
            vec!["enter to send", "ctrl+c to clear"]
        } else if ending.is_some() {
            let mut parts = vec!["esc to go back", "ctrl+o to expand"];
            if has_panel {
                parts.push("↓ to view agents");
            }
            parts
        } else {
            let mut parts = vec!["esc to go back", "ctrl+c to stop"];
            if queued > 0 {
                parts.push("↑ to edit queued");
            }
            if has_panel {
                parts.push("↓ to view agents");
            }
            parts
        };
        // Least important last; how to leave never drops.
        let mut kept = parts.len();
        while kept > 1 && theme::str_width(&parts[..kept].join(" · ")) + 4 > width {
            kept -= 1;
        }
        parts[..kept].join(" · ")
    }

    // ── Keys ──

    pub(super) fn handle(&mut self, key: Key) -> Action {
        let running = self.running();
        if self.voice.is_some() || (running && key == Key::Ctrl(crate::dictate::TALK)) {
            self.focus = false;
            match crate::dictate::feed(&mut self.voice, &key, &mut self.editor) {
                crate::dictate::Fed::Pass => {}
                crate::dictate::Fed::Used => return Action::Stay,
                crate::dictate::Fed::Ended(ended) => return self.voice_ended(ended),
            }
        }
        if self.focus {
            return self.panel_key(key);
        }
        let empty = self.editor.text.is_empty();
        if key != Key::Ctrl('c') {
            self.armed = None;
        }
        match key {
            Key::Esc => return Action::Back,
            Key::Ctrl('c') => {
                if !empty {
                    self.editor.clear();
                } else if !running {
                    return Action::Quit;
                } else if self.armed() {
                    self.armed = None;
                    self.stop_requested = true;
                    crate::agent_control::stop(&self.id);
                } else {
                    self.armed = Some(Instant::now());
                }
            }
            Key::Ctrl('o') => return Action::Detail,
            Key::Enter => {
                let text = self.editor.text.trim().to_string();
                if running && !text.is_empty() {
                    self.editor.take();
                    crate::agent_control::steer(&self.id, &text);
                    self.scroll = 0;
                }
            }
            Key::AltEnter | Key::Ctrl('j') if running => self.editor.insert_text("\n"),
            Key::Up if empty => match crate::agent_control::take_last(&self.id) {
                Some(last) => self.editor.set(last),
                None if self.max_scroll > 0 => {
                    self.scroll = (self.scroll + WHEEL_ROWS).min(self.max_scroll);
                    self.scrolled_at = Some(Instant::now());
                }
                None => {}
            },
            Key::Down if empty => {
                // Scrolling down (a wheel turn arrives as arrows, or a held
                // ↓) stops at the bottom; a ↓ after a pause enters the panel.
                let scrolling = self.scrolled_at.is_some_and(|at| at.elapsed() < SCROLL_BURST);
                if self.scroll > 0 || scrolling {
                    self.scroll = self.scroll.saturating_sub(WHEEL_ROWS);
                    self.scrolled_at = Some(Instant::now());
                } else {
                    self.focus_panel();
                }
            }
            // On the last line of a draft, ↓ has no line to move to: it
            // opens the agent panel and keeps the draft for later.
            Key::Down if self.editor.at_last_line() => self.focus_panel(),
            Key::PageUp => self.scroll += self.page.saturating_sub(1).max(1),
            Key::PageDown => self.scroll = self.scroll.saturating_sub(self.page.saturating_sub(1).max(1)),
            Key::Home if empty => self.scroll = usize::MAX,
            Key::End if empty => self.scroll = 0,
            Key::Left | Key::BackTab if empty => return Action::Switch(-1),
            Key::Right | Key::Tab if empty => return Action::Switch(1),
            Key::Tab => drop(self.editor.next_doubt()),
            Key::Mouse { button, row, press, .. } => return self.mouse(button, row, press),
            Key::CursorPos { .. } | Key::Unknown | Key::Release(_) | Key::BackTab => {}
            key if running => {
                crate::input::composer_edit(&mut self.editor, &key, &self.cwd);
            }
            _ => {}
        }
        Action::Stay
    }

    fn mouse(&mut self, button: u16, row: usize, press: bool) -> Action {
        match (button, press) {
            (64, _) if self.focus => self.step(-1),
            (65, _) if self.focus => self.step(1),
            (64, _) => self.scroll += WHEEL_ROWS,
            (65, _) => self.scroll = self.scroll.saturating_sub(WHEEL_ROWS),
            (0, true) => {
                let target = self.target_rows.iter().find(|(r, _)| *r + 1 == row).map(|(_, t)| t.clone());
                if let Some(target) = target {
                    self.selected = Some(target.clone());
                    return self.open(target);
                }
            }
            _ => {}
        }
        Action::Stay
    }

    fn focus_panel(&mut self) {
        if self.targets.len() <= 1 {
            return;
        }
        self.focus = true;
        let current = Target::Agent(self.id.clone());
        self.selected = Some(if self.targets.contains(&current) { current } else { self.targets[1].clone() });
    }

    /// Move the panel selection; up past the first row returns to the composer.
    fn step(&mut self, delta: isize) {
        let len = self.targets.len();
        if len == 0 {
            self.focus = false;
            return;
        }
        let current = self.selected.as_ref().and_then(|s| self.targets.iter().position(|t| t == s)).unwrap_or(0);
        let next = current as isize + delta;
        if next < 0 {
            self.focus = false;
            return;
        }
        self.selected = self.targets.get((next as usize).min(len - 1)).cloned();
    }

    fn open(&mut self, target: Target) -> Action {
        match target {
            Target::Main => Action::Quit,
            Target::Agent(id) if id == self.id => {
                self.focus = false;
                Action::Stay
            }
            Target::Agent(id) => Action::Open(id),
        }
    }

    fn panel_key(&mut self, key: Key) -> Action {
        match key {
            Key::Up | Key::Left => self.step(-1),
            Key::Down | Key::Right => self.step(1),
            Key::Enter => {
                if let Some(target) = self.selected.clone() {
                    return self.open(target);
                }
            }
            Key::Esc => self.focus = false,
            Key::Mouse { button, row, press, .. } => return self.mouse(button, row, press),
            Key::CursorPos { .. } | Key::Unknown => {}
            other => {
                // Anything else goes back to the composer, with that key.
                self.focus = false;
                return self.handle(other);
            }
        }
        Action::Stay
    }
}

fn short_elapsed(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("{}h {:02}m", secs / 3600, (secs % 3600) / 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(id: &str, status: &str) -> SubagentRecord {
        SubagentRecord {
            id: id.to_string(),
            agent_type: "Explore".into(),
            description: "Audit ext/uri for memory bugs".into(),
            model: "m".into(),
            parent_id: "main".into(),
            status: status.into(),
            started_at: chrono::Utc::now().to_rfc3339(),
            duration_ms: 0,
            turns: 0,
            tool_calls: 0,
            thinking: String::new(),
            report: String::new(),
            entries: Vec::new(),
            prompt: "Look for memory bugs".into(),
            session_dir: String::new(),
            called: String::new(),
        }
    }

    #[test]
    fn frames_fit_every_width_and_read_like_the_main_view() {
        let rec = record("test-live-frame", "running");
        let mut view = LiveView::new(&rec, false, std::path::Path::new("/"));
        for (cols, rows) in [(100, 30), (60, 20), (40, 12), (24, 6)] {
            let frame = view.frame(std::slice::from_ref(&rec), cols, rows, false);
            assert_eq!(frame.len(), rows);
            for row in &frame {
                assert!(theme::visible_width(row) <= cols, "{cols}: {row:?}");
            }
            if rows >= 12 {
                let text = frame.join("\n");
                assert!(text.contains("esc to go back"), "{text}");
                assert!(text.contains("> Look for memory bugs"), "{text}");
                assert!(text.contains("essage this agent while it works"), "{text}");
            }
        }
        let header = &view.frame(std::slice::from_ref(&rec), 100, 30, false)[0];
        assert!(header.contains(" Audit ext/uri for memory bugs · Explore · "), "{header}");
        assert!(header.trim_end().ends_with("esc to go back"), "{header}");
    }

    #[test]
    fn scrolling_down_stops_at_the_bottom_and_leaves_the_mouse_alone() {
        let rec = record("test-live-wheel", "running");
        let mut view = LiveView::new(&rec, false, std::path::Path::new("/"));
        view.targets = vec![Target::Main, Target::Agent(rec.id.clone())];
        view.max_scroll = 10;
        assert!(!view.wants_mouse(), "the terminal keeps drag-to-select");
        view.handle(Key::Up);
        assert_eq!(view.scroll, 3);
        for _ in 0..4 {
            view.handle(Key::Down);
        }
        assert_eq!(view.scroll, 0);
        assert!(!view.focus, "overshooting the bottom stays in the transcript");
        // A ↓ after a pause enters the panel, which takes the mouse.
        view.scrolled_at = Some(Instant::now() - Duration::from_secs(2));
        view.handle(Key::Down);
        assert!(view.focus && view.wants_mouse());
    }

    #[test]
    fn pastes_become_chips_and_mentions_as_in_the_main_composer() {
        let rec = record("test-live-paste", "running");
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("notes.md"), "x").unwrap();
        let mut view = LiveView::new(&rec, false, dir.path());
        let big: String = (0..20).map(|i| format!("line {i}\n")).collect();
        view.handle(Key::Paste(big));
        let shown = crate::composer::paste::shown(&view.editor.text);
        assert!(shown.starts_with("[Pasted text #") && shown.ends_with(" +20 lines]"), "{shown}");
        view.handle(Key::Backspace);
        assert_eq!(view.editor.text, "");
        view.handle(Key::Paste(dir.path().join("notes.md").display().to_string()));
        assert!(view.editor.text.starts_with("@notes.md"), "{}", view.editor.text);
    }

    #[test]
    fn enter_steers_and_ctrl_c_twice_stops() {
        let rec = record("test-live-keys", "running");
        let mut view = LiveView::new(&rec, false, std::path::Path::new("/"));
        for ch in "check zip too".chars() {
            view.handle(Key::Char(ch));
        }
        assert_eq!(view.handle(Key::Enter), Action::Stay);
        assert_eq!(crate::agent_control::queued(&rec.id), vec!["check zip too"]);
        let frame = view.frame(std::slice::from_ref(&rec), 100, 30, false).join("\n");
        assert!(frame.contains("↳ queued: check zip too"), "{frame}");
        // ↑ takes it back for editing.
        view.handle(Key::Up);
        assert_eq!(view.editor.text, "check zip too");
        assert!(crate::agent_control::queued(&rec.id).is_empty());
        // Ctrl+C clears the draft, then arms, then stops.
        view.handle(Key::Ctrl('c'));
        assert!(view.editor.text.is_empty());
        view.handle(Key::Ctrl('c'));
        let frame = view.frame(std::slice::from_ref(&rec), 100, 30, false).join("\n");
        assert!(frame.contains("Press ctrl+c again to stop this agent"), "{frame}");
        assert!(!crate::agent_control::is_stopped(&rec.id));
        view.handle(Key::Ctrl('c'));
        assert!(crate::agent_control::is_stopped(&rec.id));
        assert_eq!(view.handle(Key::Esc), Action::Back);
    }

    #[test]
    fn drafts_survive_leaving_the_view() {
        let rec = record("test-live-draft", "running");
        let mut view = LiveView::new(&rec, false, std::path::Path::new("/"));
        view.handle(Key::Paste("half a thought".into()));
        assert_eq!(view.handle(Key::Esc), Action::Back);
        view.save_draft();
        let again = LiveView::new(&rec, false, std::path::Path::new("/"));
        assert_eq!(again.editor.text, "half a thought");
    }

    #[test]
    fn panel_arrows_select_and_enter_opens_the_other_agent() {
        crate::panel::publish_agents(None);
        let a = record("panel-nav-a", "running");
        let b = record("panel-nav-b", "running");
        let records = vec![a.clone(), b.clone()];
        let mut view = LiveView::new(&a, false, std::path::Path::new("/"));
        view.frame(&records, 80, 30, false);
        view.handle(Key::Down);
        assert!(view.focus, "down from the composer enters the panel");
        assert_eq!(view.selected, Some(Target::Agent(a.id.clone())));
        // Both horizontal and vertical arrows move the selection.
        view.handle(Key::Right);
        assert_eq!(view.selected, Some(Target::Agent(b.id.clone())));
        view.handle(Key::Left);
        assert_eq!(view.selected, Some(Target::Agent(a.id.clone())));
        view.handle(Key::Down);
        assert_eq!(view.handle(Key::Enter), Action::Open(b.id.clone()));
        view.handle(Key::Esc);
        assert!(!view.focus);
    }

    #[test]
    fn empty_draft_arrows_switch_agents_and_finished_agents_ignore_typing() {
        let rec = record("test-live-done", "done");
        let mut view = LiveView::new(&rec, false, std::path::Path::new("/"));
        assert_eq!(view.handle(Key::Right), Action::Switch(1));
        assert_eq!(view.handle(Key::Left), Action::Switch(-1));
        view.handle(Key::Char('x'));
        assert!(view.editor.text.is_empty());
        let frame = view.frame(std::slice::from_ref(&rec), 80, 24, false).join("\n");
        assert!(frame.contains("This agent has finished") && frame.contains("ctrl+o to expand"), "{frame}");
        assert_eq!(view.handle(Key::Ctrl('o')), Action::Detail);
    }
}
