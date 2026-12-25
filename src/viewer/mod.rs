//! Full-screen transcript and subagent viewer on the alternate screen.
//!
//! `/transcript` (Ctrl+O) shows the main session in full; `/subagents` opens a
//! list of subagents, and Enter opens one's entire session. The viewer runs
//! between composer reads, owns stdin while open, and restores the terminal
//! exactly on exit.

pub mod lines;
pub use live::set_since_note;
mod live;
pub mod pager;
pub mod term;

use crate::provider::Message;
use crate::theme::{self, glyph};
use crate::tools::SubagentRecord;
use lines::{Doc, Event, Fold, RenderCtx};
use pager::Hit;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use term::Key;

/// True when stdin and stdout are terminals that can host the viewer.
pub fn available() -> bool {
    term::available()
}

/// Narrowest terminal the viewer draws in.
const MIN_COLS: usize = 24;
const MIN_ROWS: usize = 5;
/// Two-column gutter for the selection pointer.
const GUTTER: usize = 2;

/// Terminals at least this tall get a blank row under the title and above
/// the footer.
const SPACED_ROWS: usize = 12;

/// Rows available for content: everything but the title and footer lines
/// (and their spacing on taller terminals).
fn body_height(rows: usize) -> usize {
    let chrome = if rows >= SPACED_ROWS { 4 } else { 2 };
    rows.saturating_sub(chrome).max(1)
}

fn doc_width(cols: usize) -> usize {
    cols.saturating_sub(GUTTER + 1).clamp(16, theme::MAX_CONTENT_WIDTH)
}

// ── Inline (non-TTY) renderings ─────────────────────────────────────────────

/// Events of the main session: the live history, plus everything before a
/// compaction recovered from the append-only session log at `log`.
fn main_events(messages: &[Message], log: Option<&Path>) -> Vec<Event> {
    let tail = log.and_then(|path| read_log_tail(path, MAX_LOG_BYTES));
    let mut events = lines::session_events(messages, tail.as_ref().map(|(text, _)| text.as_str()));
    if let (Some((_, skipped)), Some(path)) = (&tail, log) {
        if *skipped > 0 {
            events.insert(
                0,
                Event::Notice(format!(
                    "Earlier history ({} MB) is not shown · full log: {}",
                    skipped / (1024 * 1024),
                    path.display()
                )),
            );
        }
    }
    events
}

/// The most of a session log the viewer loads: weeks-long sessions write
/// gigabytes, and only the recent part is worth reading on screen.
const MAX_LOG_BYTES: u64 = 32 * 1024 * 1024;

/// The last `max` bytes of a log, starting at a line boundary, and how many
/// bytes before it were skipped.
fn read_log_tail(path: &Path, max: u64) -> Option<(String, u64)> {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let start = len.saturating_sub(max);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf).ok()?;
    let mut skipped = start;
    if start > 0 {
        let cut = buf.iter().position(|&b| b == b'\n').map(|p| p + 1).unwrap_or(buf.len());
        buf.drain(..cut);
        skipped += cut as u64;
    }
    Some((String::from_utf8_lossy(&buf).into_owned(), skipped))
}

/// The whole transcript as lines for printing into scrollback.
pub fn transcript_lines(
    messages: &[Message],
    log: Option<&Path>,
    records: &[SubagentRecord],
    cwd: &Path,
    width: usize,
    color: bool,
) -> Vec<String> {
    let mut events = main_events(messages, log);
    lines::link_subagents(&mut events, &records);
    let ctx = RenderCtx { width, color, cwd, subagents: records };
    lines::build_doc(&events, &ctx, Fold::None, &HashSet::new()).lines
}

/// A subagent's session as lines for printing into scrollback.
pub fn subagent_lines(record: &SubagentRecord, records: &[SubagentRecord], cwd: &Path, width: usize, color: bool) -> Vec<String> {
    let events = lines::subagent_events(record);
    let ctx = RenderCtx { width, color, cwd, subagents: records };
    lines::session_doc(record, &events, &ctx).lines
}

/// The subagent list as lines for printing into scrollback.
pub fn subagent_list_lines(records: &[SubagentRecord], width: usize, color: bool) -> Vec<String> {
    let mut out = Vec::new();
    for (index, depth) in lines::list_order(records) {
        out.extend(lines::list_row(&records[index], depth, false, width, color));
    }
    out
}

// ── Views ───────────────────────────────────────────────────────────────────

#[derive(Default)]
struct Search {
    /// Query being typed, while the footer is in search mode.
    input: Option<String>,
    query: String,
    hits: Vec<Hit>,
    current: Option<usize>,
}

enum DocKind {
    Transcript,
    /// Index into `App::records`.
    Subagent(usize),
}

struct DocView {
    kind: DocKind,
    events: Vec<Event>,
    doc: Doc,
    built_width: usize,
    dirty: bool,
    top: usize,
    /// Scroll to the end on the next layout (transcript opens at the bottom).
    pin_end: bool,
    /// Body height of the last layout, to tell whether the view sat at the
    /// bottom before a resize or rebuild.
    last_body_h: usize,
    /// Selected item, as an event index.
    sel: Option<usize>,
    toggled: HashSet<usize>,
    search: Search,
    /// A title and right-hand note in place of `Transcript` (a review).
    heading: Option<(String, String)>,
}

impl DocView {
    fn new(kind: DocKind, events: Vec<Event>) -> Self {
        let pin_end = matches!(kind, DocKind::Transcript);
        Self {
            kind,
            events,
            doc: Doc::default(),
            built_width: 0,
            dirty: true,
            top: 0,
            pin_end,
            last_body_h: 0,
            sel: None,
            toggled: HashSet::new(),
            search: Search::default(),
            heading: None,
        }
    }

    fn selectable(&self) -> bool {
        matches!(self.kind, DocKind::Transcript)
    }
}

struct ListView {
    sel: usize,
    top: usize,
}

enum View {
    List(ListView),
    Doc(DocView),
    /// A subagent's session drawn like the main view, with a composer.
    Live(live::LiveView),
}

#[derive(PartialEq)]
enum Flow {
    Stay,
    Back,
    Quit,
}

/// Fresh subagent records for a live viewer (opened while agents run).
pub type RecordSource = Box<dyn Fn() -> Vec<SubagentRecord>>;

struct App {
    records: Vec<SubagentRecord>,
    /// Live viewers re-read the records and follow running sessions.
    source: Option<RecordSource>,
    /// Display order of records with nesting depth.
    order: Vec<(usize, usize)>,
    cwd: PathBuf,
    color: bool,
    stack: Vec<View>,
}

impl App {
    fn new(records: Vec<SubagentRecord>, cwd: &Path, color: bool) -> Self {
        let order = lines::list_order(&records);
        Self { records, source: None, order, cwd: cwd.to_path_buf(), color, stack: Vec::new() }
    }

    /// Re-read the records of a live viewer; true when anything changed.
    /// Open sessions rebuild in place (a view resting at the bottom stays
    /// there, following the agent).
    fn refresh(&mut self) -> bool {
        let Some(source) = self.source.as_ref() else { return false };
        let fresh = source();
        let fingerprint = |r: &SubagentRecord| {
            (r.status.clone(), r.entries.len(), r.entries.last().map(|e| e.text.len()).unwrap_or(0), r.report.len(), r.duration_ms)
        };
        let same = fresh.len() == self.records.len()
            && fresh.iter().zip(&self.records).all(|(a, b)| a.id == b.id && fingerprint(a) == fingerprint(b));
        if same {
            return false;
        }
        self.records = fresh;
        self.order = lines::list_order(&self.records);
        for view in &mut self.stack {
            if let View::Doc(doc) = view {
                if let DocKind::Subagent(i) = doc.kind {
                    if let Some(record) = self.records.get(i) {
                        doc.events = lines::subagent_events(record);
                        doc.dirty = true;
                    }
                }
            }
        }
        true
    }

    fn subagent_view(&self, record: usize) -> DocView {
        DocView::new(DocKind::Subagent(record), lines::subagent_events(&self.records[record]))
    }

    /// A subagent's session as the main view shows a turn (see `live`).
    fn live_view(&self, record: usize) -> View {
        View::Live(live::LiveView::new(&self.records[record], self.color, &self.cwd))
    }

    /// Keys while a live session view is on top (decoded like the main
    /// composer's: pastes, word moves, the mouse).
    fn handle_live(&mut self, key: crate::input::Key) -> Flow {
        let Some(View::Live(view)) = self.stack.last_mut() else { return Flow::Stay };
        let action = view.handle(key);
        self.act(action)
    }

    /// Move a dictation in the live view on.
    fn voice_tick(&mut self) -> Flow {
        let Some(View::Live(view)) = self.stack.last_mut() else { return Flow::Stay };
        let action = view.voice_tick();
        self.act(action)
    }

    fn act(&mut self, action: live::Action) -> Flow {
        let Some(View::Live(view)) = self.stack.last_mut() else { return Flow::Stay };
        if action != live::Action::Stay {
            view.save_draft();
        }
        match action {
            live::Action::Stay => Flow::Stay,
            live::Action::Quit => Flow::Quit,
            live::Action::Back => {
                self.stack.pop();
                if self.stack.is_empty() {
                    Flow::Quit
                } else {
                    Flow::Stay
                }
            }
            live::Action::Detail => {
                let current = view.id.clone();
                if let Some(index) = self.records.iter().position(|r| r.id == current) {
                    let mut detail = self.subagent_view(index);
                    detail.pin_end = true;
                    self.stack.push(View::Doc(detail));
                }
                Flow::Stay
            }
            live::Action::Open(id) => {
                if let Some(index) = self.records.iter().position(|r| r.id == id) {
                    let fresh = self.live_view(index);
                    self.replace_top(fresh, index);
                }
                Flow::Stay
            }
            live::Action::Switch(delta) => {
                let current = view.id.clone();
                let count = self.order.len();
                if let Some(index) = self.records.iter().position(|r| r.id == current).filter(|_| count > 1) {
                    let pos = self.position_in_order(index) as isize;
                    let next = (pos + delta).rem_euclid(count as isize) as usize;
                    let record = self.order[next].0;
                    let fresh = self.live_view(record);
                    self.replace_top(fresh, record);
                }
                Flow::Stay
            }
        }
    }

    /// Show `view` in place of the top view, keeping a list underneath in
    /// step for when the user goes back.
    fn replace_top(&mut self, view: View, record: usize) {
        let pos = self.position_in_order(record);
        if let Some(top) = self.stack.last_mut() {
            *top = view;
        }
        let len = self.stack.len();
        if len >= 2 {
            if let View::List(list) = &mut self.stack[len - 2] {
                list.sel = pos;
            }
        }
    }

    /// The live view on top, if any.
    fn live_on_top(&self) -> Option<&live::LiveView> {
        match self.stack.last() {
            Some(View::Live(view)) => Some(view),
            _ => None,
        }
    }

    fn position_in_order(&self, record: usize) -> usize {
        self.order.iter().position(|(i, _)| *i == record).unwrap_or(0)
    }

    // ── Layout ──

    fn ensure_doc(&mut self, cols: usize, body_h: usize) {
        let width = doc_width(cols);
        let color = self.color;
        let records = &self.records;
        let cwd = self.cwd.clone();
        let Some(View::Doc(view)) = self.stack.last_mut() else { return };
        // A view resting at the bottom stays there through resizes.
        let at_end = view.last_body_h > 0 && view.top >= pager::max_top(view.doc.len(), view.last_body_h);
        view.last_body_h = body_h;
        if view.dirty || view.built_width != width {
            // Anchor the reading position on the event at the top.
            let anchor = if view.built_width == 0 {
                None
            } else {
                let event = view.doc.blocks.iter().rposition(|start| *start <= view.top);
                event.map(|e| (e, view.top - view.doc.blocks[e]))
            };
            let ctx = RenderCtx { width, color, cwd: &cwd, subagents: records };
            view.doc = match view.kind {
                DocKind::Transcript => lines::build_doc(&view.events, &ctx, Fold::Auto, &view.toggled),
                DocKind::Subagent(i) => lines::session_doc(&records[i], &view.events, &ctx),
            };
            view.built_width = width;
            view.dirty = false;
            if let Some((event, offset)) = anchor {
                if let Some(start) = view.doc.blocks.get(event) {
                    let span = view.doc.blocks.get(event + 1).copied().unwrap_or(view.doc.len()) - start;
                    view.top = start + offset.min(span.saturating_sub(1));
                }
            }
            if !view.search.query.is_empty() {
                view.search.hits = pager::find(&view.doc.plain, &view.search.query);
                view.search.current = view
                    .search
                    .current
                    .filter(|c| *c < view.search.hits.len())
                    .or_else(|| pager::next_hit(&view.search.hits, view.top));
            }
        }
        if view.pin_end || at_end {
            view.top = pager::max_top(view.doc.len(), body_h);
            view.pin_end = false;
        }
        view.top = view.top.min(pager::max_top(view.doc.len(), body_h));
    }

    // ── Drawing ──

    fn frame(&mut self, cols: usize, rows: usize) -> Vec<String> {
        let color = self.color;
        if cols < MIN_COLS || rows < MIN_ROWS {
            let mut out = vec![String::new(); rows];
            out[0] = theme::truncate_visible("Terminal too small · q to close", cols);
            return out;
        }
        if let Some(View::Live(view)) = self.stack.last_mut() {
            return view.frame(&self.records, cols, rows, color);
        }
        let body_h = body_height(rows);
        let spaced = rows >= SPACED_ROWS;
        self.ensure_doc(cols, body_h);
        let (title, title_right, body, hints, position) = match self.stack.last() {
            Some(View::List(list)) => self.list_frame(list, cols, body_h),
            Some(View::Doc(view)) => self.doc_frame(view, cols, body_h),
            Some(View::Live(_)) | None => return Vec::new(),
        };
        let mut out = Vec::with_capacity(rows);
        // Title and footer span the content column, not the whole screen.
        let span = (doc_width(cols) + GUTTER + 1).min(cols);
        out.push(bar(&title, &title_right, span));
        if spaced {
            out.push(String::new());
        }
        out.extend(body);
        while out.len() < rows - 1 {
            out.push(String::new());
        }
        let footer = match self.stack.last() {
            Some(View::Doc(view)) if view.search.input.is_some() => {
                let typed = view.search.input.as_deref().unwrap_or("");
                let status = if typed.is_empty() {
                    String::new()
                } else if view.search.hits.is_empty() {
                    "no matches".to_string()
                } else {
                    plural_es(view.search.hits.len(), "match")
                };
                let left = format!("/{typed}{}", if color { "\x1b[7m \x1b[0m" } else { "_" });
                let right = theme::key_hints(&[("enter", "to finish"), ("esc", "to cancel")], color);
                let right = if status.is_empty() { right } else { format!("{}  {right}", theme::paint_hex(theme::MUTED, &status, color)) };
                bar(&left, &right, span)
            }
            _ => footer_bar(&hints, &position.0, &position.1, span, color),
        };
        out.push(footer);
        out
    }

    fn list_frame(&self, list: &ListView, cols: usize, body_h: usize) -> Frame {
        let color = self.color;
        let width = doc_width(cols) + GUTTER;
        let title = format!(
            "{} {}",
            theme::paint_bold(theme::TEXT, "Subagents", color),
            theme::paint_hex(theme::MUTED, &format!("({})", self.records.len()), color)
        );
        let mut rows: Vec<String> = Vec::new();
        let mut sel_range = (0, 0);
        for (pos, (index, depth)) in self.order.iter().enumerate() {
            if pos == list.sel {
                sel_range.0 = rows.len();
            }
            rows.extend(lines::list_row(&self.records[*index], *depth, pos == list.sel, width, color));
            if pos == list.sel {
                sel_range.1 = rows.len();
            }
        }
        let top = pager::reveal(list.top, sel_range.0, sel_range.1, rows.len(), body_h);
        let body: Vec<String> = rows.into_iter().skip(top).take(body_h).collect();
        let hints = vec![("↑↓", "to select"), ("enter", "to open"), ("esc", "to close")];
        let position = if self.order.len() > 1 { format!("{} of {}", list.sel + 1, self.order.len()) } else { String::new() };
        (title, String::new(), body, hints, (position.clone(), position))
    }

    fn doc_frame(&self, view: &DocView, cols: usize, body_h: usize) -> Frame {
        let color = self.color;
        let (title, right) = match view.kind {
            DocKind::Transcript if view.heading.is_some() => {
                let (title, right) = view.heading.clone().unwrap_or_default();
                (theme::paint_bold(theme::TEXT, &title, color), theme::paint_hex(theme::MUTED, &right, color))
            }
            DocKind::Transcript => {
                let tools = view.events.iter().filter(|e| matches!(e, Event::Tool(_))).count();
                let turns = view.events.iter().filter(|e| matches!(e, Event::User(_))).count();
                (
                    theme::paint_bold(theme::TEXT, "Transcript", color),
                    theme::paint_hex(
                        theme::MUTED,
                        &format!("{} · {}", plural(turns, "prompt"), plural(tools, "tool call")),
                        color,
                    ),
                )
            }
            DocKind::Subagent(i) => {
                let record = &self.records[i];
                let title = format!(
                    "{} {}",
                    theme::paint_hex(lines::status_hex(&record.status), glyph::BULLET, color),
                    theme::paint_bold(theme::TEXT, &record.agent_type, color),
                );
                let pos = self.position_in_order(i);
                let right = if self.order.len() > 1 {
                    theme::paint_hex(theme::MUTED, &format!("subagent {} of {}", pos + 1, self.order.len()), color)
                } else {
                    String::new()
                };
                (title, right)
            }
        };
        // The pointer sits on the block's first visible row, so a long block
        // scrolled past its header still shows as selected.
        let sel_line = view
            .sel
            .and_then(|event| view.doc.item_for_event(event))
            .map(|i| &view.doc.items[i])
            .filter(|item| item.end > view.top)
            .map(|item| item.start.max(view.top));
        let current_hit = view.search.current.and_then(|c| view.search.hits.get(c));
        let mut body = Vec::with_capacity(body_h);
        for line_no in view.top..(view.top + body_h).min(view.doc.len()) {
            let gutter = if Some(line_no) == sel_line {
                format!("{} ", theme::paint_hex(theme::BRAND, glyph::POINTER, color))
            } else {
                " ".repeat(GUTTER)
            };
            let hits: Vec<&Hit> = view.search.hits.iter().filter(|h| h.line == line_no).collect();
            let text = if hits.is_empty() {
                view.doc.lines[line_no].clone()
            } else {
                pager::highlight_styled(&view.doc.lines[line_no], &hits, current_hit, color)
            };
            body.push(theme::truncate_visible(&format!("{gutter}{text}"), cols));
        }
        let mut hints: Vec<(&'static str, &'static str)> = Vec::new();
        match view.kind {
            DocKind::Transcript => {
                let selected_item = view
                    .sel
                    .and_then(|e| view.doc.item_for_event(e))
                    .filter(|_| sel_line.is_some())
                    .map(|i| &view.doc.items[i]);
                let opens = view
                    .sel
                    .and_then(|e| view.doc.item_for_event(e))
                    .and_then(|i| view.doc.items[i].subagent.as_ref())
                    .map(|id| self.records.iter().any(|r| &r.id == id))
                    .unwrap_or(false);
                hints.push(("↑↓", "to select"));
                if opens {
                    hints.push(("enter", "to open subagent"));
                } else if let Some(item) = selected_item.filter(|i| i.collapsible) {
                    let expanded = view.toggled.contains(&item.event);
                    hints.push(("enter", if expanded { "to collapse" } else { "to expand" }));
                }
                hints.push(("/", "to search"));
                hints.push(("esc", "to close"));
            }
            DocKind::Subagent(_) => {
                hints.push(("↑↓", "to scroll"));
                if self.order.len() > 1 {
                    hints.push(("←→", "to switch"));
                }
                hints.push(("/", "to search"));
                hints.push(("esc", "to go back"));
            }
        }
        let range = pager::position_label(view.top, body_h, view.doc.len());
        // Narrow footers keep the percentage, or the search state when a
        // search is active.
        let mut position = (range.clone(), range.rsplit(" · ").next().unwrap_or(&range).to_string());
        if !view.search.query.is_empty() {
            let found = match (view.search.current, view.search.hits.len()) {
                (_, 0) => "no matches".to_string(),
                (Some(c), n) => format!("match {} of {n} · n/N", c + 1),
                (None, n) => format!("{} · n/N", plural_es(n, "match")),
            };
            position = (format!("{found} · {range}"), found);
        }
        (title, right, body, hints, position)
    }

    // ── Input ──

    fn handle(&mut self, key: Key, _cols: usize, rows: usize) -> Flow {
        if key == Key::Ctrl('c') || key == Key::Eof {
            return Flow::Quit;
        }
        let body_h = body_height(rows);
        let flow = match self.stack.last_mut() {
            Some(View::List(_)) => self.handle_list(key),
            Some(View::Doc(_)) => self.handle_doc(key, body_h),
            Some(View::Live(_)) => Flow::Stay,
            None => Flow::Quit,
        };
        match flow {
            Flow::Back => {
                self.stack.pop();
                if self.stack.is_empty() {
                    return Flow::Quit;
                }
                Flow::Stay
            }
            other => other,
        }
    }

    fn handle_list(&mut self, key: Key) -> Flow {
        let count = self.order.len();
        let Some(View::List(list)) = self.stack.last_mut() else { return Flow::Stay };
        match key {
            Key::Up | Key::Char('k') => list.sel = list.sel.saturating_sub(1),
            Key::Down | Key::Char('j') | Key::Tab => list.sel = (list.sel + 1).min(count.saturating_sub(1)),
            Key::BackTab => list.sel = list.sel.saturating_sub(1),
            Key::Home | Key::Char('g') => list.sel = 0,
            Key::End | Key::Char('G') => list.sel = count.saturating_sub(1),
            Key::PageUp => list.sel = list.sel.saturating_sub(5),
            Key::PageDown => list.sel = (list.sel + 5).min(count.saturating_sub(1)),
            Key::Char(c @ '1'..='9') => {
                let pos = c as usize - '1' as usize;
                if pos < count {
                    list.sel = pos;
                    let record = self.order[pos].0;
                    let view = self.live_view(record);
                    self.stack.push(view);
                }
            }
            Key::Enter | Key::Right | Key::Char('l') => {
                if let Some((record, _)) = self.order.get(list.sel).copied() {
                    let view = self.live_view(record);
                    self.stack.push(view);
                }
            }
            Key::Esc | Key::Char('q') | Key::Left | Key::Char('h') | Key::Backspace => return Flow::Back,
            _ => {}
        }
        Flow::Stay
    }

    fn handle_doc(&mut self, key: Key, body_h: usize) -> Flow {
        let Some(View::Doc(view)) = self.stack.last_mut() else { return Flow::Stay };
        // Search input mode.
        if let Some(input) = view.search.input.as_mut() {
            match key {
                Key::Esc | Key::Ctrl('g') => {
                    view.search = Search::default();
                }
                Key::Enter => {
                    view.search.input = None;
                    if view.search.query.is_empty() {
                        view.search = Search::default();
                    }
                }
                Key::Backspace => {
                    if input.pop().is_none() {
                        view.search = Search::default();
                    } else {
                        let q = input.clone();
                        run_search(view, &q, body_h);
                    }
                }
                Key::Ctrl('u') => {
                    input.clear();
                    run_search(view, "", body_h);
                }
                Key::Char(c) => {
                    input.push(c);
                    let q = input.clone();
                    run_search(view, &q, body_h);
                }
                _ => {}
            }
            return Flow::Stay;
        }
        let total = view.doc.len();
        let page = body_h.saturating_sub(1).max(1) as isize;
        let is_transcript = view.selectable();
        match key {
            Key::Char('j') | Key::Ctrl('e') | Key::Ctrl('n') => view.top = pager::scrolled(view.top, 1, total, body_h),
            Key::Char('k') | Key::Ctrl('y') | Key::Ctrl('p') => view.top = pager::scrolled(view.top, -1, total, body_h),
            Key::Down if !is_transcript => view.top = pager::scrolled(view.top, 1, total, body_h),
            Key::Up if !is_transcript => view.top = pager::scrolled(view.top, -1, total, body_h),
            Key::Down => select_step(view, 1, body_h),
            Key::Up => select_step(view, -1, body_h),
            Key::PageDown | Key::Char(' ') | Key::Ctrl('f') => view.top = pager::scrolled(view.top, page, total, body_h),
            Key::PageUp | Key::Char('b') | Key::Ctrl('b') => view.top = pager::scrolled(view.top, -page, total, body_h),
            Key::Ctrl('d') => view.top = pager::scrolled(view.top, page / 2, total, body_h),
            Key::Ctrl('u') => view.top = pager::scrolled(view.top, -(page / 2), total, body_h),
            Key::Home | Key::Char('g') => view.top = 0,
            Key::End | Key::Char('G') => view.top = pager::max_top(total, body_h),
            Key::Char('/') => {
                view.search = Search { input: Some(String::new()), ..Search::default() };
            }
            Key::Char('n') => jump_hit(view, true, body_h),
            Key::Char('N') => jump_hit(view, false, body_h),
            Key::Char('e') if is_transcript => {
                // Expand everything, or collapse back to the default.
                let collapsible: Vec<usize> = view.doc.items.iter().filter(|i| i.collapsible).map(|i| i.event).collect();
                if collapsible.iter().all(|e| view.toggled.contains(e)) {
                    view.toggled.clear();
                } else {
                    view.toggled.extend(collapsible);
                }
                let ctx = RenderCtx { width: view.built_width, color: self.color, cwd: &self.cwd, subagents: &self.records };
                rebuild_anchored(view, &ctx, body_h);
            }
            Key::Enter if is_transcript => return self.activate(body_h),
            Key::Esc if !view.search.query.is_empty() => view.search = Search::default(),
            Key::Esc | Key::Char('q') | Key::Backspace => return Flow::Back,
            Key::Ctrl('o') if is_transcript => return Flow::Quit,
            Key::Left | Key::Right | Key::Tab | Key::BackTab | Key::Char('h') | Key::Char('l') => {
                if let DocKind::Subagent(current) = view.kind {
                    let forward = matches!(key, Key::Right | Key::Tab | Key::Char('l'));
                    let pos = self.position_in_order(current);
                    let count = self.order.len();
                    if count > 1 {
                        let next = if forward { (pos + 1) % count } else { (pos + count - 1) % count };
                        let record = self.order[next].0;
                        let fresh = self.subagent_view(record);
                        if let Some(View::Doc(view)) = self.stack.last_mut() {
                            *view = fresh;
                        }
                        // Keep the list selection in step for when we go back.
                        let len = self.stack.len();
                        if len >= 2 {
                            if let View::List(list) = &mut self.stack[len - 2] {
                                list.sel = next;
                            }
                        }
                    }
                } else if key == Key::Left || key == Key::Char('h') {
                    return Flow::Back;
                }
            }
            _ => {}
        }
        Flow::Stay
    }

    /// Enter on the selected transcript item: open its subagent, or toggle its
    /// expansion.
    fn activate(&mut self, body_h: usize) -> Flow {
        let records = &self.records;
        let Some(View::Doc(view)) = self.stack.last_mut() else { return Flow::Stay };
        let visible = |item: &lines::Item, top: usize| item.start < top + body_h && item.end > top;
        let selected = view
            .sel
            .and_then(|e| view.doc.item_for_event(e))
            .filter(|i| visible(&view.doc.items[*i], view.top));
        let Some(index) = selected else {
            // Nothing selected: select the first item on screen.
            if let Some(item) = view.doc.items.iter().find(|i| visible(i, view.top)) {
                view.sel = Some(item.event);
            }
            return Flow::Stay;
        };
        let item = view.doc.items[index].clone();
        if let Some(record) = item.subagent.as_ref().and_then(|id| records.iter().position(|r| &r.id == id)) {
            let fresh = self.live_view(record);
            self.stack.push(fresh);
            return Flow::Stay;
        }
        if item.collapsible {
            if !view.toggled.remove(&item.event) {
                view.toggled.insert(item.event);
            }
            let ctx = RenderCtx { width: view.built_width, color: self.color, cwd: &self.cwd, subagents: &self.records };
            rebuild_anchored(view, &ctx, body_h);
            // Bring the expanded body into view, header first.
            if let Some(i) = view.doc.item_for_event(item.event) {
                let (start, end) = (view.doc.items[i].start, view.doc.items[i].end);
                view.top = pager::reveal(view.top, start, end, view.doc.len(), body_h);
            }
        }
        Flow::Stay
    }
}

/// Rebuild the transcript after folding changes, keeping the selected item
/// (or else the block at the top) on the same screen row.
fn rebuild_anchored(view: &mut DocView, ctx: &RenderCtx, body_h: usize) {
    let top = view.top;
    let selected = view
        .sel
        .and_then(|e| view.doc.item_for_event(e).map(|i| (e, &view.doc.items[i])))
        .filter(|(_, item)| item.start < top + body_h && item.end > top)
        .map(|(e, item)| (e, item.start));
    let anchor = selected.or_else(|| {
        let event = view.doc.blocks.iter().rposition(|start| *start <= view.top)?;
        Some((event, view.doc.blocks[event]))
    });
    let row = anchor.map(|(_, start)| start as isize - view.top as isize).unwrap_or(0);
    view.doc = lines::build_doc(&view.events, ctx, Fold::Auto, &view.toggled);
    view.dirty = false;
    if let Some((event, _)) = anchor {
        if let Some(start) = view.doc.blocks.get(event) {
            view.top = (*start as isize - row).max(0) as usize;
        }
    }
    view.top = view.top.min(pager::max_top(view.doc.len(), body_h));
    // Not "at the bottom" any more just because the document grew.
    view.last_body_h = body_h;
    if !view.search.query.is_empty() {
        view.search.hits = pager::find(&view.doc.plain, &view.search.query);
        view.search.current = None;
    }
}

/// Arrow keys in the transcript: move the selection to the next/previous tool
/// call when it is on screen, otherwise scroll a line toward it.
fn select_step(view: &mut DocView, dir: isize, body_h: usize) {
    let total = view.doc.len();
    let top = view.top;
    let bottom = top + body_h;
    let on_screen = |start: usize| start >= top && start < bottom;
    let visible = |item: &lines::Item| item.start < bottom && item.end > top;
    let current = view
        .sel
        .and_then(|e| view.doc.item_for_event(e))
        .filter(|i| visible(&view.doc.items[*i]));
    let candidate = if dir > 0 {
        match current {
            Some(i) => view.doc.items.get(i + 1),
            None => view.doc.items.iter().find(|item| item.start >= top),
        }
    } else {
        match current {
            Some(i) => i.checked_sub(1).and_then(|p| view.doc.items.get(p)),
            None => view.doc.items.iter().rev().find(|item| item.start < bottom),
        }
    };
    if let Some(item) = candidate.filter(|item| current.is_none() && !on_screen(item.start) && visible(item)) {
        // A long block fills the screen: select it where it is.
        view.sel = Some(item.event);
        return;
    }
    match candidate {
        Some(item) if on_screen(item.start) => {
            view.sel = Some(item.event);
            // Show as much of the newly selected block as fits.
            view.top = pager::reveal(view.top, item.start, item.end, total, body_h);
        }
        _ => {
            if current.is_none() {
                view.sel = None;
            }
            view.top = pager::scrolled(view.top, dir, total, body_h);
        }
    }
}

fn run_search(view: &mut DocView, query: &str, body_h: usize) {
    view.search.query = query.to_string();
    view.search.hits = pager::find(&view.doc.plain, query);
    view.search.current = pager::next_hit(&view.search.hits, view.top);
    show_hit(view, body_h);
}

fn jump_hit(view: &mut DocView, forward: bool, body_h: usize) {
    if view.search.hits.is_empty() {
        return;
    }
    let len = view.search.hits.len();
    view.search.current = Some(match view.search.current {
        Some(c) if forward => (c + 1) % len,
        Some(c) => (c + len - 1) % len,
        None if forward => pager::next_hit(&view.search.hits, view.top).unwrap_or(0),
        None => pager::prev_hit(&view.search.hits, view.top).unwrap_or(0),
    });
    show_hit(view, body_h);
}

fn show_hit(view: &mut DocView, body_h: usize) {
    if let Some(hit) = view.search.current.and_then(|c| view.search.hits.get(c)) {
        if hit.line < view.top || hit.line >= view.top + body_h {
            let target = hit.line.saturating_sub(body_h / 3);
            view.top = target.min(pager::max_top(view.doc.len(), body_h));
        }
    }
}

fn plural_es(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "es" })
}

fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

/// One full-width row: `left` at column 1, `right` flush right, both clipped.
fn bar(left: &str, right: &str, cols: usize) -> String {
    let left = format!("  {left}");
    let right_w = theme::visible_width(right);
    let room = cols.saturating_sub(right_w + 3);
    let left = theme::truncate_visible(&left, room.max(1));
    let gap = cols.saturating_sub(theme::visible_width(&left) + right_w + 1);
    if right.is_empty() || gap < 2 {
        return theme::truncate_visible(&left, cols);
    }
    format!("{left}{}{right}", " ".repeat(gap))
}

/// Title, title right side, body rows, key hints, and the footer position
/// (full and short forms).
type Frame = (String, String, Vec<String>, Vec<(&'static str, &'static str)>, (String, String));

/// Footer: as many key hints as fit on the left, the position on the right.
fn footer_bar(hints: &[(&str, &str)], position: &str, short_position: &str, cols: usize, color: bool) -> String {
    // Least important first: search, then movement keys, then enter; how to
    // leave is never dropped.
    let rank = |key: &str| match key {
        "/" => 0,
        "↑↓" | "←→" => 1,
        "enter" => 2,
        _ => 3,
    };
    let mut kept: Vec<(&str, &str)> = hints.to_vec();
    loop {
        // Keep hints before keeping the long position label.
        let left = theme::key_hints(&kept, color);
        for pos in [position, short_position] {
            let right = theme::paint_hex(theme::MUTED, pos, color);
            if theme::visible_width(&left) + theme::visible_width(&right) + 6 <= cols {
                return bar(&left, &right, cols);
            }
        }
        let drop = kept
            .iter()
            .enumerate()
            .filter(|(_, (k, _))| rank(k) < 3)
            .min_by_key(|(i, (k, _))| (rank(k), usize::MAX - i))
            .map(|(i, _)| i);
        match drop {
            Some(i) => {
                kept.remove(i);
            }
            None => break,
        }
    }
    let left = theme::key_hints(&hints[hints.len().saturating_sub(1)..], color);
    bar(&left, "", cols)
}

// ── Entry points ────────────────────────────────────────────────────────────

/// The viewer's key for a composer-style key (lists and documents).
fn view_key(key: &crate::input::Key) -> Key {
    use crate::input::Key as K;
    match key {
        K::Char(c) => Key::Char(*c),
        K::Enter => Key::Enter,
        K::Tab => Key::Tab,
        K::BackTab => Key::BackTab,
        K::Backspace => Key::Backspace,
        K::Esc => Key::Esc,
        K::Up => Key::Up,
        K::Down => Key::Down,
        K::Left | K::WordLeft => Key::Left,
        K::Right | K::WordRight => Key::Right,
        K::Home => Key::Home,
        K::End => Key::End,
        K::PageUp => Key::PageUp,
        K::PageDown => Key::PageDown,
        K::Ctrl(c) => Key::Ctrl(*c),
        // The wheel scrolls documents.
        K::Mouse { button: 64, .. } => Key::Char('k'),
        K::Mouse { button: 65, .. } => Key::Char('j'),
        _ => Key::Unknown,
    }
}

/// Mouse reporting: on while a live session view's agent panel has focus
/// (clicks open rows, the wheel moves the selection); off otherwise, so
/// dragging selects text as everywhere else in the terminal.
fn set_view_mouse(on: bool) {
    use std::io::Write as _;
    let seq: &[u8] = if on { b"\x1b[?1000h\x1b[?1006h" } else { b"\x1b[?1006l\x1b[?1000l" };
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(seq);
    let _ = out.flush();
}

fn run(mut app: App) {
    let Some(screen) = term::Screen::enter() else { return };
    let mut last = (0usize, 0usize);
    let mut dirty = true;
    let mut mouse = false;
    let mut last_refresh = std::time::Instant::now();
    CLOSE_REQUESTED.store(false, Ordering::SeqCst);
    loop {
        let size = term::size();
        if size != last {
            last = size;
            dirty = true;
        }
        let live = app.live_on_top().is_some();
        let wants_mouse = app.live_on_top().is_some_and(|v| v.wants_mouse());
        if wants_mouse != mouse {
            mouse = wants_mouse;
            set_view_mouse(mouse);
        }
        if dirty {
            let rows = app.frame(size.0, size.1);
            screen.draw(&rows, app.color);
            dirty = false;
        }
        if CLOSE_REQUESTED.swap(false, Ordering::SeqCst) {
            break;
        }
        let dictating = app.live_on_top().is_some_and(|v| v.dictating());
        if dictating && app.voice_tick() == Flow::Quit {
            break;
        }
        let tick = match (dictating, live) {
            (true, _) => crate::dictate::FRAME,
            (_, true) => Duration::from_millis(100),
            _ => Duration::from_millis(150),
        };
        let key = match crate::input::read_key(tick) {
            Ok(key) => key,
            Err(()) => break,
        };
        let Some(key) = key else {
            if app.source.is_some() && last_refresh.elapsed() >= Duration::from_millis(400) {
                last_refresh = std::time::Instant::now();
                dirty |= app.refresh();
            }
            // A live session animates (spinner, elapsed time, new rows).
            dirty |= app.live_on_top().map(|v| v.animating()).unwrap_or(false);
            continue;
        };
        let (cols, rows) = term::size();
        if cols < MIN_COLS || rows < MIN_ROWS {
            if matches!(key, crate::input::Key::Char('q') | crate::input::Key::Esc | crate::input::Key::Ctrl('c')) {
                break;
            }
            continue;
        }
        // Ctrl+Z suspends from any view, as it does in the composer.
        if key == crate::input::Key::Ctrl('z') && !dictating {
            if screen.suspend() {
                if mouse {
                    set_view_mouse(true);
                }
                dirty = true;
            }
            continue;
        }
        let flow = if app.live_on_top().is_some() { app.handle_live(key) } else { app.handle(view_key(&key), cols, rows) };
        if flow == Flow::Quit {
            break;
        }
        dirty = true;
    }
    // Closed from outside, maybe while someone types or speaks: keep the
    // draft, and give the keyboard back on this screen.
    if let Some(View::Live(view)) = app.stack.last_mut() {
        view.save_draft();
    }
    if mouse {
        set_view_mouse(false);
    }
    drop(screen);
}

/// Set by [`request_close`]; the open viewer closes at its next tick.
static CLOSE_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Something asked the open viewer to close (asked once, answered once).
pub(crate) fn close_requested() -> bool {
    CLOSE_REQUESTED.swap(false, Ordering::SeqCst)
}

/// Ask an open viewer to close (a dialog needs the screen).
pub fn request_close() {
    CLOSE_REQUESTED.store(true, Ordering::SeqCst);
}

/// Open one subagent's session while it may still be running: the view
/// re-reads `source` and follows the session as it grows. Esc returns
/// straight to the caller; ←/→ move between subagents. Returns false when
/// the terminal cannot host the viewer or the agent is unknown.
pub fn open_live_subagent(source: RecordSource, id: &str, cwd: &Path, color: bool) -> bool {
    if !available() {
        return false;
    }
    let records = source();
    let Some(index) = records.iter().position(|r| r.id == id) else { return false };
    let mut app = App::new(records, cwd, color);
    app.source = Some(source);
    // It opens at its latest step and follows the agent.
    let view = app.live_view(index);
    app.stack.push(view);
    run(app);
    true
}

/// Open the main transcript from a live turn; subagent sessions opened from
/// it stay live.
pub fn open_live_transcript(messages: &[Message], log: Option<&Path>, source: RecordSource, cwd: &Path, color: bool) -> bool {
    if !available() {
        return false;
    }
    let records = source();
    let mut events = main_events(messages, log);
    lines::link_subagents(&mut events, &records);
    let mut app = App::new(records, cwd, color);
    app.source = Some(source);
    let mut view = DocView::new(DocKind::Transcript, events);
    view.sel = view.events.iter().rposition(|e| matches!(e, Event::Tool(_) | Event::Meta(_)));
    app.stack.push(View::Doc(view));
    run(app);
    true
}

/// Open the main-session transcript. Returns false when the terminal cannot
/// host the viewer (callers print inline instead).
pub fn open_transcript(
    messages: &[Message],
    log: Option<&Path>,
    records: Vec<SubagentRecord>,
    cwd: &Path,
    color: bool,
) -> bool {
    if !available() {
        return false;
    }
    let mut events = main_events(messages, log);
    lines::link_subagents(&mut events, &records);
    let mut app = App::new(records, cwd, color);
    let mut view = DocView::new(DocKind::Transcript, events);
    // Start with the last selectable block so Enter works right away.
    view.sel = view.events.iter().rposition(|e| matches!(e, Event::Tool(_) | Event::Meta(_)));
    app.stack.push(View::Doc(view));
    run(app);
    true
}

/// `/diff mission`: the review's files as collapsible blocks grouped by
/// directory (enter expands a file). False when the terminal cannot host it.
pub fn open_review(review: &crate::review::Review, cwd: &Path, color: bool) -> bool {
    if !available() || review.files.iter().all(|f| f.body.is_empty()) {
        return false;
    }
    let mut events = Vec::new();
    for (dir, files) in crate::review::groups(&review.files) {
        events.push(Event::Notice(format!("{dir}/ · {} file{}", files.len(), if files.len() == 1 { "" } else { "s" })));
        for file in files.into_iter().filter(|f| !f.body.is_empty() && !f.noise) {
            let flag = file.protected.map(|k| format!(" · {k} file, guarded by the tamper diff")).unwrap_or_default();
            events.push(Event::Tool(lines::ToolCall {
                name: "Edit".into(),
                input: serde_json::json!({"file_path": cwd.join(&file.path).to_string_lossy()}),
                result: Some(format!("Updated {}{flag}\n{}", file.path, file.body)),
                ..Default::default()
            }));
        }
    }
    let mut app = App::new(Vec::new(), cwd, color);
    let mut view = DocView::new(DocKind::Transcript, events);
    view.sel = view.events.iter().position(|e| matches!(e, Event::Tool(_)));
    // A review reads from the top, under its own heading.
    view.pin_end = false;
    view.heading = Some(("Review".into(), crate::review::summary(review)));
    app.stack.push(View::Doc(view));
    run(app);
    true
}

/// Open the subagent browser, optionally straight into one subagent (by its
/// index in `records`). Returns false when the terminal cannot host it.
pub fn open_subagents(records: Vec<SubagentRecord>, focus: Option<usize>, cwd: &Path, color: bool) -> bool {
    open_subagents_live(records, None, focus, cwd, color)
}

/// [`open_subagents`], re-reading `source` so agents still running (in the
/// background) update while the browser is open.
pub fn open_subagents_live(
    records: Vec<SubagentRecord>,
    source: Option<RecordSource>,
    focus: Option<usize>,
    cwd: &Path,
    color: bool,
) -> bool {
    if !available() || records.is_empty() {
        return false;
    }
    let mut app = App::new(records, cwd, color);
    app.source = source;
    let sel = focus.map(|i| app.position_in_order(i)).unwrap_or(0);
    app.stack.push(View::List(ListView { sel, top: 0 }));
    if let Some(record) = focus {
        let view = app.live_view(record);
        app.stack.push(view);
    }
    run(app);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use lines::ToolCall;
    use serde_json::json;

    #[test]
    fn huge_logs_are_read_from_the_tail_at_a_line_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.jsonl");
        let lines: String = (0..10_000).map(|i| format!("line {i}\n")).collect();
        std::fs::write(&path, &lines).unwrap();
        let (text, skipped) = read_log_tail(&path, 1_000).unwrap();
        assert!(text.len() <= 1_000);
        assert!(text.starts_with("line ") && text.ends_with("line 9999\n"));
        assert_eq!(skipped as usize + text.len(), lines.len());
        let (all, none) = read_log_tail(&path, 1 << 30).unwrap();
        assert_eq!((all.len(), none), (lines.len(), 0));
    }

    fn transcript(n: usize) -> App {
        let mut events = Vec::new();
        for i in 0..n {
            events.push(Event::Text(format!("step {i}\n\nmore prose here")));
            events.push(Event::Tool(ToolCall {
                name: "Bash".into(),
                input: json!({"command": format!("echo {i}")}),
                result: Some((0..60).map(|l| format!("out {l}\n")).collect()),
                ..ToolCall::default()
            }));
        }
        let mut app = App::new(Vec::new(), Path::new("/"), false);
        app.stack.push(View::Doc(DocView::new(DocKind::Transcript, events)));
        app
    }

    fn view(app: &App) -> &DocView {
        match app.stack.last() {
            Some(View::Doc(v)) => v,
            _ => panic!("no doc view"),
        }
    }

    #[test]
    fn transcript_opens_at_bottom_and_frames_fit() {
        let mut app = transcript(5);
        let rows = app.frame(80, 20);
        assert_eq!(rows.len(), 20);
        for row in &rows {
            assert!(theme::visible_width(row) <= 80, "row too wide: {row}");
        }
        let v = view(&app);
        assert_eq!(v.top, pager::max_top(v.doc.len(), body_height(20)));
        assert!(rows[19].contains("100%"));
    }

    #[test]
    fn arrows_select_and_enter_expands() {
        let mut app = transcript(3);
        app.frame(80, 30);
        app.handle(Key::Up, 80, 30);
        let sel = view(&app).sel;
        assert!(sel.is_some(), "an on-screen tool call gets selected");
        let before = view(&app).doc.len();
        app.handle(Key::Enter, 80, 30);
        app.frame(80, 30);
        assert!(view(&app).doc.len() > before, "enter expands the collapsed result");
        app.handle(Key::Enter, 80, 30);
        app.frame(80, 30);
        assert_eq!(view(&app).doc.len(), before);
    }

    #[test]
    fn search_jumps_and_cycles() {
        let mut app = transcript(4);
        app.frame(80, 20);
        app.handle(Key::Char('g'), 80, 20);
        app.handle(Key::Char('/'), 80, 20);
        for c in "echo 2".chars() {
            app.handle(Key::Char(c), 80, 20);
        }
        app.handle(Key::Enter, 80, 20);
        let v = view(&app);
        assert_eq!(v.search.hits.len(), 1);
        let line = v.search.hits[0].line;
        assert!(line >= v.top && line < v.top + body_height(20));
        let rows = app.frame(80, 20);
        assert!(rows[19].contains("match 1 of 1"));
    }

    #[test]
    fn resize_keeps_reading_position() {
        let mut app = transcript(6);
        app.frame(100, 20);
        app.handle(Key::Char('g'), 100, 20);
        for _ in 0..40 {
            app.handle(Key::Char('j'), 100, 20);
        }
        let event_before = {
            let v = view(&app);
            v.doc.blocks.iter().rposition(|s| *s <= v.top).unwrap()
        };
        app.frame(50, 20);
        let v = view(&app);
        let event_after = v.doc.blocks.iter().rposition(|s| *s <= v.top).unwrap();
        assert_eq!(event_before, event_after);
    }

    #[test]
    fn bottom_stays_bottom_through_resize() {
        let mut app = transcript(6);
        app.frame(100, 30);
        app.frame(60, 20);
        let v = view(&app);
        assert_eq!(v.top, pager::max_top(v.doc.len(), body_height(20)));
        let rows = app.frame(120, 40);
        assert!(rows[39].contains("100%"), "{}", rows[39]);
    }

    #[test]
    fn expand_all_keeps_the_selection_on_its_row() {
        let mut app = transcript(6);
        app.frame(100, 30);
        app.handle(Key::Up, 100, 30);
        let row_of = |app: &App| {
            let v = view(app);
            let item = v.doc.item_for_event(v.sel.unwrap()).unwrap();
            v.doc.items[item].start as isize - v.top as isize
        };
        let before = row_of(&app);
        app.handle(Key::Char('e'), 100, 30);
        app.frame(100, 30);
        assert_eq!(row_of(&app), before);
        app.handle(Key::Char('e'), 100, 30);
        app.frame(100, 30);
        assert_eq!(row_of(&app), before);
    }

    #[test]
    fn committed_search_shows_matches_and_esc_clears_first() {
        let mut app = transcript(4);
        app.frame(60, 20);
        app.handle(Key::Char('/'), 60, 20);
        for c in "echo".chars() {
            app.handle(Key::Char(c), 60, 20);
        }
        app.handle(Key::Enter, 60, 20);
        let rows = app.frame(60, 20);
        assert!(rows[19].contains("match") && rows[19].contains("of 4"), "{}", rows[19]);
        assert!(app.handle(Key::Esc, 60, 20) == Flow::Stay);
        assert!(view(&app).search.query.is_empty());
        assert!(app.handle(Key::Esc, 60, 20) == Flow::Quit);
    }

    #[test]
    fn escape_backs_out_and_quits() {
        let mut app = transcript(1);
        app.frame(80, 20);
        assert!(app.handle(Key::Esc, 80, 20) == Flow::Quit);
    }

    #[test]
    fn footer_drops_hints_to_fit() {
        let hints = [("↑↓", "to select"), ("enter", "to expand"), ("/", "to search"), ("esc", "to close")];
        let row = footer_bar(&hints, "1–20 of 300 · 5%", "5%", 56, false);
        assert!(theme::visible_width(&row) <= 56);
        assert!(row.contains("esc to close"));
        assert!(row.contains("enter to expand"), "enter outranks search: {row}");
        assert!(!row.contains("search"));
        let tiny = footer_bar(&hints, "1–20 of 300 · 5%", "5%", 30, false);
        assert!(theme::visible_width(&tiny) <= 30);
        assert!(tiny.contains("esc to close"));
    }
}
